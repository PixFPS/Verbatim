use anyhow::{anyhow, Context, Result};
use hound::{SampleFormat, WavReader};
use rodio::{buffer::SamplesBuffer, OutputStream, OutputStreamHandle, Sink};
use std::path::{Path, PathBuf};
use std::time::Instant;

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
    _stream: Option<OutputStream>,
    stream_handle: Option<OutputStreamHandle>,
    sink: Option<Sink>,
    pub speed: f32,
    pub last_meta: Option<PlaybackMeta>,
    started_at: Option<Instant>,
}

impl AudioPlayer {
    pub fn new(speed: f32) -> Self {
        match OutputStream::try_default() {
            Ok(output) => Self::with_output(Some(output), speed),
            Err(e) => {
                tracing::warn!("Audio output device unavailable: {e}");
                Self::with_output(None, speed)
            }
        }
    }

    /// For tests: opens no device. cpal ties its device list to the first thread that asks
    /// for one, and test threads end while others still use it.
    #[cfg(test)]
    pub fn silent() -> Self {
        Self::with_output(None, 1.0)
    }

    fn with_output(output: Option<(OutputStream, OutputStreamHandle)>, speed: f32) -> Self {
        let (stream, handle) = output.unzip();
        Self {
            _stream: stream,
            stream_handle: handle,
            sink: None,
            speed: speed.clamp(0.5, 2.5),
            last_meta: None,
            started_at: None,
        }
    }

    pub fn set_speed(&mut self, speed: f32) {
        self.speed = speed.clamp(0.5, 2.5);
        if let Some(sink) = &self.sink {
            sink.set_speed(self.speed);
        }
    }

    pub fn is_playing(&self) -> bool {
        self.sink.as_ref().map(|s| !s.empty()).unwrap_or(false)
    }

    pub fn progress(&self) -> f32 {
        if !self.is_playing() {
            return 0.0;
        }
        if let (Some(started), Some(meta)) = (self.started_at, &self.last_meta) {
            let elapsed = started.elapsed().as_secs_f64() * self.speed as f64;
            return (elapsed / meta.duration_secs.max(0.05)).clamp(0.0, 1.0) as f32;
        }
        0.0
    }

    pub fn stop(&mut self) {
        if let Some(sink) = self.sink.take() {
            sink.stop();
        }
        self.started_at = None;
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
        self.stop();
        let handle = self
            .stream_handle
            .as_ref()
            .ok_or_else(|| anyhow!("No audio output device available"))?;

        let (samples, channels, sample_rate) = read_audio_slice(
            audio_path,
            (start_secs - 0.08).max(0.0),
            end_secs + 0.13,
            limit_secs,
        )?;

        if samples.is_empty() {
            return Err(anyhow!("No audio data found at this timestamp"));
        }

        let duration_secs = samples.len() as f64 / (channels as f64 * sample_rate as f64);
        let sink = Sink::try_new(handle)?;
        sink.set_speed(self.speed);
        sink.append(SamplesBuffer::new(channels, sample_rate, samples));
        sink.play();

        self.sink = Some(sink);
        self.started_at = Some(Instant::now());
        self.last_meta = Some(PlaybackMeta {
            row_index,
            start_secs,
            end_secs,
            duration_secs,
            kind_label,
            source_label,
            text_preview,
            audio_path: audio_path.to_path_buf(),
            limit_secs,
        });
        Ok(())
    }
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
