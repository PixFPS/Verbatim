use crate::audio::vad::{detect_speech_chunks, SpeechChunk};
use crate::audio::TARGET_SAMPLE_RATE;
use crate::engines::{AsrSegment, TranscriptionConfig, TranscriptionOutput};
use crate::project::WordTiming;
use anyhow::{anyhow, Context, Result};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

pub fn transcribe_whisper<F>(
    audio_16k: &[f32],
    model_path: &Path,
    cfg: &TranscriptionConfig,
    cancel: Arc<AtomicBool>,
    on_progress: &mut F,
) -> Result<TranscriptionOutput>
where
    F: FnMut(f32, &str),
{
    if audio_16k.is_empty() {
        return Err(anyhow!("Audio is empty"));
    }

    on_progress(0.02, "Loading Whisper model...");

    let path = model_path.to_str().ok_or_else(|| anyhow!("Invalid model path"))?;
    let load = |gpu| {
        let mut params = WhisperContextParameters::default();
        params.use_gpu(gpu);
        WhisperContext::new_with_params(path, params)
    };
    let ctx = load(cfg.use_gpu).or_else(|e| {
        if !cfg.use_gpu { return Err(e); }
        tracing::warn!("Whisper GPU initialization failed ({e}). Retrying on CPU.");
        load(false)
    })
    .with_context(|| format!("Failed to load Whisper GGML model {}", model_path.display()))?;

    let mut state = ctx.create_state().context("Failed to create Whisper state")?;

    let chunks: Vec<SpeechChunk> = if cfg.use_vad {
        on_progress(0.05, "Detecting speech activity (VAD)...");
        detect_speech_chunks(audio_16k, 28.0, 450, 250, cfg)
    } else {
        vec![SpeechChunk {
            start_sample: 0,
            end_sample: audio_16k.len(),
        }]
    };

    let total_samples: usize = chunks
        .iter()
        .map(|c| c.end_sample.saturating_sub(c.start_sample))
        .sum::<usize>()
        .max(1);

    let mut processed_samples = 0usize;
    let mut all_segments = Vec::new();
    let mut detected_lang: Option<String> = None;

    for (chunk_idx, chunk) in chunks.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(anyhow!("Transcription canceled"));
        }

        let slice = &audio_16k[chunk.start_sample..chunk.end_sample.min(audio_16k.len())];
        if slice.len() < TARGET_SAMPLE_RATE as usize / 10 {
            processed_samples += slice.len();
            continue;
        }

        let offset_secs = chunk.start_secs();
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(cfg.cpu_threads.clamp(1, crate::compute::max_threads()) as i32);
        params.set_translate(cfg.translate);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_token_timestamps(cfg.word_timestamps);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);

        if cfg.language == "auto" || cfg.language.is_empty() {
            params.set_language(None);
        } else {
            params.set_language(Some(cfg.language.as_str()));
        }

        if !cfg.initial_prompt.trim().is_empty() {
            params.set_initial_prompt(cfg.initial_prompt.trim());
        }

        // Note: whisper-rs 0.16.0's `set_abort_callback_safe` has an upstream double-box UB bug
        // that causes `whisper_full_with_state: failed to encode (-6)` on Vulkan GPUs.
        // We check `cancel` cleanly before and after each chunk instead.

        let frac_base = 0.08 + 0.88 * (processed_samples as f32 / total_samples as f32);
        on_progress(
            frac_base,
            &format!(
                "Transcribing chunk {}/{} ({:.0}%)",
                chunk_idx + 1,
                chunks.len(),
                frac_base * 100.0
            ),
        );

        state
            .full(params, slice)
            .map_err(|e| anyhow!("Whisper inference failed: {e}"))?;

        if cancel.load(Ordering::Relaxed) {
            return Err(anyhow!("Transcription canceled"));
        }

        if detected_lang.is_none() {
            let lang_id = state.full_lang_id_from_state();
            if let Some(lang_str) = whisper_rs::get_lang_str(lang_id) {
                detected_lang = Some(lang_str.to_string());
            }
        }

        let num_segments = state.full_n_segments();
        for s_idx in 0..num_segments {
            let Some(seg) = state.get_segment(s_idx) else {
                continue;
            };
            let raw_text = seg.to_str_lossy().unwrap_or_default().trim().to_string();
            if raw_text.is_empty() || is_whisper_hallucination(&raw_text) {
                continue;
            }
            let start = offset_secs + seg.start_timestamp() as f64 / 100.0;
            let end = offset_secs + seg.end_timestamp() as f64 / 100.0;

            let mut words = Vec::new();
            if cfg.word_timestamps {
                let n_tok = seg.n_tokens();
                let mut cur_word = String::new();
                let mut cur_start = start;
                let mut cur_end = end;
                let mut cur_prob = 0.0f32;
                let mut cur_tok_count = 0usize;

                for t_idx in 0..n_tok {
                    let Some(tok) = seg.get_token(t_idx) else {
                        continue;
                    };
                    let piece = tok.to_str_lossy().unwrap_or_default().to_string();
                    if piece.starts_with("[_") || piece.starts_with("<|") {
                        continue;
                    }
                    let td = tok.token_data();
                    let t_start = offset_secs + (td.t0 as f64 / 100.0);
                    let t_end = offset_secs + (td.t1 as f64 / 100.0).max(td.t0 as f64 / 100.0 + 0.02);

                    if (piece.starts_with(' ') || piece.starts_with('\t')) && !cur_word.is_empty() {
                        words.push(WordTiming {
                            start: cur_start,
                            end: cur_end.max(cur_start + 0.03),
                            text: cur_word.trim().to_string(),
                            probability: Some(cur_prob / cur_tok_count.max(1) as f32),
                        });
                        cur_word.clear();
                        cur_start = t_start;
                        cur_end = t_end;
                        cur_prob = td.p;
                        cur_tok_count = 1;
                    } else if cur_word.is_empty() {
                        cur_start = t_start;
                        cur_end = t_end;
                        cur_prob = td.p;
                        cur_tok_count = 1;
                    } else {
                        cur_end = cur_end.max(t_end);
                        cur_prob += td.p;
                        cur_tok_count += 1;
                    }
                    cur_word.push_str(&piece);
                }
                if !cur_word.trim().is_empty() {
                    words.push(WordTiming {
                        start: cur_start,
                        end: cur_end.max(cur_start + 0.03),
                        text: cur_word.trim().to_string(),
                        probability: Some(cur_prob / cur_tok_count.max(1) as f32),
                    });
                }
            }

            if words.is_empty() {
                words = estimate_word_timings(&raw_text, start, end);
            }

            all_segments.push(AsrSegment {
                start,
                end: end.max(start + 0.05),
                text: raw_text,
                words,
            });
        }

        processed_samples += slice.len();
    }

    on_progress(0.98, "Finalizing transcript...");
    let model_label = model_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Whisper")
        .to_string();

    Ok(TranscriptionOutput {
        segments: all_segments,
        detected_language: detected_lang,
        model_label,
    })
}

fn is_whisper_hallucination(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "[blank_audio]" | "(blank audio)" | "[silence]" | "(silence)" | "[music]" | "thank you."
    ) && lower.starts_with('[')
}

pub fn estimate_word_timings(text: &str, start: f64, end: f64) -> Vec<WordTiming> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.is_empty() {
        return Vec::new();
    }
    let total_chars: usize = parts.iter().map(|w| w.len().max(1)).sum();
    let dur = (end - start).max(0.05);
    let mut t = start;
    let mut out = Vec::with_capacity(parts.len());
    for w in parts {
        let frac = w.len().max(1) as f64 / total_chars as f64;
        let w_end = (t + dur * frac).min(end.max(start + 0.05));
        out.push(WordTiming {
            start: t,
            end: w_end.max(t + 0.03),
            text: w.to_string(),
            probability: None,
        });
        t = w_end;
    }
    out
}
