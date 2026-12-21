use crate::audio::{mix_to_mono, resample_linear, TARGET_SAMPLE_RATE};
use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct AudioInputDevice {
    pub name: String,
    pub is_loopback: bool,
}

pub fn list_input_devices() -> Vec<AudioInputDevice> {
    let host = cpal::default_host();
    let mut devices = Vec::new();
    if let Ok(inputs) = host.input_devices() {
        for dev in inputs {
            if let Ok(name) = dev.name() {
                devices.push(AudioInputDevice {
                    name,
                    is_loopback: false,
                });
            }
        }
    }
    // On Windows WASAPI, output devices can also be opened as input streams for desktop loopback!
    #[cfg(windows)]
    if let Ok(outputs) = host.output_devices() {
        for dev in outputs {
            if let Ok(name) = dev.name() {
                devices.push(AudioInputDevice {
                    name: format!("{name} (Desktop Loopback)"),
                    is_loopback: true,
                });
            }
        }
    }
    devices
}

use std::time::{Duration, Instant};

// WASAPI loopback stops sending packets when the output device is silent.
#[derive(Default)]
struct CaptureClock {
    since: Option<Instant>,
    elapsed: Duration,
}

impl CaptureClock {
    fn frames(&self) -> usize {
        let duration = self.elapsed + self.since.map(|t| t.elapsed()).unwrap_or_default();
        (duration.as_secs_f64() * TARGET_SAMPLE_RATE as f64) as usize
    }

    fn pause(&mut self) {
        if let Some(start) = self.since.take() {
            self.elapsed += start.elapsed();
        }
    }
}

fn append_packet(samples: &mut Vec<f32>, packet: &[f32], frames: usize) {
    let start = frames.saturating_sub(packet.len());
    // Allow ordinary callback jitter without accumulating artificial gaps.
    if start > samples.len() + TARGET_SAMPLE_RATE as usize / 20 {
        samples.resize(start, 0.0);
    }
    samples.extend_from_slice(packet);
}

pub struct LiveRecorder {
    clock: Arc<Mutex<CaptureClock>>,
    stream: Option<Stream>,
    pub samples_16k: Arc<Mutex<Vec<f32>>>,
    pub level_peaks: Arc<Mutex<VecDeque<f32>>>,
    pub current_rms: Arc<AtomicU32>,
    pub paused: Arc<AtomicBool>,
    pub active: bool,
    pub session: u64,
}

impl LiveRecorder {
    pub fn new() -> Self {
        Self {
            clock: Arc::default(),
            stream: None,
            samples_16k: Arc::new(Mutex::new(Vec::new())),
            level_peaks: Arc::new(Mutex::new(VecDeque::from(vec![0.0; 120]))),
            current_rms: Arc::new(AtomicU32::new(0)),
            paused: Arc::new(AtomicBool::new(false)),
            active: false,
            session: 0,
        }
    }

