use crate::models::{models_dir, ModelSpec};
use anyhow::{anyhow, Context, Result};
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
        if target.exists() && target.metadata().map(|m| m.len() > 1024).unwrap_or(false) {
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

fn verify_sha256(path: &Path, expected_hex: &str) -> Result<()> {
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
