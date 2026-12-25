use crate::audio::pc_time::{pc_time, Now};
use crate::audio::recording_file::{recordings_dir, RecordingFile, RecordingWriter, MIN_SAMPLES};
use crate::audio::{mix_to_mono, resample::Resampler, TARGET_SAMPLE_RATE};
use crate::ui::later::Later;
use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{DeviceId, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream, SupportedStreamConfig};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// After the name of an output device that is recorded.
const LOOPBACK: &str = " (Desktop Loopback)";
/// How long a device may take to come back after the PC was asleep. USB ones start anew.
const WAKING: Duration = Duration::from_secs(15);
const TRY_EVERY: Duration = Duration::from_secs(1);
/// Two looks at the clocks of Windows can differ by less than this without any sleep.
const SHORTEST_SLEEP: Duration = Duration::from_secs(1);
/// How long the recorder says that the PC was asleep.
const SAY_SLEPT: Duration = Duration::from_secs(60);

fn device_name(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|d| d.name().to_string())
}

#[derive(Debug, Clone)]
pub struct AudioInputDevice {
    pub name: String,
    pub is_loopback: bool,
}

pub fn list_input_devices() -> Vec<AudioInputDevice> {
    if super::is_silent() {
        return Vec::new();
    }
    let host = cpal::default_host();
    let mut devices: Vec<_> = host.input_devices().into_iter().flatten()
        .filter_map(|device| Some(AudioInputDevice { name: device_name(&device)?, is_loopback: false }))
        .collect();
    // On Windows WASAPI, output devices can also be opened as input streams for desktop loopback!
    for name in host.output_devices().into_iter().flatten().filter_map(|device| device_name(&device)) {
        devices.push(AudioInputDevice { name: format!("{name}{LOOPBACK}"), is_loopback: true });
    }
    devices
}

// WASAPI loopback stops sending packets when the output device is silent, so this says how long
// the recording is by now. Time in which the PC is asleep doesn't count.
struct CaptureClock {
    now: Now,
    since: Option<Duration>,
    elapsed: Duration,
    /// When the device stopped sending. Nothing counts from then on, unless it comes back.
    ended: Option<Duration>,
    /// When the last packet came, if there was no pause since.
    heard: Option<Duration>,
}

impl CaptureClock {
    fn new(now: &Now) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self { now: now.clone(), since: None, elapsed: Duration::ZERO, ended: None, heard: None }))
    }

    fn awake(&self) -> Duration {
        (self.now)().awake
    }

    fn running(&self) -> Duration {
        self.since.map(|t| self.ended.unwrap_or_else(|| self.awake()).saturating_sub(t)).unwrap_or_default()
    }

    fn frames(&self) -> usize {
        to_frames(self.elapsed + self.running())
    }

    fn pause(&mut self) {
        self.elapsed += self.running();
        self.since = None;
    }

    fn end(&mut self) {
        let now = self.awake();
        self.ended.get_or_insert(now);
    }
}

fn to_frames(time: Duration) -> usize {
    (time.as_secs_f64() * TARGET_SAMPLE_RATE as f64) as usize
}

fn append_packet(samples: &mut Vec<f32>, packet: &[f32], frames: usize) {
    let start = frames.saturating_sub(packet.len());
    // Allow ordinary callback jitter without accumulating artificial gaps.
    if start > samples.len() + TARGET_SAMPLE_RATE as usize / 20 {
        samples.resize(start, 0.0);
    }
    samples.extend_from_slice(packet);
}

fn to_mono<T: Sample>(data: &[T], channels: usize) -> Vec<f32>
where
    f32: FromSample<T>,
{
    let samples: Vec<f32> = data.iter().map(|&s| s.to_sample()).collect();
    mix_to_mono(&samples, channels)
}

