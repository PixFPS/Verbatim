use crate::audio::vad::detect_speech_chunks;
use crate::audio::TARGET_SAMPLE_RATE;
use crate::engines::whisper::estimate_word_timings;
use crate::engines::{AsrSegment, TranscriptionConfig, TranscriptionOutput};
use crate::models::create_ort_session;
use crate::project::WordTiming;
use anyhow::{anyhow, Context, Result};
use ndarray::{Array1, Array2, Array3, ArrayD, IxDyn};
use crate::compute::Session;
use ort::value::TensorRef;
use rustfft::{num_complex::Complex, FftPlanner};
use std::collections::HashMap;
use std::f32::consts::PI;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Moonshine Tiny / Base ONNX inference (variable-length audio encoder-decoder).
pub fn transcribe_moonshine<F>(
    audio_16k: &[f32],
    model_dir: &Path,
    model_name: &str,
    cfg: &TranscriptionConfig,
    cancel: Arc<AtomicBool>,
    on_progress: &mut F,
) -> Result<TranscriptionOutput>
where
    F: FnMut(f32, &str),
{
    on_progress(0.03, &format!("Loading {model_name}..."));
    let threads = cfg.cpu_threads;

    let mut preprocess = create_ort_session(&model_dir.join("preprocess.onnx"), threads, cfg.use_gpu)?;
    let mut encode = create_ort_session(&model_dir.join("encode.int8.onnx"), threads, cfg.use_gpu)?;
    let mut uncached = create_ort_session(&model_dir.join("uncached_decode.int8.onnx"), threads, cfg.use_gpu)?;
    let mut cached = create_ort_session(&model_dir.join("cached_decode.int8.onnx"), threads, cfg.use_gpu)?;

    let vocab_vec = load_vocab_txt(&model_dir.join("tokens.txt"))?;
    let vocab: HashMap<i64, String> = vocab_vec
        .into_iter()
        .enumerate()
        .map(|(i, s)| (i as i64, s))
        .collect();

    on_progress(0.08, "Segmenting speech with VAD...");
    let chunks = detect_speech_chunks(audio_16k, 20.0, 400, 200, cfg);
    let mut segments = Vec::new();

    for (idx, chunk) in chunks.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(anyhow!("Transcription canceled"));
        }
        let slice = &audio_16k[chunk.start_sample..chunk.end_sample.min(audio_16k.len())];
        if slice.len() < TARGET_SAMPLE_RATE as usize / 8 {
            continue;
        }
        let pct = 0.1 + 0.85 * (idx as f32 / chunks.len().max(1) as f32);
        on_progress(
            pct,
            &format!("Moonshine transcribing {}/{}", idx + 1, chunks.len()),
        );

        let text = run_moonshine_chunk(
            slice,
            &mut preprocess,
            &mut encode,
            &mut uncached,
            &mut cached,
            &vocab,
        )?;
        let text = text.trim().to_string();
        if !text.is_empty() {
            let start = chunk.start_secs();
            let end = chunk.end_secs();
            segments.push(AsrSegment {
                start,
                end,
                words: estimate_word_timings(&text, start, end),
                text,
            });
        }
    }

    on_progress(0.98, "Done");
    Ok(TranscriptionOutput {
        segments,
        detected_language: Some("en".to_string()),
        model_label: model_name.to_string(),
    })
}

