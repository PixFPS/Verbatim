use crate::models::{find_spec, model_file_present, models_dir, ModelSpec, FFMPEG_ID, REQUIRED_MODEL_IDS};
use anyhow::{anyhow, Context, Result};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct DownloadProgress {
    pub model_id: String,
    pub file_index: usize,
    pub file_count: usize,
    pub bytes_done: u64,
    pub bytes_total: Option<u64>,
    pub speed_mb_s: f64,
}

// The transcription model marks setup as complete, so install it last.
pub fn setup_downloads(
    asr_id: &str,
    include_ffmpeg: bool,
    installed: impl Fn(&ModelSpec) -> bool,
) -> VecDeque<ModelSpec> {
    REQUIRED_MODEL_IDS
        .into_iter()
        .chain(include_ffmpeg.then_some(FFMPEG_ID))
        .chain([asr_id])
        .map(|id| find_spec(id).expect("setup model must be in the catalog"))
        .filter(|model| !installed(model))
        .collect()
}

#[test]
fn first_setup_installs_both_packs_before_whisper() {
    use crate::models::{DIARIZATION_ID, RECOMMENDED_ASR_ID, SILERO_ID};
    let queue = setup_downloads(RECOMMENDED_ASR_ID, false, |_| false);
    assert_eq!(
        queue.iter().map(|m| m.id).collect::<Vec<_>>(),
        [DIARIZATION_ID, SILERO_ID, RECOMMENDED_ASR_ID]
    );
    assert_eq!(queue.iter().map(|m| m.size_mb).sum::<u64>(), 608);
    assert_eq!(queue[0].files.len(), 2);
}

#[test]
fn ffmpeg_is_optional_and_never_downloaded_twice() {
    use crate::models::RECOMMENDED_ASR_ID;
    let queue = setup_downloads(RECOMMENDED_ASR_ID, true, |_| false);
    assert_eq!(queue.len(), 4);
    assert_eq!(queue[2].id, FFMPEG_ID);
    assert_eq!(queue[3].id, RECOMMENDED_ASR_ID);
    assert_eq!(queue.iter().map(|m| m.size_mb).sum::<u64>(), 722);
    let queue = setup_downloads(RECOMMENDED_ASR_ID, true, |m| m.id == FFMPEG_ID);
    assert!(!queue.iter().any(|m| m.id == FFMPEG_ID));
}

#[test]
fn setup_skips_installed_packs_and_keeps_the_chosen_model() {
    use crate::models::{DIARIZATION_ID, SILERO_ID};
    for (installed, remaining) in [(DIARIZATION_ID, SILERO_ID), (SILERO_ID, DIARIZATION_ID)] {
        let queue = setup_downloads("whisper-base", false, |m| m.id == installed);
        assert_eq!(
            queue.iter().map(|m| m.id).collect::<Vec<_>>(),
            [remaining, "whisper-base"]
        );
    }
    let queue = setup_downloads("whisper-base", false, |m| m.backend.is_none());
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].id, "whisper-base");
    assert!(setup_downloads("whisper-base", false, |_| true).is_empty());
}