fn open_capture<T: SizedSample>(
    device: &cpal::Device,
    config: &SupportedStreamConfig,
    mut push: impl FnMut(Vec<f32>) + Send + 'static,
    lost: impl Fn() + Send + 'static,
) -> Result<Stream>
where
    f32: FromSample<T>,
{
    let channels = config.channels() as usize;
    let on_error = move |err: cpal::Error| match err.kind() {
        // Lost samples. Loopback also reports this each time sound returns after silence.
        ErrorKind::Xrun => tracing::debug!("Audio capture gap: {err}"),
        ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => tracing::warn!("Audio capture: {err}"),
        // The stream has ended, such as after the device was unplugged.
        _ => {
            tracing::error!("Audio capture stream error: {err}");
            lost();
        }
    };
    Ok(device.build_input_stream(
        (*config).into(),
        move |data: &[T], _: &_| push(to_mono(data, channels)),
        on_error,
        None,
    )?)
}

/// Where the sound of an open device goes.
struct Capture {
    clock: Arc<Mutex<CaptureClock>>,
    samples: Arc<Mutex<Vec<f32>>>,
    peaks: Arc<Mutex<VecDeque<f32>>>,
    rms: Arc<AtomicU32>,
    paused: Arc<AtomicBool>,
    lost: Arc<AtomicBool>,
}

impl Capture {
    fn on_lost(&self) -> impl Fn() + Send + 'static {
        let (lost, clock) = (self.lost.clone(), self.clock.clone());
        move || {
            // After waking, another stream may have taken over already.
            if !lost.swap(true, Ordering::Relaxed) {
                clock.lock().end();
            }
        }
    }

    fn on_sound(self, sample_rate: u32) -> impl FnMut(Vec<f32>) + Send + 'static {
        // One for the whole stream: rounding each packet would add seconds an hour.
        let mut resampler = Resampler::new(sample_rate, TARGET_SAMPLE_RATE);
        let mut resampled = Vec::new();
        let mut first = true;
        move |mono| {
            if self.lost.load(Ordering::Relaxed) {
                return;
            }
            if self.paused.load(Ordering::Relaxed) || mono.is_empty() {
                self.rms.store(0.0f32.to_bits(), Ordering::Relaxed);
                return;
            }
            let rms = (mono.iter().map(|s| s * s).sum::<f32>() / mono.len() as f32).sqrt();
            self.rms.store(rms.to_bits(), Ordering::Relaxed);
            {
                let mut peaks = self.peaks.lock();
                if peaks.len() >= 120 {
                    peaks.pop_front();
                }
                peaks.push_back((rms * 3.5).clamp(0.0, 1.0));
            }
            resampled.clear();
            resampler.push(&mono, &mut resampled);
            let reopened = std::mem::take(&mut first);
            let (mut frames, missed) = {
                let mut clock = self.clock.lock();
                let now = clock.awake();
                let heard = clock.heard.replace(now);
                // What a microphone missed until it was open again. The clock knows it for loopback.
                let missed = heard.filter(|_| reopened && clock.since.is_none());
                (clock.frames(), missed.map(|heard| to_frames(now.saturating_sub(heard))))
            };
            let mut samples = self.samples.lock();
            if let Some(missed) = missed {
                frames = samples.len() + missed;
            }
            append_packet(&mut samples, &resampled, frames);
        }
    }
}

/// An open device. It sends once `play` was called, until this is dropped.
trait Source: Send {
    fn play(&self) -> Result<()>;
}

impl Source for Stream {
    fn play(&self) -> Result<()> {
        Ok(StreamTrait::play(self)?)
    }
}

struct Opened {
    source: Box<dyn Source>,
    name: String,
    /// To open the same one again, also when it was the default one.
    id: Option<DeviceId>,
}

/// Tests have devices of their own.
type Open = Arc<dyn Fn(Option<&AudioInputDevice>, Option<&DeviceId>, Capture) -> Result<Opened> + Send + Sync>;