fn run_moonshine_chunk(
    audio: &[f32],
    preprocess: &mut Session,
    encode: &mut Session,
    uncached: &mut Session,
    cached: &mut Session,
    vocab: &HashMap<i64, String>,
) -> Result<String> {
    let audio_arr = Array2::from_shape_vec((1, audio.len()), audio.to_vec())?;
    let pre_out = preprocess.run(ort::inputs![TensorRef::from_array_view(&audio_arr)?])?;
    let (pre_shape, pre_data) = pre_out[0].try_extract_tensor::<f32>()?;
    let pre_dims: Vec<usize> = pre_shape.iter().map(|&d| d as usize).collect();
    let seq_len = *pre_dims.get(1).unwrap_or(&1) as i64;
    let pre_tensor = ArrayD::from_shape_vec(IxDyn(&pre_dims), pre_data.to_vec())?;
    let ctx_len_arr = Array1::from_vec(vec![seq_len]);

    let enc_out = encode.run(ort::inputs![
        TensorRef::from_array_view(&pre_tensor)?,
        TensorRef::from_array_view(&ctx_len_arr)?
    ])?;
    let (enc_shape, enc_data) = enc_out[0].try_extract_tensor::<f32>()?;
    let enc_dims: Vec<usize> = enc_shape.iter().map(|&d| d as usize).collect();
    let enc_tensor = ArrayD::from_shape_vec(IxDyn(&enc_dims), enc_data.to_vec())?;

    let mut tokens: Vec<i64> = vec![1]; // BOS = 1, EOS = 2
    let max_tokens = ((audio.len() as f64 / TARGET_SAMPLE_RATE as f64) * 6.5).ceil() as usize + 8;

    let mut next_tok;
    let mut cache: Vec<ArrayD<f32>> = Vec::new();
    {
        let init_tok = Array2::from_shape_vec((1, 1), vec![1i64])?;
        let init_seq = Array1::from_vec(vec![1i64]);
        let step_out = uncached.run(ort::inputs![
            TensorRef::from_array_view(&init_tok)?,
            TensorRef::from_array_view(&enc_tensor)?,
            TensorRef::from_array_view(&init_seq)?
        ])?;

        next_tok = argmax_last_logit(&step_out[0])?;
        if next_tok == 2 {
            return Ok(String::new());
        }
        tokens.push(next_tok);

        for i in 1..step_out.len() {
            let (sh, data) = step_out[i].try_extract_tensor::<f32>()?;
            let dims: Vec<usize> = sh.iter().map(|&d| d as usize).collect();
            cache.push(ArrayD::from_shape_vec(IxDyn(&dims), data.to_vec())?);
        }
    }

    for step in 2..max_tokens.min(384) {
        let tok_arr = Array2::from_shape_vec((1, 1), vec![next_tok])?;
        let seq_arr = Array1::from_vec(vec![step as i64]);
        let mut next_cache: Vec<ArrayD<f32>> = Vec::with_capacity(cache.len());
        {
            let mut dyn_inputs: Vec<ort::session::SessionInputValue<'_>> =
                Vec::with_capacity(3 + cache.len());
            dyn_inputs.push(TensorRef::from_array_view(&tok_arr)?.into());
            dyn_inputs.push(TensorRef::from_array_view(&enc_tensor)?.into());
            dyn_inputs.push(TensorRef::from_array_view(&seq_arr)?.into());
            for c in &cache {
                dyn_inputs.push(TensorRef::from_array_view(c)?.into());
            }

            let step_out = cached.run(dyn_inputs.as_slice())?;
            next_tok = argmax_last_logit(&step_out[0])?;
            if next_tok == 2 {
                break;
            }
            tokens.push(next_tok);

            for i in 1..step_out.len() {
                let (sh, data) = step_out[i].try_extract_tensor::<f32>()?;
                let dims: Vec<usize> = sh.iter().map(|&d| d as usize).collect();
                next_cache.push(ArrayD::from_shape_vec(IxDyn(&dims), data.to_vec())?);
            }
        }
        cache = next_cache;
    }

    Ok(decode_sentencepiece_tokens(&tokens[1..], vocab))
}

fn argmax_last_logit(val: &ort::value::Value) -> Result<i64> {
    let (shape, data) = val.try_extract_tensor::<f32>()?;
    let vocab_size = *shape.last().ok_or_else(|| anyhow!("Empty logits"))? as usize;
    let start = data.len().saturating_sub(vocab_size);
    let slice = &data[start..];
    let mut best_i = 0usize;
    let mut best_v = f32::NEG_INFINITY;
    for (i, &v) in slice.iter().enumerate() {
        if v > best_v {
            best_v = v;
            best_i = i;
        }
    }
    Ok(best_i as i64)
}

