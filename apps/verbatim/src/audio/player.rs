use crate::project::Project;
use crate::ui::later::Later;
use anyhow::{anyhow, Context, Result};
use hound::{SampleFormat, WavReader};
use rodio::mixer::Mixer;
use rodio::{ChannelCount, DeviceSinkBuilder, MixerDeviceSink, Player, SampleRate, Source};
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct PlaybackMeta {
    pub row_index: usize,
    pub start_secs: f64,
    pub end_secs: f64,
    pub duration_secs: f64,
    pub kind_label: String,
    pub source_label: String,
    pub text_preview: String,
    pub audio_path: PathBuf,
    pub limit_secs: f64,
}

pub struct AudioPlayer {
    output: Option<MixerDeviceSink>,
    sink: Option<Player>,
    /// The line to play, being read. It can be on a slow drive, or in a format that is decoded
    /// from its start.
    reading: Option<Later<Result<Heard>>>,
    pub speed: f32,
    pub last_meta: Option<PlaybackMeta>,
    line: Arc<LineState>,
}

/// A part of a recording, and the file it is from.
struct Heard {
    path: PathBuf,
    samples: Vec<f32>,
    channels: u16,
    sample_rate: u32,
}

/// There is nothing to play. Displays as a sentence for the user.
#[derive(Debug)]
pub(crate) struct NoAudio(pub(crate) String);

impl std::fmt::Display for NoAudio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoAudio {}

/// What the user is told when a line doesn't play.
pub(crate) fn why_silent(error: &anyhow::Error) -> String {
    if error.is::<NoAudio>() {
        return error.to_string();
    }
    format!("Audio playback error: {}", speech_core::errors::explain(error))
}

impl AudioPlayer {
    pub fn new(speed: f32) -> Self {
        if super::is_silent() {
            return Self::with_output(None, speed);
        }
        match DeviceSinkBuilder::open_default_sink() {
            Ok(output) => Self::with_output(Some(output), speed),
            Err(e) => {
                tracing::warn!("Audio output device unavailable: {e}");
                Self::with_output(None, speed)
            }
        }
    }

    /// For tests: opens no device. cpal ties its device list to the first thread that asks
    /// for one, and test threads end while others still use it.
    pub fn silent() -> Self {
        Self::with_output(None, 1.0)
    }

    fn with_output(output: Option<MixerDeviceSink>, speed: f32) -> Self {
        Self {
            output,
            sink: None,
            reading: None,
            speed: speed.clamp(0.5, 2.5),
            last_meta: None,
            line: Arc::default(),
        }
    }

    pub fn set_speed(&mut self, speed: f32) {
        self.speed = speed.clamp(0.5, 2.5);
        self.line.speed.store(self.speed.to_bits(), Relaxed);
    }

    pub fn is_playing(&self) -> bool {
        self.sink.as_ref().map(|s| !s.empty()).unwrap_or(false)
    }

    pub fn progress(&self) -> f32 {
        if !self.is_playing() {
            return 0.0;
        }
        f32::from_bits(self.line.progress.load(Relaxed))
    }

    pub fn stop(&mut self) {
        self.reading = None;
        if let Some(sink) = self.sink.take() {
            sink.stop();
        }
    }