/// Opens the device with this `id`, or else the one that was chosen.
fn open_device(chosen: Option<&AudioInputDevice>, id: Option<&DeviceId>, capture: Capture) -> Result<Opened> {
    anyhow::ensure!(!super::is_silent(), "A test doesn't record");
    let host = cpal::default_host();
    let is_loopback = chosen.is_some_and(|d| d.is_loopback);
    let (device, name) = if let Some(id) = id {
        let device = host.device_by_id(id).ok_or_else(|| anyhow!("The device is not there"))?;
        (device, String::new())
    } else if let Some(info) = chosen {
        let (mut devices, kind, name) = if is_loopback {
            (host.output_devices()?, "Loopback", info.name.strip_suffix(LOOPBACK).unwrap_or(&info.name))
        } else {
            (host.input_devices()?, "Input", info.name.as_str())
        };
        let found = devices
            .find(|d| device_name(d).as_deref() == Some(name))
            .ok_or_else(|| anyhow!("{kind} device '{name}' not found"))?;
        (found, info.name.clone())
    } else {
        let dev = host
            .default_input_device()
            .ok_or_else(|| anyhow!("No default microphone found"))?;
        // Open the actual microphone: cpal's own default device moves to another one
        // when Windows changes its default in the middle of a recording.
        let dev = dev.id().ok().and_then(|id| host.device_by_id(&id)).unwrap_or(dev);
        let name = device_name(&dev).unwrap_or_else(|| "Default Microphone".into());
        (dev, name)
    };

    let config = if is_loopback {
        device.default_output_config()?
    } else {
        device.default_input_config()?
    };
    let on_lost = capture.on_lost();
    let on_sound = capture.on_sound(config.sample_rate());
    let stream = match config.sample_format() {
        SampleFormat::F32 => open_capture::<f32>(&device, &config, on_sound, on_lost)?,
        SampleFormat::F64 => open_capture::<f64>(&device, &config, on_sound, on_lost)?,
        SampleFormat::I16 => open_capture::<i16>(&device, &config, on_sound, on_lost)?,
        SampleFormat::I24 => open_capture::<cpal::I24>(&device, &config, on_sound, on_lost)?,
        SampleFormat::I32 => open_capture::<i32>(&device, &config, on_sound, on_lost)?,
        SampleFormat::U8 => open_capture::<u8>(&device, &config, on_sound, on_lost)?,
        SampleFormat::U16 => open_capture::<u16>(&device, &config, on_sound, on_lost)?,
        fmt => return Err(anyhow!("Unsupported audio capture format: {fmt:?}")),
    };
    Ok(Opened { source: Box::new(stream), name, id: device.id().ok() })
}

pub struct LiveRecorder {
    now: Now,
    open: Open,
    clock: Arc<Mutex<CaptureClock>>,
    stream: Option<Box<dyn Source>>,
    /// What is recorded, to open it again after the PC was asleep.
    device: (Option<AudioInputDevice>, Option<DeviceId>),
    /// How long the PC had been asleep when this last looked.
    asleep: Duration,
    /// The last sleep during this recording, and when it was noticed.
    slept: Option<(Duration, Duration)>,
    /// The PC just woke up: until then, a device that is gone may still come back.
    waking: Option<Duration>,
    opening: Option<Later<(Result<Opened>, Arc<AtomicBool>)>>,
    next_try: Duration,
    pub samples_16k: Arc<Mutex<Vec<f32>>>,
    pub level_peaks: Arc<Mutex<VecDeque<f32>>>,
    pub current_rms: Arc<AtomicU32>,
    pub paused: Arc<AtomicBool>,
    pub active: bool,
    /// The device stopped sending in the middle of the recording.
    lost: Arc<AtomicBool>,
    pub session: u64,
    /// Saves the running recording to disk.
    writer: Option<RecordingWriter>,
    /// The stopped recording's file, until its owner takes it.
    file: Option<RecordingFile>,
    title: String,
    /// Tests must not write to the app's own folder.
    recordings_root: Option<PathBuf>,
}

impl LiveRecorder {
    pub fn new() -> Self {
        Self::with(Arc::new(pc_time), Arc::new(open_device))
    }

    fn with(now: Now, open: Open) -> Self {
        Self {
            clock: CaptureClock::new(&now),
            stream: None,
            device: (None, None),
            asleep: now().asleep,
            slept: None,
            waking: None,
            opening: None,
            next_try: Duration::ZERO,
            now,
            open,
            samples_16k: Arc::new(Mutex::new(Vec::new())),
            level_peaks: Arc::new(Mutex::new(VecDeque::from(vec![0.0; 120]))),
            current_rms: Arc::new(AtomicU32::new(0)),
            paused: Arc::new(AtomicBool::new(false)),
            active: false,
            lost: Arc::default(),
            session: 0,
            writer: None,
            file: None,
            title: String::new(),
            recordings_root: None,
        }
    }