fn load_hf_tokenizer_vocab(path: &Path) -> Result<HashMap<i64, String>> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read tokenizer {}", path.display()))?;
    let val: serde_json::Value = serde_json::from_str(&raw)?;
    let mut map = HashMap::new();
    if let Some(obj) = val
        .get("model")
        .and_then(|m| m.get("vocab"))
        .and_then(|v| v.as_object())
    {
        for (tok, id) in obj {
            if let Some(i) = id.as_i64() {
                map.insert(i, tok.clone());
            }
        }
    }
    Ok(map)
}

fn decode_sentencepiece_tokens(ids: &[i64], vocab: &HashMap<i64, String>) -> String {
    let mut s = String::new();
    for id in ids {
        if let Some(piece) = vocab.get(id) {
            if piece.starts_with('<') && piece.ends_with('>') {
                continue;
            }
            s.push_str(piece);
        }
    }
    s.replace('\u{2581}', " ").trim().to_string()
}

/// NVIDIA Parakeet TDT 0.6B v2 ONNX inference (NeMo 128-mel log-filterbank + FastConformer + TDT decoder).
pub fn transcribe_parakeet<F>(
    audio_16k: &[f32],
    model_dir: &Path,
    model_name: &str,
    cfg: &TranscriptionConfig,
    cancel: Arc<AtomicBool>,
    on_progress: &mut F,
) -> Result<TranscriptionOutput>
where
    F: FnMut(f32, &str),
{
    on_progress(0.03, &format!("Loading {model_name}..."));
    let threads = cfg.cpu_threads;

    let mut encoder = create_ort_session(&model_dir.join("encoder-model.int8.onnx"), threads, cfg.use_gpu)?;
    let mut decoder_joint = create_ort_session(&model_dir.join("decoder_joint-model.int8.onnx"), threads, cfg.use_gpu)?;

    let vocab = load_vocab_txt(&model_dir.join("vocab.txt"))?;
    let blank_id = (vocab.len().saturating_sub(1)) as i32;
    let vocab_size = vocab.len();
    let durations: [usize; 5] = [0, 1, 2, 3, 4];

    on_progress(0.08, "Detecting speech chunks...");
    let chunks = detect_speech_chunks(audio_16k, 30.0, 450, 250, cfg);
    let mut segments = Vec::new();

    for (idx, chunk) in chunks.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(anyhow!("Transcription canceled"));
        }
        let slice = &audio_16k[chunk.start_sample..chunk.end_sample.min(audio_16k.len())];
        if slice.len() < TARGET_SAMPLE_RATE as usize / 8 {
            continue;
        }
        let pct = 0.1 + 0.85 * (idx as f32 / chunks.len().max(1) as f32);
        on_progress(
            pct,
            &format!("Parakeet TDT transcribing {}/{}", idx + 1, chunks.len()),
        );

        let feats = compute_nemo_log_mel_128(slice); // (128, T)
        let t_frames = feats.ncols();
        if t_frames < 4 {
            continue;
        }
        let feat_3d = feats.insert_axis(ndarray::Axis(0)); // (1, 128, T)
        let len_arr = Array1::from_vec(vec![t_frames as i64]);

        let enc_out = encoder.run(ort::inputs![
            "audio_signal" => TensorRef::from_array_view(&feat_3d)?,
            "length" => TensorRef::from_array_view(&len_arr)?
        ])?;
        let device = if encoder.uses_gpu() { "DirectML" } else { "CPU" };
        on_progress(pct, &format!("Parakeet · {device} encoder · {}/{}", idx + 1, chunks.len()));
        let (enc_shape, enc_data) = enc_out[0].try_extract_tensor::<f32>()?;
        // enc_shape: (1, D, T_enc)
        let enc_dim = enc_shape[1] as usize;
        let enc_len = enc_shape[2] as usize;

        // TDT greedy decoding with 2-layer LSTM state (2, 1, 640)
        let mut h = Array3::<f32>::zeros((2, 1, 640));
        let mut c = Array3::<f32>::zeros((2, 1, 640));
        let mut last_token = blank_id;
        let mut t = 0usize;
        let mut emitted: Vec<(usize, i32)> = Vec::new();
        let frame_step_secs = 0.08; // 8x subsampling * 10ms hop

        while t < enc_len {
            let mut enc_frame = vec![0.0f32; enc_dim];
            for d in 0..enc_dim {
                enc_frame[d] = enc_data[d * enc_len + t];
            }
            let enc_t = Array3::from_shape_vec((1, enc_dim, 1), enc_frame)?;
            let targets = Array2::from_shape_vec((1, 1), vec![last_token])?;
            let target_len = Array1::from_vec(vec![1i32]);

            let out = decoder_joint.run(ort::inputs![
                "encoder_outputs" => TensorRef::from_array_view(&enc_t)?,
                "targets" => TensorRef::from_array_view(&targets)?,
                "target_length" => TensorRef::from_array_view(&target_len)?,
                "input_states_1" => TensorRef::from_array_view(&h)?,
                "input_states_2" => TensorRef::from_array_view(&c)?
            ])?;

            let (_, logits) = out[0].try_extract_tensor::<f32>()?;
            let tok_logits = &logits[..vocab_size.min(logits.len())];
            let dur_logits = if logits.len() >= vocab_size + durations.len() {
                &logits[vocab_size..vocab_size + durations.len()]
            } else {
                &[]
            };

            let best_tok = tok_logits
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(i, _)| i as i32)
                .unwrap_or(blank_id);

            let best_dur_idx = dur_logits
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(i, _)| i)
                .unwrap_or(1);
            let skip = durations.get(best_dur_idx).copied().unwrap_or(1);

            if best_tok != blank_id {
                emitted.push((t, best_tok));
                last_token = best_tok;
                // Update LSTM states only on non-blank emission
                if let Ok((_, h_new)) = out[2].try_extract_tensor::<f32>() {
                    if h_new.len() == h.len() {
                        h.as_slice_mut().unwrap().copy_from_slice(h_new);
                    }
                }
                if let Ok((_, c_new)) = out[3].try_extract_tensor::<f32>() {
                    if c_new.len() == c.len() {
                        c.as_slice_mut().unwrap().copy_from_slice(c_new);
                    }
                }
                t += skip;
            } else {
                t += skip.max(1);
            }
        }

        if !emitted.is_empty() {
            let offset = chunk.start_secs();
            let mut words: Vec<WordTiming> = Vec::new();
            let mut full_text = String::new();
            for (frame_t, tok_id) in emitted {
                let piece = vocab.get(tok_id as usize).map(String::as_str).unwrap_or("");
                let w_start = offset + frame_t as f64 * frame_step_secs;
                let w_end = w_start + 0.16;
                if let Some(stripped) = piece.strip_prefix('\u{2581}') {
                    if !full_text.is_empty() {
                        full_text.push(' ');
                    }
                    full_text.push_str(stripped);
                    words.push(WordTiming {
                        start: w_start,
                        end: w_end,
                        text: stripped.to_string(),
                        probability: None,
                    });
                } else {
                    full_text.push_str(piece);
                    if let Some(last) = words.last_mut() {
                        last.text.push_str(piece);
                        last.end = w_end;
                    } else {
                        words.push(WordTiming {
                            start: w_start,
                            end: w_end,
                            text: piece.to_string(),
                            probability: None,
                        });
                    }
                }
            }
            let text = full_text.trim().to_string();
            if !text.is_empty() {
                segments.push(AsrSegment {
                    start: chunk.start_secs(),
                    end: chunk.end_secs(),
                    text,
                    words,
                });
            }
        }
    }

    on_progress(0.98, "Done");
    Ok(TranscriptionOutput {
        segments,
        detected_language: Some("en".to_string()),
        model_label: model_name.to_string(),
    })
}