    pub fn start(&mut self, device_info: Option<&AudioInputDevice>) -> Result<String> {
        self.stop();
        self.samples_16k.lock().clear();
        {
            let mut peaks = self.level_peaks.lock();
            peaks.clear();
            for _ in 0..120 {
                peaks.push_back(0.0);
            }
        }
        self.paused.store(false, Ordering::Relaxed);

        let host = cpal::default_host();
        let (device, chosen_name) = if let Some(info) = device_info {
            if info.is_loopback {
                let raw_name = info
                    .name
                    .strip_suffix(" (Desktop Loopback)")
                    .unwrap_or(&info.name);
                let found = host
                    .output_devices()?
                    .find(|d| d.name().ok().as_deref() == Some(raw_name))
                    .ok_or_else(|| anyhow!("Loopback device '{}' not found", raw_name))?;
                (found, info.name.clone())
            } else {
                let found = host
                    .input_devices()?
                    .find(|d| d.name().ok().as_deref() == Some(info.name.as_str()))
                    .ok_or_else(|| anyhow!("Input device '{}' not found", info.name))?;
                (found, info.name.clone())
            }
        } else {
            let dev = host
                .default_input_device()
                .ok_or_else(|| anyhow!("No default microphone found"))?;
            let name = dev.name().unwrap_or_else(|_| "Default Microphone".into());
            (dev, name)
        };

        let config = if device_info.map(|d| d.is_loopback).unwrap_or(false) {
            device.default_output_config()?
        } else {
            device.default_input_config()?
        };

        let sample_rate = config.sample_rate().0;
        let channels = config.channels() as usize;
        self.clock = Arc::default();
        let clock = self.clock.clone();
        let samples_ref = self.samples_16k.clone();
        let peaks_ref = self.level_peaks.clone();
        let rms_ref = self.current_rms.clone();
        let paused_ref = self.paused.clone();

        let err_fn = |err| tracing::error!("Audio capture stream error: {err}");

        let push_chunk = move |mono: Vec<f32>| {
            if paused_ref.load(Ordering::Relaxed) || mono.is_empty() {
                rms_ref.store(0.0f32.to_bits(), Ordering::Relaxed);
                return;
            }
            let rms = (mono.iter().map(|s| s * s).sum::<f32>() / mono.len() as f32).sqrt();
            rms_ref.store(rms.to_bits(), Ordering::Relaxed);
            {
                let mut peaks = peaks_ref.lock();
                if peaks.len() >= 120 {
                    peaks.pop_front();
                }
                peaks.push_back((rms * 3.5).clamp(0.0, 1.0));
            }
            let resampled = resample_linear(&mono, sample_rate, TARGET_SAMPLE_RATE);
            let frames = clock.lock().frames();
            append_packet(&mut samples_ref.lock(), &resampled, frames);
        };

        let stream = match config.sample_format() {
            SampleFormat::F32 => {
                let push = push_chunk;
                device.build_input_stream(
                    &config.into(),
                    move |data: &[f32], _| push(mix_to_mono(data, channels)),
                    err_fn,
                    None,
                )?
            }
            SampleFormat::I16 => {
                let push = push_chunk;
                device.build_input_stream(
                    &config.into(),
                    move |data: &[i16], _| {
                        let f: Vec<f32> = data.iter().map(|&s| s as f32 / 32768.0).collect();
                        push(mix_to_mono(&f, channels));
                    },
                    err_fn,
                    None,
                )?
            }
            SampleFormat::U16 => {
                let push = push_chunk;
                device.build_input_stream(
                    &config.into(),
                    move |data: &[u16], _| {
                        let f: Vec<f32> = data
                            .iter()
                            .map(|&s| (s as f32 - 32768.0) / 32768.0)
                            .collect();
                        push(mix_to_mono(&f, channels));
                    },
                    err_fn,
                    None,
                )?
            }
            fmt => return Err(anyhow!("Unsupported audio capture format: {fmt:?}")),
        };

        stream.play()?;
        if device_info.is_some_and(|d| d.is_loopback) {
            self.clock.lock().since = Some(Instant::now());
        }
        self.stream = Some(stream);
        self.session = self.session.wrapping_add(1);
        self.active = true;
        Ok(chosen_name)
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
        let mut clock = self.clock.lock();
        if paused {
            clock.pause();
        } else if !clock.elapsed.is_zero() && clock.since.is_none() {
            clock.since = Some(Instant::now());
        }
    }

    pub fn stop(&mut self) {
        self.clock.lock().pause();
        self.stream = None;
        self.active = false;
        self.paused.store(false, Ordering::Relaxed);
        self.current_rms.store(0.0f32.to_bits(), Ordering::Relaxed);
    }

    pub fn recorded_duration_secs(&self) -> f64 {
        self.samples_16k.lock().len().max(self.clock.lock().frames()) as f64 / TARGET_SAMPLE_RATE as f64
    }

    pub fn current_level(&self) -> f32 {
        (f32::from_bits(self.current_rms.load(Ordering::Relaxed)) * 3.5).clamp(0.0, 1.0)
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
        let mut samples = std::mem::take(&mut *self.samples_16k.lock());
        samples.resize(samples.len().max(self.clock.lock().frames()), 0.0);
        self.clock = Arc::default();
        samples
    }

    pub fn discard(&mut self) {
        self.stop();
        self.samples_16k.lock().clear();
        self.clock = Arc::default();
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

#[cfg(windows)]
#[test]
#[ignore = "requires a Windows output device"]
fn loopback_clock_tracks_active_time() -> Result<()> {
    let output = list_input_devices().into_iter().find(|d| d.is_loopback)
        .ok_or_else(|| anyhow!("No output device"))?;
    let mut recorder = LiveRecorder::new();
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
    recorder.discard();
    assert!(recorder.finish().is_empty());
}