    fn start_writer(&mut self) {
        let root = self.recordings_root.clone().unwrap_or_else(recordings_dir);
        self.file = None;
        let clock = self.clock.clone();
        self.writer = Some(RecordingWriter::start_timed(&root, &self.title, self.samples_16k.clone(), move || clock.lock().frames()));
    }

    /// A recording whose microphone went away after two minutes, without one.
    #[cfg(test)]
    pub fn pretend_lost(&mut self) {
        self.pretend_active();
        self.lost.store(true, Ordering::Relaxed);
    }

    /// A recording two minutes in, without a microphone.
    #[cfg(test)]
    pub fn pretend_active(&mut self) {
        self.active = true;
        self.clock.lock().elapsed = Duration::from_secs(120);
    }

    /// A recording that goes on after the PC was asleep for two hours.
    #[cfg(test)]
    pub fn pretend_slept(&mut self) {
        self.pretend_active();
        self.slept = Some((Duration::from_secs(7510), (self.now)().awake));
    }

    pub fn device_lost(&self) -> bool {
        self.active && self.waking.is_none() && self.lost.load(Ordering::Relaxed)
    }

    /// Whether the device is being opened again after the PC was asleep.
    pub fn is_reopening(&self) -> bool {
        self.active && self.waking.is_some() && self.lost.load(Ordering::Relaxed)
    }

    /// How long the PC was asleep, for a while after it woke up.
    pub fn slept(&self) -> Option<Duration> {
        let (slept, noticed) = self.slept.filter(|_| self.active)?;
        ((self.now)().awake.saturating_sub(noticed) < SAY_SLEPT).then_some(slept)
    }

    /// Goes on after the PC was asleep. The app calls this all the time. Returns how long it
    /// was asleep, once.
    pub fn poll(&mut self) -> Option<Duration> {
        if !self.active {
            return None;
        }
        let now = (self.now)();
        let slept = now.asleep.saturating_sub(self.asleep);
        let just_woke = slept >= SHORTEST_SLEEP;
        if just_woke {
            tracing::info!("The PC was asleep for {} s during a recording", slept.as_secs());
            self.asleep = now.asleep;
            self.slept = Some((slept, now.awake));
            // Windows may take the device away on the way to sleep. One lost before stays lost.
            let ended = self.clock.lock().ended.filter(|_| self.device_lost());
            if ended.is_none_or(|t| now.awake.saturating_sub(t) < WAKING) {
                self.waking = Some(now.awake + WAKING);
                // Always anew: a stream that no longer works doesn't always say so.
                self.reopen();
            }
        }
        if let Some(until) = self.waking {
            match self.opening.as_mut().and_then(Later::poll) {
                Some(result) => {
                    self.opening = None;
                    if let Err(e) = result.map_err(anyhow::Error::from).and_then(|(opened, lost)| self.go_on(opened?, lost)) {
                        tracing::warn!("Could not open the audio device after waking: {e:#}");
                        self.next_try = now.awake + TRY_EVERY;
                    }
                }
                None if self.opening.is_none() && self.lost.load(Ordering::Relaxed) && now.awake >= self.next_try => self.reopen(),
                None => {}
            }
            if now.awake >= until {
                (self.waking, self.opening) = (None, None);
            }
        }
        just_woke.then_some(slept)
    }

    fn capture(&self, lost: Arc<AtomicBool>) -> Capture {
        Capture {
            clock: self.clock.clone(),
            samples: self.samples_16k.clone(),
            peaks: self.level_peaks.clone(),
            rms: self.current_rms.clone(),
            paused: self.paused.clone(),
            lost,
        }
    }

    /// In the background, as a driver can take a while.
    fn reopen(&mut self) {
        self.clock.lock().end();
        // The old stream adds nothing any more, whatever it still does.
        self.lost.store(true, Ordering::Relaxed);
        let (old, open, (chosen, id)) = (self.stream.take(), self.open.clone(), self.device.clone());
        let lost = Arc::new(AtomicBool::new(false));
        let capture = self.capture(lost.clone());
        self.opening = Some(Later::look(move || {
            drop(old);
            (open(chosen.as_ref(), id.as_ref(), capture), lost)
        }));
    }