fn load_vocab_txt(path: &Path) -> Result<Vec<String>> {
    let raw = std::fs::read_to_string(path)?;
    let mut entries: Vec<(usize, String)> = Vec::new();
    for line in raw.lines() {
        if let Some((tok, idx_str)) = line.rsplit_once(' ') {
            if let Ok(idx) = idx_str.trim().parse::<usize>() {
                entries.push((idx, tok.to_string()));
            }
        }
    }
    entries.sort_by_key(|(i, _)| *i);
    Ok(entries.into_iter().map(|(_, t)| t).collect())
}

/// Computes NeMo-compatible 128-bin log-mel spectrogram with per-feature normalization, shape (128, T).
fn compute_nemo_log_mel_128(audio: &[f32]) -> Array2<f32> {
    let sr = TARGET_SAMPLE_RATE as f32;
    let n_fft = 512usize;
    let win_len = 400usize; // 25ms
    let hop_len = 160usize; // 10ms
    let n_mels = 128usize;

    // Pre-emphasis 0.97
    let mut pre = Vec::with_capacity(audio.len());
    for i in 0..audio.len() {
        let v = if i == 0 {
            audio[0]
        } else {
            audio[i] - 0.97 * audio[i - 1]
        };
        pre.push(v);
    }

    // Hann window
    let window: Vec<f32> = (0..win_len)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / win_len as f32).cos())
        .collect();

    let mel_fb = build_mel_filterbank(n_mels, n_fft, sr, 0.0, sr * 0.5);
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(n_fft);

    let pad = n_fft / 2;
    let n_frames = if pre.len() + 2 * pad >= win_len {
        (pre.len() + 2 * pad - win_len) / hop_len + 1
    } else {
        0
    };

    let mut out = Array2::<f32>::zeros((n_mels, n_frames));
    let mut buf = vec![Complex::new(0.0f32, 0.0f32); n_fft];
    let n_bins = n_fft / 2 + 1;

    for frame_i in 0..n_frames {
        let start = frame_i * hop_len;
        for c in buf.iter_mut() {
            *c = Complex::new(0.0, 0.0);
        }
        for j in 0..win_len {
            let idx = start + j;
            let sample = if idx >= pad && idx - pad < pre.len() {
                pre[idx - pad]
            } else {
                0.0
            };
            buf[j] = Complex::new(sample * window[j], 0.0);
        }
        fft.process(&mut buf);

        let mut power = vec![0.0f32; n_bins];
        for k in 0..n_bins {
            power[k] = buf[k].norm_sqr();
        }
        for m in 0..n_mels {
            let mut sum = 0.0f32;
            let row = &mel_fb[m];
            for k in 0..n_bins {
                sum += row[k] * power[k];
            }
            out[(m, frame_i)] = (sum + 1e-5).ln();
        }
    }

    // Per-feature mean/std normalization (NeMo standard)
    if n_frames > 1 {
        for m in 0..n_mels {
            let mean: f32 = (0..n_frames).map(|t| out[(m, t)]).sum::<f32>() / n_frames as f32;
            let var: f32 = (0..n_frames)
                .map(|t| {
                    let d = out[(m, t)] - mean;
                    d * d
                })
                .sum::<f32>()
                / (n_frames - 1) as f32;
            let inv_std = 1.0 / (var.sqrt() + 1e-5);
            for t in 0..n_frames {
                out[(m, t)] = (out[(m, t)] - mean) * inv_std;
            }
        }
    }
    out
}

