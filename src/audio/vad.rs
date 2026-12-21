use crate::audio::TARGET_SAMPLE_RATE;
use crate::models::{create_ort_session, resolve_silero_vad};
use ndarray::Array2;
use ort::value::TensorRef;

#[derive(Debug, Clone, Copy)]
pub struct SpeechChunk {
    pub start_sample: usize,
    pub end_sample: usize,
}

impl SpeechChunk {
    pub fn start_secs(&self) -> f64 {
        self.start_sample as f64 / TARGET_SAMPLE_RATE as f64
    }
    pub fn end_secs(&self) -> f64 {
        self.end_sample as f64 / TARGET_SAMPLE_RATE as f64
    }
}

/// Detects speech segments in 16 kHz mono audio.
/// Uses Silero VAD v5 ONNX if installed, otherwise uses a fast pure-Rust adaptive energy VAD.
/// Merges nearby speech regions into chunks of up to `max_chunk_secs` for clean ASR decoding.
pub fn detect_speech_chunks(
    audio: &[f32],
    max_chunk_secs: f64,
    min_silence_ms: u64,
    speech_pad_ms: u64,
    cfg: &crate::engines::TranscriptionConfig,
) -> Vec<SpeechChunk> {
    if audio.is_empty() {
        return Vec::new();
    }

    let raw_spans = if let Some(model_path) = resolve_silero_vad() {
        run_silero_vad(audio, &model_path, min_silence_ms, speech_pad_ms, cfg)
            .unwrap_or_else(|_| run_energy_vad(audio, min_silence_ms, speech_pad_ms))
    } else {
        run_energy_vad(audio, min_silence_ms, speech_pad_ms)
    };

    if raw_spans.is_empty() {
        return vec![SpeechChunk {
            start_sample: 0,
            end_sample: audio.len(),
        }];
    }

    merge_into_asr_chunks(&raw_spans, audio.len(), max_chunk_secs)
}

fn run_silero_vad(
    audio: &[f32],
    model_path: &std::path::Path,
    min_silence_ms: u64,
    speech_pad_ms: u64,
    cfg: &crate::engines::TranscriptionConfig,
) -> anyhow::Result<Vec<SpeechChunk>> {
    let mut session = create_ort_session(model_path, cfg.cpu_threads, cfg.use_gpu)?;

    let window = 512usize; // 32 ms at 16 kHz
    let context_len = 64usize;
    let mut state = ndarray::Array3::<f32>::zeros((2, 1, 128));
    let mut context = vec![0.0f32; context_len];
    let sr = ndarray::arr1(&[TARGET_SAMPLE_RATE as i64]);

    let threshold = 0.45f32;
    let min_silence_windows = ((min_silence_ms as f64 / 32.0).round() as usize).max(1);
    let pad_samples = ((speech_pad_ms as f64 / 1000.0) * TARGET_SAMPLE_RATE as f64) as usize;

    let mut spans = Vec::new();
    let mut in_speech = false;
    let mut speech_start = 0usize;
    let mut silence_count = 0usize;

    let mut pos = 0usize;
    while pos < audio.len() {
        let mut input_buf = Vec::with_capacity(context_len + window);
        input_buf.extend_from_slice(&context);
        let end = (pos + window).min(audio.len());
        input_buf.extend_from_slice(&audio[pos..end]);
        while input_buf.len() < context_len + window {
            input_buf.push(0.0);
        }
        context.copy_from_slice(&input_buf[input_buf.len() - context_len..]);

        let input_arr = Array2::from_shape_vec((1, context_len + window), input_buf)?;
        let outputs = session.run(ort::inputs![
            "input" => TensorRef::from_array_view(&input_arr)?,
            "state" => TensorRef::from_array_view(&state)?,
            "sr" => TensorRef::from_array_view(&sr)?
        ])?;

        let (_, prob_slice) = outputs[0].try_extract_tensor::<f32>()?;
        let prob = prob_slice.first().copied().unwrap_or(0.0);
        let (_, new_state_slice) = outputs[1].try_extract_tensor::<f32>()?;
        if new_state_slice.len() == state.len() {
            state.as_slice_mut().unwrap().copy_from_slice(new_state_slice);
        }

        if prob >= threshold {
            if !in_speech {
                in_speech = true;
                speech_start = pos.saturating_sub(pad_samples);
            }
            silence_count = 0;
        } else if in_speech {
            silence_count += 1;
            if silence_count >= min_silence_windows {
                let end_sample = (pos + pad_samples).min(audio.len());
                spans.push(SpeechChunk {
                    start_sample: speech_start,
                    end_sample,
                });
                in_speech = false;
                silence_count = 0;
            }
        }
        pos += window;
    }

    if in_speech {
        spans.push(SpeechChunk {
            start_sample: speech_start,
            end_sample: audio.len(),
        });
    }

    Ok(spans)
}

fn run_energy_vad(
    audio: &[f32],
    min_silence_ms: u64,
    speech_pad_ms: u64,
) -> Vec<SpeechChunk> {
    let frame = 480usize; // 30 ms
    let mut energies = Vec::with_capacity(audio.len() / frame + 1);
    for chunk in audio.chunks(frame) {
        let rms = (chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len().max(1) as f32).sqrt();
        energies.push(rms);
    }
    if energies.is_empty() {
        return Vec::new();
    }

    let mut sorted = energies.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let noise_floor = sorted[sorted.len() / 5];
    let p90 = sorted[(sorted.len() * 9) / 10];
    let threshold = (noise_floor * 2.4).max(0.006).min(p90 * 0.45);

    let min_silence_frames = ((min_silence_ms as f64 / 30.0).round() as usize).max(1);
    let pad_samples = ((speech_pad_ms as f64 / 1000.0) * TARGET_SAMPLE_RATE as f64) as usize;

    let mut spans = Vec::new();
    let mut in_speech = false;
    let mut start = 0usize;
    let mut silence_frames = 0usize;

    for (i, &rms) in energies.iter().enumerate() {
        let sample_pos = i * frame;
        if rms >= threshold {
            if !in_speech {
                in_speech = true;
                start = sample_pos.saturating_sub(pad_samples);
            }
            silence_frames = 0;
        } else if in_speech {
            silence_frames += 1;
            if silence_frames >= min_silence_frames {
                spans.push(SpeechChunk {
                    start_sample: start,
                    end_sample: (sample_pos + pad_samples).min(audio.len()),
                });
                in_speech = false;
                silence_frames = 0;
            }
        }
    }
    if in_speech {
        spans.push(SpeechChunk {
            start_sample: start,
            end_sample: audio.len(),
        });
    }
    spans
}

fn merge_into_asr_chunks(
    spans: &[SpeechChunk],
    total_samples: usize,
    max_chunk_secs: f64,
) -> Vec<SpeechChunk> {
    let max_samples = (max_chunk_secs * TARGET_SAMPLE_RATE as f64) as usize;
    let mut merged: Vec<SpeechChunk> = Vec::new();

    for &sp in spans {
        let mut s = sp.start_sample;
        let e = sp.end_sample.min(total_samples);
        while e > s {
            let cur_end = (s + max_samples).min(e);
            if let Some(last) = merged.last_mut() {
                if cur_end.saturating_sub(last.start_sample) <= max_samples
                    && s <= last.end_sample + TARGET_SAMPLE_RATE as usize * 2
                {
                    last.end_sample = last.end_sample.max(cur_end);
                    s = cur_end;
                    continue;
                }
            }
            merged.push(SpeechChunk {
                start_sample: s,
                end_sample: cur_end,
            });
            s = cur_end;
        }
    }
    merged
}