    fn go_on(&mut self, opened: Opened, lost: Arc<AtomicBool>) -> Result<()> {
        let ended = self.clock.lock().ended.take();
        if let Err(e) = opened.source.play() {
            self.clock.lock().ended = ended;
            return Err(e);
        }
        if lost.load(Ordering::Relaxed) {
            self.clock.lock().end();
        }
        self.stream = Some(opened.source);
        self.lost = lost;
        Ok(())
    }

    pub fn set_title(&mut self, title: &str) {
        if self.title != title {
            self.title = title.to_string();
            if let Some(writer) = &self.writer {
                writer.set_title(title);
            }
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// Why the running recording is only in memory, if it is.
    pub fn disk_warning(&self) -> Option<&'static str> {
        self.writer.as_ref().and_then(RecordingWriter::warning)
    }

    /// The file of the recording that just stopped.
    pub fn take_file(&mut self) -> Option<RecordingFile> {
        self.file.take()
    }

    pub fn start(&mut self, device_info: Option<&AudioInputDevice>) -> Result<String> {
        self.stop();
        // A fresh buffer, so a writer stuck on a slow drive can't mix two recordings.
        self.samples_16k = Arc::default();
        *self.level_peaks.lock() = vec![0.0; 120].into();
        self.paused.store(false, Ordering::Relaxed);

        self.clock = CaptureClock::new(&self.now);
        self.asleep = (self.now)().asleep;
        self.slept = None;
        self.lost = Arc::default();
        let opened = (self.open)(device_info, None, self.capture(self.lost.clone()))?;
        opened.source.play()?;
        if device_info.is_some_and(|d| d.is_loopback) {
            let mut clock = self.clock.lock();
            clock.since = Some(clock.awake());
        }
        self.device = (device_info.cloned(), opened.id);
        self.stream = Some(opened.source);
        self.start_writer();
        self.session = self.session.wrapping_add(1);
        self.active = true;
        Ok(opened.name)
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
        let mut clock = self.clock.lock();
        clock.heard = None;
        if paused {
            clock.pause();
        } else if !clock.elapsed.is_zero() && clock.since.is_none() && !self.device_lost() {
            clock.since = Some(clock.awake());
        }
    }

    pub fn stop(&mut self) {
        self.clock.lock().pause();
        self.stream = None;
        (self.waking, self.opening) = (None, None);
        self.active = false;
        self.paused.store(false, Ordering::Relaxed);
        self.current_rms.store(0.0f32.to_bits(), Ordering::Relaxed);
        if let Some(writer) = self.writer.take() {
            self.add_trailing_silence();
            self.file = Some(writer.finish());
        }
    }

    fn add_trailing_silence(&mut self) {
        let mut samples = self.samples_16k.lock();
        let frames = samples.len().max(self.clock.lock().frames());
        samples.resize(frames, 0.0);
    }

    pub fn recorded_duration_secs(&self) -> f64 {
        self.samples_16k.lock().len().max(self.clock.lock().frames()) as f64 / TARGET_SAMPLE_RATE as f64
    }

    // Copy only the preview window, including any silence after the last packet.
    pub fn preview_since(&self, previous: usize) -> Option<(usize, Vec<f32>)> {
        let samples = self.samples_16k.lock();
        let end = samples.len().max(self.clock.lock().frames());
        if end.saturating_sub(previous) <= TARGET_SAMPLE_RATE as usize {
            return None;
        }
        let start = end.saturating_sub(25 * TARGET_SAMPLE_RATE as usize);
        let mut window = samples.get(start..).unwrap_or_default().to_vec();
        window.resize(end - start, 0.0);
        Some((end, window))
    }

    pub fn finish(&mut self) -> Vec<f32> {
        self.stop();
        self.add_trailing_silence();
        let samples = std::mem::take(&mut *self.samples_16k.lock());
        self.clock = CaptureClock::new(&self.now);
        if samples.len() < MIN_SAMPLES {
            if let Some(Err(e)) = self.file.take().map(RecordingFile::discard) {
                tracing::warn!("Could not remove an empty recording: {e}");
            }
        }
        samples
    }

    /// If this fails, the recording is still on disk, to be found as an unfinished one.
    pub fn discard(&mut self) -> Result<()> {
        self.stop();
        self.samples_16k.lock().clear();
        self.clock = CaptureClock::new(&self.now);
        self.file.take().map_or(Ok(()), RecordingFile::discard)
    }
}

#[test]
fn loopback_silence_preserves_timing_and_excludes_pauses() {
    let mut recorder = LiveRecorder::new();
    recorder.clock.lock().elapsed = Duration::from_secs(2);
    recorder.set_paused(true);
    let mut samples = recorder.finish();
    assert_eq!(samples, vec![0.0; 32000]);
    append_packet(&mut samples, &[1.0; 160], 48160);
    assert_eq!(samples[47999], 0.0);
    assert_eq!(samples[48000], 1.0);
    append_packet(&mut samples, &[1.0; 160], 48330);
    assert_eq!(samples.len(), 48320);
}

#[test]
#[ignore = "requires a Windows output device"]
fn loopback_clock_tracks_active_time() -> Result<()> {
    crate::audio::use_devices();
    let output = list_input_devices().into_iter().find(|d| d.is_loopback)
        .ok_or_else(|| anyhow!("No output device"))?;
    let dir = tempfile::tempdir()?;
    let mut recorder = LiveRecorder::new();
    recorder.recordings_root = Some(dir.path().to_path_buf());
    recorder.start(Some(&output))?;
    std::thread::sleep(Duration::from_millis(500));
    recorder.set_paused(true);
    let paused = recorder.recorded_duration_secs();
    std::thread::sleep(Duration::from_millis(300));
    assert!((recorder.recorded_duration_secs() - paused).abs() < 0.05);
    recorder.set_paused(false);
    std::thread::sleep(Duration::from_millis(500));
    recorder.stop();
    let seconds = recorder.finish().len() as f64 / TARGET_SAMPLE_RATE as f64;
    assert!((0.95..1.2).contains(&seconds), "{seconds}");
    Ok(())
}

#[test]
fn preview_is_bounded_even_after_long_silence() {
    let mut recorder = LiveRecorder::new();
    recorder.samples_16k.lock().resize(26 * 16000, 1.0);
    recorder.clock.lock().elapsed = Duration::from_secs(27);
    let (end, window) = recorder.preview_since(0).unwrap();
    assert_eq!(window.len(), 25 * 16000);
    assert_eq!(window[24 * 16000 - 1], 1.0);
    assert_eq!(window[24 * 16000], 0.0);
    assert!(recorder.preview_since(end).is_none());
    recorder.clock.lock().elapsed = Duration::from_secs(60);
    assert!(recorder.preview_since(end).unwrap().1.iter().all(|&x| x == 0.0));
    recorder.discard().unwrap();
    assert!(recorder.finish().is_empty());
}

/// An hour from two devices, packet by packet: both must keep real time, and so each other.
#[test]
fn an_hour_of_mic_and_desktop_stays_in_step() {
    for (rate, packet) in [(48_000u32, 480usize), (44_100, 441), (44_100, 448), (44_100, 1024), (48_000, 512), (96_000, 1024), (32_000, 256)] {
        let ends = [false, true].map(|desktop| {
            let mut resampler = Resampler::new(rate, TARGET_SAMPLE_RATE);
            let (mut samples, mut out, mut longest_gap) = (Vec::new(), Vec::new(), 0);
            let input = vec![0.1; packet];
            for n in 1..=(rate as usize * 3600 / packet) {
                let now = (n * packet * TARGET_SAMPLE_RATE as usize) / rate as usize;
                // Nothing plays on the desktop for ten minutes.
                let silent = desktop && (1_200..1_800).contains(&(now / TARGET_SAMPLE_RATE as usize));
                if silent {
                    continue;
                }
                out.clear();
                resampler.push(&input, &mut out);
                let before = samples.len();
                append_packet(&mut samples, &out, if desktop { now } else { 0 });
                longest_gap = longest_gap.max(samples.len() - before - out.len());
            }
            assert_eq!(longest_gap > 0, desktop, "only real silence is filled");
            samples.len() as f64 / TARGET_SAMPLE_RATE as f64
        });
        for end in ends {
            assert!((end - 3600.0).abs() < 0.06, "{rate} Hz, {packet} frames: {ends:?}");
        }
    }
}

/// The part that runs when a device is unplugged, without a device.
#[test]
fn a_lost_device_stops_the_clock_and_keeps_the_recording() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = LiveRecorder::new();
    recorder.recordings_root = Some(dir.path().to_path_buf());
    recorder.samples_16k.lock().resize(32_000, 0.5);
    recorder.active = true;
    recorder.start_writer();
    assert!(!recorder.device_lost());
    recorder.clock.lock().elapsed = Duration::from_secs(2);
    recorder.lost.store(true, Ordering::Relaxed);
    assert!(recorder.device_lost());
    recorder.set_paused(true);
    recorder.set_paused(false);
    assert!(recorder.clock.lock().since.is_none(), "resuming can't bring it back");
    assert_eq!(recorder.finish().len(), 32_000);
    assert!(recorder.take_file().unwrap().complete && !recorder.device_lost());
}