pub fn build_mel_filterbank(
    n_mels: usize,
    n_fft: usize,
    sr: f32,
    f_min: f32,
    f_max: f32,
) -> Vec<Vec<f32>> {
    let hz_to_mel = |hz: f32| 2595.0 * (1.0 + hz / 700.0).log10();
    let mel_to_hz = |mel: f32| 700.0 * (10.0f32.powf(mel / 2595.0) - 1.0);

    let mel_min = hz_to_mel(f_min);
    let mel_max = hz_to_mel(f_max);
    let n_bins = n_fft / 2 + 1;

    let points: Vec<f32> = (0..=n_mels + 1)
        .map(|i| {
            let m = mel_min + (mel_max - mel_min) * (i as f32 / (n_mels + 1) as f32);
            mel_to_hz(m)
        })
        .collect();

    let mut fb = vec![vec![0.0f32; n_bins]; n_mels];
    for m in 0..n_mels {
        let f_left = points[m];
        let f_center = points[m + 1];
        let f_right = points[m + 2];
        for k in 0..n_bins {
            let freq = k as f32 * sr / n_fft as f32;
            if freq >= f_left && freq <= f_center && f_center > f_left {
                fb[m][k] = (freq - f_left) / (f_center - f_left);
            } else if freq > f_center && freq <= f_right && f_right > f_center {
                fb[m][k] = (f_right - freq) / (f_right - f_center);
            }
        }
    }
    fb
}