pub fn download_model<F>(
    spec: &ModelSpec,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<()>
where
    F: FnMut(DownloadProgress),
{
    let client = reqwest::blocking::Client::builder()
        .user_agent("Verbatim/0.1")
        .https_only(true)
        .connect_timeout(std::time::Duration::from_secs(30))
        .timeout(std::time::Duration::from_secs(7200))
        .build()?;

    let root = models_dir();
    let total_files = spec.files.len();

    for (idx, file_spec) in spec.files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(anyhow!("Download canceled"));
        }

        let target = root.join(file_spec.relative_path);
        if model_file_present(&target) {
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }

        let tmp = target.with_extension("part");
        let mut resp = client
            .get(file_spec.url)
            .send()
            .with_context(|| format!("Failed to request {}", file_spec.url))?;

        if !resp.status().is_success() {
            return Err(anyhow!(
                "Server returned HTTP {} for {}",
                resp.status(),
                file_spec.url
            ));
        }

        let total_bytes = resp.content_length();
        let mut out = File::create(&tmp)?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut downloaded: u64 = 0;
        let started = Instant::now();
        let mut last_emit = Instant::now();

        loop {
            if cancel.load(Ordering::Relaxed) {
                drop(out);
                let _ = fs::remove_file(&tmp);
                return Err(anyhow!("Download canceled"));
            }
            let n = resp.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            downloaded += n as u64;

            if last_emit.elapsed().as_millis() >= 120 {
                let elapsed = started.elapsed().as_secs_f64().max(0.001);
                let speed = (downloaded as f64 / (1024.0 * 1024.0)) / elapsed;
                on_progress(DownloadProgress {
                    model_id: spec.id.to_string(),
                    file_index: idx + 1,
                    file_count: total_files,
                    bytes_done: downloaded,
                    bytes_total: total_bytes,
                    speed_mb_s: speed,
                });
                last_emit = Instant::now();
            }
        }
        out.flush()?;
        drop(out);
        if downloaded <= 1024 || total_bytes.is_some_and(|len| len != downloaded) {
            let _ = fs::remove_file(&tmp);
            return Err(anyhow!("Incomplete model download"));
        }
        if spec.id == super::SEPARATION_ID {
            if let Err(e) = verify_sha256(&tmp, "759a0326c99b6fc695bebb7ac9c8037c3d15d44ecf277c07d8d6edfb44db0084") {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
        }
        fs::rename(&tmp, &target)?;

        let elapsed = started.elapsed().as_secs_f64().max(0.001);
        on_progress(DownloadProgress {
            model_id: spec.id.to_string(),
            file_index: idx + 1,
            file_count: total_files,
            bytes_done: downloaded,
            bytes_total: Some(downloaded),
            speed_mb_s: (downloaded as f64 / (1024.0 * 1024.0)) / elapsed,
        });
    }

    if let Some(dir) = spec.archive_extract_dir {
        for file_spec in spec.files {
            let archive = root.join(file_spec.relative_path);
            if let Some(expected) = spec.archive_sha256 {
                if let Err(e) = verify_sha256(&archive, expected) {
                    let _ = fs::remove_file(&archive);
                    return Err(e);
                }
            }
            extract_named_files(&archive, &root.join(dir), spec.archive_files)?;
            let _ = fs::remove_file(&archive);
        }
    }

    Ok(())
}

pub(crate) fn verify_sha256(path: &Path, expected_hex: &str) -> Result<()> {
    let mut file = File::open(path)?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    let actual: String = ctx
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if !actual.eq_ignore_ascii_case(expected_hex) {
        return Err(anyhow!("Downloaded file failed its SHA-256 check and was deleted"));
    }
    Ok(())
}

/// Unpacks only entries whose file name is in `keep`, flattened into `dest`.
/// Using the bare file name means archive paths can never escape `dest`.
fn extract_named_files(archive: &Path, dest: &Path, keep: &[&str]) -> Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(archive)?)
        .with_context(|| format!("Could not open {}", archive.display()))?;
    fs::create_dir_all(dest)?;
    let mut found = 0;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let Some(name) = entry.name()?.rsplit('/').next().map(str::to_string) else {
            continue;
        };
        if !keep.contains(&name.as_str()) {
            continue;
        }
        let target = dest.join(&name);
        let tmp = target.with_extension("part");
        let mut out = File::create(&tmp)?;
        std::io::copy(&mut entry, &mut out)?;
        out.flush()?;
        drop(out);
        fs::rename(&tmp, &target)?;
        found += 1;
    }
    if found != keep.len() {
        return Err(anyhow!("The downloaded archive is missing expected files"));
    }
    Ok(())
}