#[test]
fn the_file_matches_memory_through_gaps_pauses_and_exit() {
    use crate::audio::recording_file::find_unfinished;
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = LiveRecorder::new();
    recorder.recordings_root = Some(dir.path().to_path_buf());
    recorder.set_title("Call");
    let record = |recorder: &mut LiveRecorder| {
        recorder.samples_16k = Arc::default();
        recorder.start_writer();
        append_packet(&mut recorder.samples_16k.lock(), &[0.5; 1600], 1600);
        // Let the writer see the first part before the gap appears.
        std::thread::sleep(Duration::from_millis(400));
        // Two seconds of loopback silence, then sound.
        append_packet(&mut recorder.samples_16k.lock(), &[-0.5; 1600], 35200);
        // Paused at 3 s of active time; the pause itself adds nothing.
        recorder.clock.lock().elapsed = Duration::from_secs(3);
        recorder.set_paused(true);
        std::thread::sleep(Duration::from_millis(300));
    };
    record(&mut recorder);
    let samples = recorder.finish();
    let file = recorder.take_file().unwrap();
    assert!(file.complete);
    let saved = file.read_samples().unwrap();
    assert_eq!((samples.len(), saved.len()), (48000, 48000));
    assert!(samples.iter().zip(&saved).all(|(a, b)| (a - b).abs() < 1.0 / 32767.0));
    assert_eq!((saved[1600], saved[33599], saved[35200]), (0.0, 0.0, 0.0));
    assert!(saved[1599] > 0.4 && saved[33600] < -0.4 && saved[35199] < -0.4);
    assert!(find_unfinished(dir.path()).is_empty());
    drop(file);

    // Closing the window stops the recorder without taking the file.
    record(&mut recorder);
    recorder.stop();
    drop(recorder);
    let found = find_unfinished(dir.path());
    assert_eq!(found.iter().map(|r| r.duration_secs).collect::<Vec<_>>(), [3.0, 3.0]);

    // A recording too short to use leaves nothing behind.
    let empty = tempfile::tempdir().unwrap();
    let mut recorder = LiveRecorder::new();
    recorder.recordings_root = Some(empty.path().to_path_buf());
    recorder.start_writer();
    recorder.samples_16k.lock().resize(100, 0.1);
    assert_eq!(recorder.finish().len(), 100);
    assert!(recorder.take_file().is_none());
    assert_eq!(std::fs::read_dir(empty.path()).unwrap().count(), 0);
}

#[test]
fn every_capture_format_keeps_its_level() {
    let half = vec![0.5f32, 0.5];
    assert_eq!(to_mono(&[0.5f32, 0.5, -1.0, 0.0], 2), [0.5, -0.5]);
    assert_eq!(to_mono(&[0.5f64; 2], 1), half);
    assert_eq!(to_mono(&[16_384i16; 2], 1), half);
    assert_eq!(to_mono(&[cpal::I24::new(4_194_304).unwrap(); 2], 1), half);
    assert_eq!(to_mono(&[1i32 << 30; 2], 1), half);
    assert_eq!(to_mono(&[192u8; 2], 1), half);
    assert_eq!(to_mono(&[49_152u16; 2], 1), half);
}

#[cfg(test)]
#[path = "recorder_sleep_tests.rs"]
mod sleep_tests;
