use crate::audio::TARGET_SAMPLE_RATE;
use crate::engines::whisper::estimate_word_timings;
use crate::engines::{AsrSegment, TranscriptionConfig, TranscriptionOutput};
use crate::project::WordTiming;
use crate::storage::ApiProfile;
use anyhow::{anyhow, Context, Result};
use hound::{SampleFormat, WavSpec, WavWriter};
use reqwest::blocking::multipart::{Form, Part};
use serde_json::Value;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn validate_api_url(base: &str, has_key: bool) -> Result<bool> {
    let url = reqwest::Url::parse(base).map_err(|_| anyhow!("Invalid API base URL"))?;
    if !url.username().is_empty() || url.password().is_some()
        || url.query().is_some() || url.fragment().is_some()
    {
        return Err(anyhow!("Use the API Key field. Base URLs cannot include credentials, a query or a fragment."));
    }
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(url.scheme() == "https" || (local && url.scheme() == "http")) {
        return Err(anyhow!("Remote APIs require HTTPS."));
    }
    if !local && !has_key {
        return Err(anyhow!("Enter an API key in Settings for this session."));
    }
    Ok(local)
}

/// Transcribes via any OpenAI-compatible Audio API (OpenAI, Groq, local whisper/speaches server).
/// Automatically splits audio into ~10-minute chunks (< 20 MB WAV each) to stay under the 25 MB limit.
pub fn transcribe_openai_compatible<F>(
    audio_16k: &[f32],
    profile: &ApiProfile,
    cfg: &TranscriptionConfig,
    cancel: Arc<AtomicBool>,
    on_progress: &mut F,
) -> Result<TranscriptionOutput>
where
    F: FnMut(f32, &str),
{
    let base = profile.base_url.trim().trim_end_matches('/');
    let local = validate_api_url(base, !profile.api_key.trim().is_empty())?;
    let route = if cfg.translate { "translations" } else { "transcriptions" };
    let endpoint = format!("{base}/audio/{route}");
    let mut client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(300));
    if local {
        client = client.no_proxy();
    }
    let client = client.build()?;

    let chunk_samples = (TARGET_SAMPLE_RATE as usize) * 600; // 10 minutes ~ 19.2 MB 16-bit WAV
    let total_chunks = (audio_16k.len() + chunk_samples - 1) / chunk_samples.max(1);
    let mut all_segments = Vec::new();
    let mut detected_lang = None;

    for (idx, slice) in audio_16k.chunks(chunk_samples).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(anyhow!("Transcription canceled"));
        }
        let offset_secs = (idx * chunk_samples) as f64 / TARGET_SAMPLE_RATE as f64;
        let pct = 0.05 + 0.9 * (idx as f32 / total_chunks.max(1) as f32);
        on_progress(
            pct,
            &format!("Uploading chunk {}/{} to {}...", idx + 1, total_chunks, profile.name),
        );

        let wav_bytes = encode_wav_bytes(slice)?;
        let file_part = Part::bytes(wav_bytes)
            .file_name(format!("chunk_{idx}.wav"))
            .mime_str("audio/wav")?;

        let mut form = Form::new()
            .part("file", file_part)
            .text("model", profile.model.clone())
            .text("response_format", "verbose_json");

        if !cfg.translate && cfg.language != "auto" && !cfg.language.is_empty() {
            form = form.text("language", cfg.language.clone());
        }
        if !cfg.initial_prompt.trim().is_empty() {
            form = form.text("prompt", cfg.initial_prompt.trim().to_string());
        }
        if cfg.word_timestamps {
            form = form
                .text("timestamp_granularities[]", "word")
                .text("timestamp_granularities[]", "segment");
        }

        let mut req = client.post(&endpoint).multipart(form);
        if !profile.api_key.trim().is_empty() {
            req = req.bearer_auth(profile.api_key.trim());
        }

        let resp = req
            .send()
            .map_err(|_| anyhow!("API request failed"))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(anyhow!("API error ({status})"));
        }

        let body = resp.text().map_err(|_| anyhow!("Failed to read API response"))?;
        let json: Value = serde_json::from_str(&body).context("Invalid JSON response from API")?;

        if detected_lang.is_none() {
            detected_lang = json
                .get("language")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
        }

        let chunk_words: Vec<WordTiming> = json
            .get("words")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|w| {
                        let text = w.get("word")?.as_str()?.trim().to_string();
                        let s = offset_secs + w.get("start")?.as_f64()?;
                        let e = offset_secs + w.get("end")?.as_f64()?;
                        Some(WordTiming {
                            start: s,
                            end: e.max(s + 0.03),
                            text,
                            probability: None,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        if let Some(segs) = json.get("segments").and_then(|v| v.as_array()) {
            for seg in segs {
                let text = seg
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if text.is_empty() {
                    continue;
                }
                let start = offset_secs + seg.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let end = offset_secs + seg.get("end").and_then(|v| v.as_f64()).unwrap_or(start + 1.0);
                let words: Vec<WordTiming> = chunk_words
                    .iter()
                    .filter(|w| w.start >= start - 0.1 && w.end <= end + 0.15)
                    .cloned()
                    .collect();
                let words = if words.is_empty() {
                    estimate_word_timings(&text, start, end)
                } else {
                    words
                };
                all_segments.push(AsrSegment {
                    start,
                    end: end.max(start + 0.05),
                    text,
                    words,
                });
            }
        } else if let Some(text) = json.get("text").and_then(|v| v.as_str()) {
            let text = text.trim().to_string();
            if !text.is_empty() {
                let end = offset_secs + slice.len() as f64 / TARGET_SAMPLE_RATE as f64;
                all_segments.push(AsrSegment {
                    start: offset_secs,
                    end,
                    words: if chunk_words.is_empty() {
                        estimate_word_timings(&text, offset_secs, end)
                    } else {
                        chunk_words
                    },
                    text,
                });
            }
        }
    }

    on_progress(0.98, "Done");
    Ok(TranscriptionOutput {
        segments: all_segments,
        detected_language: detected_lang,
        model_label: format!("{} ({})", profile.name, profile.model),
    })
}

fn encode_wav_bytes(samples: &[f32]) -> Result<Vec<u8>> {
    let mut cursor = Cursor::new(Vec::with_capacity(samples.len() * 2 + 64));
    let spec = WavSpec {
        channels: 1,
        sample_rate: TARGET_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    {
        let mut writer = WavWriter::new(&mut cursor, spec)?;
        for &s in samples {
            writer.write_sample((s.clamp(-1.0, 1.0) * 32767.0).round() as i16)?;
        }
        writer.finalize()?;
    }
    Ok(cursor.into_inner())
}

#[test]
fn api_transport_policy() {
    assert!(validate_api_url("http://127.0.0.1:8000/v1", false).unwrap());
    assert!(validate_api_url("http://[::1]:8000/v1", false).unwrap());
    assert!(!validate_api_url("https://example.org/v1", true).unwrap());
    assert!(validate_api_url("http://localhost.example.org", true).is_err());
    assert!(validate_api_url("https://example.org/localhost", false).is_err());
    assert!(validate_api_url("https://example.org/?key=test", true).is_err());
    assert!(validate_api_url("https://user@example.org", true).is_err());
}