    pub fn replay(&mut self) -> Result<()> {
        if let Some(meta) = self.last_meta.clone() {
            self.play_segment(
                &meta.audio_path,
                meta.row_index,
                meta.start_secs,
                meta.end_secs,
                meta.limit_secs,
                meta.kind_label,
                meta.source_label,
                meta.text_preview,
            )
        } else {
            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn play_segment(
        &mut self,
        audio_path: &Path,
        row_index: usize,
        start_secs: f64,
        end_secs: f64,
        limit_secs: f64,
        kind_label: String,
        source_label: String,
        text_preview: String,
    ) -> Result<()> {
        let path = audio_path.to_path_buf();
        self.play_found(move || Ok(path), PlaybackMeta {
            row_index,
            start_secs,
            end_secs,
            duration_secs: 0.0,
            kind_label,
            source_label,
            text_preview,
            audio_path: audio_path.to_path_buf(),
            limit_secs,
        })
    }

    /// Plays a line of a project, or a part of one, from the track `source`. Returns why it can't.
    /// `meta` needs no path: the audio is looked for behind the window, as it can be on a slow drive.
    pub fn play_from(&mut self, project: &Project, source: &str, meta: PlaybackMeta) -> Option<String> {
        let place = Project { path: project.path.clone(), audio_sources: project.audio_sources.clone(), ..Project::new_empty(String::new()) };
        let source = source.to_owned();
        let find = move || {
            place.resolve_audio_path(&source)
                .ok_or_else(|| NoAudio(format!("Audio file for track '{source}' not found beside this project.")).into())
        };
        self.play_found(find, meta).err().map(|e| why_silent(&e))
    }

    /// Plays what `meta` says from the file that `find` returns, which may look for it on a disk.
    /// Nobody waits for a slow one: it plays once it is read, and [`poll`](Self::poll) has what
    /// went wrong then.
    pub(crate) fn play_found(&mut self, find: impl FnOnce() -> Result<PathBuf> + Send + 'static, meta: PlaybackMeta) -> Result<()> {
        self.stop();
        let (start, end, limit) = ((meta.start_secs - 0.08).max(0.0), meta.end_secs + 0.13, meta.limit_secs);
        let silent = self.output.is_none();
        self.last_meta = Some(meta);
        self.reading = Some(Later::start(move || {
            let path = find()?;
            anyhow::ensure!(!silent, "No audio output device available");
            let (samples, channels, sample_rate) = read_audio_slice(&path, start, end, limit)?;
            Ok(Heard { path, samples, channels, sample_rate })
        }));
        self.play_what_is_read()
    }

    /// Plays a line as soon as it is read. Returns why it doesn't.
    pub(crate) fn poll(&mut self, ctx: &egui::Context) -> Option<String> {
        self.reading.as_ref()?;
        let failed = self.play_what_is_read().err();
        if self.reading.is_some() {
            ctx.request_repaint_after(crate::ui::later::SOON);
        }
        failed.map(|e| why_silent(&e))
    }

    fn play_what_is_read(&mut self) -> Result<()> {
        let Some(read) = self.reading.as_mut().and_then(Later::poll) else { return Ok(()) };
        self.reading = None;
        let Heard { path, samples, channels, sample_rate } = read??;
        let output = self.output.as_ref().context("No audio output device available")?;
        if samples.is_empty() {
            return Err(anyhow!("No audio data found at this timestamp"));
        }

        let duration_secs = samples.len() as f64 / (channels as f64 * sample_rate as f64);
        let line = LineState::new(self.speed);
        let rate = output.config().sample_rate();
        let sink = queue_samples(output.mixer(), rate, line.clone(), channels, sample_rate, samples)?;

        self.sink = Some(sink);
        self.line = line;
        if let Some(meta) = &mut self.last_meta {
            (meta.duration_secs, meta.audio_path) = (duration_secs, path);
        }
        Ok(())
    }
}

/// The line being played, shared with the sound thread.
#[derive(Default)]
struct LineState {
    /// `f32` bits. May change in the middle of the line.
    speed: AtomicU32,
    /// `f32` bits, 0 to 1.
    progress: AtomicU32,
}

impl LineState {
    fn new(speed: f32) -> Arc<Self> {
        Arc::new(Self { speed: speed.to_bits().into(), progress: 0.into() })
    }
}

/// Reads a line at the current speed. rodio's own speed control waits for the next sound,
/// because its mixer asks for the sample rate only when one starts. This one always reports
/// the output's rate and changes how fast it moves through the samples instead.
struct Line {
    samples: Vec<f32>,
    channels: ChannelCount,
    /// The rate of the output.
    rate: SampleRate,
    /// Frames of `samples` per output frame, at normal speed.
    step: f64,
    /// In frames of `samples`.
    position: f64,
    channel: usize,
    state: Arc<LineState>,
}

impl Iterator for Line {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let channels = usize::from(self.channels.get());
        let frames = self.samples.len() / channels;
        let frame = self.position as usize;
        if frame >= frames {
            return None;
        }
        let at = |frame: usize| self.samples[frame.min(frames - 1) * channels + self.channel];
        let (a, b) = (at(frame), at(frame + 1));
        let value = a + (b - a) * self.position.fract() as f32;
        self.channel += 1;
        if self.channel == channels {
            self.channel = 0;
            self.position += self.step * f64::from(f32::from_bits(self.state.speed.load(Relaxed)));
            let progress = (self.position / frames as f64).min(1.0) as f32;
            self.state.progress.store(progress.to_bits(), Relaxed);
        }
        Some(value)
    }
}

impl Source for Line {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        self.channels
    }
    fn sample_rate(&self) -> SampleRate {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

fn queue_samples(
    mixer: &Mixer,
    rate: SampleRate,
    state: Arc<LineState>,
    channels: u16,
    sample_rate: u32,
    samples: Vec<f32>,
) -> Result<Player> {
    let channels = NonZero::new(channels).context("The audio has no channels")?;
    let sample_rate = NonZero::new(sample_rate).context("The audio has no sample rate")?;
    let step = f64::from(sample_rate.get()) / f64::from(rate.get());
    let sink = Player::connect_new(mixer);
    sink.append(Line { samples, channels, rate, step, position: 0.0, channel: 0, state });
    sink.play();
    Ok(sink)
}

fn read_audio_slice(
    path: &Path,
    start_secs: f64,
    end_secs: f64,
    limit_secs: f64,
) -> Result<(Vec<f32>, u16, u32)> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "wav" {
        let mut reader = WavReader::open(path)
            .with_context(|| format!("Failed to open {}", path.display()))?;
        let spec = reader.spec();
        let sr = spec.sample_rate.max(1);
        let ch = spec.channels.max(1);
        let total_frames = reader.duration();
        let start_frame = ((start_secs * sr as f64) as u32).min(total_frames);
        let max_frames = (limit_secs * sr as f64).round() as u32;
        let desired_end = ((end_secs * sr as f64) as u32).min(total_frames);
        let frame_count = desired_end
            .saturating_sub(start_frame)
            .max(1)
            .min(max_frames.max(1));

        reader.seek(start_frame)?;
        let sample_count = (frame_count as usize) * (ch as usize);
        let samples: Vec<f32> = match (spec.sample_format, spec.bits_per_sample) {
            (SampleFormat::Float, _) => reader
                .samples::<f32>()
                .take(sample_count)
                .filter_map(Result::ok)
                .collect(),
            (SampleFormat::Int, 16) => reader
                .samples::<i16>()
                .take(sample_count)
                .filter_map(Result::ok)
                .map(|s| s as f32 / 32768.0)
                .collect(),
            // hound returns 8/24/32-bit integers at their own width, not scaled to i32.
            (SampleFormat::Int, bits) => {
                let full_scale = 2f32.powi(i32::from(bits.clamp(8, 32)) - 1);
                reader
                    .samples::<i32>()
                    .take(sample_count)
                    .filter_map(Result::ok)
                    .map(|s| s as f32 / full_scale)
                    .collect()
            }
        };
        return Ok((samples, ch, sr));
    }

    // Fallback: decode full file to 16kHz mono and slice
    let all = crate::audio::decode_audio_to_16k_mono(path, 0, "")?;
    let sr = crate::audio::TARGET_SAMPLE_RATE;
    let start_idx = ((start_secs * sr as f64) as usize).min(all.len());
    let max_len = (limit_secs * sr as f64) as usize;
    // A line edited to end before it starts must not panic the UI thread.
    let end_idx = ((end_secs * sr as f64) as usize)
        .min(all.len())
        .min(start_idx.saturating_add(max_len))
        .max(start_idx);
    Ok((all[start_idx..end_idx].to_vec(), 1, sr))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays into rodio's mixer without a sound device.
    #[test]
    fn playback_keeps_level_and_follows_the_speed() {
        let (stereo, rate) = (NonZero::new(2).unwrap(), NonZero::new(48_000).unwrap());
        for (speed, seconds) in [(0.5, 2.0), (1.0, 1.0), (2.0, 0.5)] {
            let (mixer, mut out) = rodio::mixer::mixer(stereo, rate);
            let sink = queue_samples(&mixer, rate, LineState::new(speed), 1, 16_000, vec![0.25; 16_000]).unwrap();
            assert!(!sink.empty());
            let heard: Vec<f32> = out.by_ref().take(48_000 * 2 * 3).collect();
            let loud = heard.iter().filter(|s| s.abs() > 0.2).count() as f64 / (48_000.0 * 2.0);
            // rodio drops the last few hundredths of a second.
            assert!((loud - seconds).abs() < 0.06, "speed {speed}: heard {loud} s, expected {seconds}");
            assert!(heard.iter().all(|s| s.abs() < 0.26));
            assert!(sink.empty(), "speed {speed}: still playing after the end");
        }
        let (mixer, mut out) = rodio::mixer::mixer(stereo, rate);
        let sink = queue_samples(&mixer, rate, LineState::new(1.0), 1, 16_000, vec![0.25; 16_000]).unwrap();
        assert!(out.by_ref().take(9_600).any(|s| s > 0.2));
        sink.stop();
        assert!(out.take(48_000).skip(9_600).all(|s| s.abs() < 0.01));
        assert!(queue_samples(&mixer, rate, LineState::new(1.0), 0, 16_000, vec![]).is_err());
    }

    #[test]
    fn a_new_speed_applies_in_the_middle_of_a_line() {
        let (stereo, rate) = (NonZero::new(2).unwrap(), NonZero::new(48_000).unwrap());
        let (mixer, mut out) = rodio::mixer::mixer(stereo, rate);
        // Two seconds of a 200 Hz tone.
        let tone = (0..32_000).map(|n| 0.5 * (n as f32 * 200.0 * std::f32::consts::TAU / 16_000.0).sin()).collect();
        let line = LineState::new(1.0);
        let sink = queue_samples(&mixer, rate, line.clone(), 1, 16_000, tone).unwrap();
        let progress = || f32::from_bits(line.progress.load(Relaxed));

        let mut heard: Vec<f32> = out.by_ref().take(48_000).collect(); // half a second
        assert!((progress() - 0.25).abs() < 0.01, "{}", progress());
        line.speed.store(2f32.to_bits(), Relaxed);
        heard.extend(out.by_ref().take(48_000)); // one more second of the line
        assert!((progress() - 0.75).abs() < 0.01, "{}", progress());
        line.speed.store(0.5f32.to_bits(), Relaxed);
        heard.extend(out.by_ref().take(48_000)); // a quarter second
        assert!((progress() - 0.875).abs() < 0.01, "{}", progress());
        assert!(!sink.empty());

        // No click: the steepest step is that of the tone at double speed.
        let left: Vec<f32> = heard.iter().step_by(2).copied().collect();
        let steepest = left.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(steepest < 0.5 * 400.0 * std::f32::consts::TAU / 48_000.0 * 1.1, "{steepest}");

        assert!(out.take(48_000 * 2).skip(48_000).all(|s| s == 0.0), "the line ends");
        assert!(sink.empty());
    }

    #[test]
    fn integer_wavs_play_at_their_real_level() {
        let dir = tempfile::tempdir().unwrap();
        for bits in [8u16, 16, 24, 32] {
            let path = dir.path().join(format!("tone{bits}.wav"));
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: bits,
                sample_format: SampleFormat::Int,
            };
            let mut w = hound::WavWriter::create(&path, spec).unwrap();
            let full = 2f64.powi(i32::from(bits) - 1);
            for n in 0..48_000 {
                let v = (0.5 * (n as f64 * 0.05).sin() * full) as i32;
                w.write_sample(v).unwrap();
                w.write_sample(v).unwrap();
            }
            w.finalize().unwrap();
            let (s, ch, sr) = read_audio_slice(&path, 0.25, 0.75, 20.0).unwrap();
            assert_eq!((ch, sr), (2, 48_000));
            assert_eq!(s.len(), 48_000);
            let peak = s.iter().fold(0f32, |m, v| m.max(v.abs()));
            assert!((peak - 0.5).abs() < 0.02, "{bits}-bit peak {peak}");
        }
    }
}

#[test]
fn a_line_ending_before_it_starts_plays_nothing_instead_of_panicking() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clip.flac");
    // Not decodable either way; the slice math must not panic before or after decoding.
    std::fs::write(&path, b"not audio").unwrap();
    let _ = read_audio_slice(&path, 5.0, 1.0, 20.0);
    let wav = dir.path().join("clip.wav");
    crate::audio::write_wav_16k(&wav, &vec![0.1; 16000 * 3]).unwrap();
    let mp3ish = dir.path().join("clip.ogg");
    std::fs::copy(&wav, &mp3ish).unwrap(); // decodes through the fallback path
    let (s, _, _) = read_audio_slice(&mp3ish, 2.5, 1.0, 20.0).unwrap();
    assert!(s.is_empty());
}
