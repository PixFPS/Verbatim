//! Import from URL: downloads media off the UI thread into a temp folder.

use anyhow::{anyhow, bail, Context, Result};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

pub type ImportResult = std::result::Result<PathBuf, String>;

pub fn spawn(url: String, ffmpeg_override: String, ctx: egui::Context) -> Receiver<ImportResult> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let dest = std::env::temp_dir().join("verbatim_url_imports");
        let result = fetch(&url, &dest, &ffmpeg_override).map_err(|e| format!("{e:#}"));
        let _ = tx.send(result);
        ctx.request_repaint();
    });
    rx
}

fn is_video_site(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    ["youtube.com", "youtu.be", "twitch.tv"]
        .iter()
        .any(|site| host == *site || host.ends_with(&format!(".{site}")))
}

fn fetch(url: &str, dest: &Path, ffmpeg_override: &str) -> Result<PathBuf> {
    let parsed = reqwest::Url::parse(url.trim()).context("Enter a valid http:// or https:// URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("Enter a valid http:// or https:// URL.");
    }
    fs::create_dir_all(dest)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    if parsed.host_str().is_some_and(is_video_site) {
        return fetch_with_ytdlp(parsed.as_str(), dest, &id, ffmpeg_override);
    }

    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("Verbatim/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(30))
        // Limits each read, not the whole download: only a stall ends it.
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    let mut resp = client.get(parsed.clone()).send().context("The download failed")?;
    if !resp.status().is_success() {
        bail!("The link returned HTTP {}", resp.status());
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.starts_with("text/") || content_type.contains("json") || content_type.contains("xml") {
        bail!("That link opens a web page, not an audio or video file. Use a direct file link.");
    }
    let ext = extension_for(&parsed, &content_type);
    let target = dest.join(format!("download_{id}.{ext}"));
    let part = target.with_extension("part");
    // Read before the body: afterwards reqwest reports what's left, which is 0.
    let expected_len = resp.content_length();
    let written = File::create(&part)
        .and_then(|mut out| {
            let n = std::io::copy(&mut resp, &mut out)?;
            out.sync_all()?;
            Ok(n)
        })
        .map_err(anyhow::Error::from)
        .and_then(|n| {
            if n == 0 || expected_len.is_some_and(|len| len != n) {
                Err(anyhow!("The download was incomplete"))
            } else {
                fs::rename(&part, &target).map_err(Into::into)
            }
        });
    if let Err(e) = written {
        let _ = fs::remove_file(&part);
        return Err(e.context("Could not save the download"));
    }
    Ok(target)
}

/// A safe extension from the URL path, then the content type, else `mp3`.
fn extension_for(url: &reqwest::Url, content_type: &str) -> String {
    let from_path = url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .and_then(|name| name.rsplit_once('.'))
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .filter(|ext| (1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()));
    from_path
        .or_else(|| {
            let mime = content_type.split(';').next().unwrap_or("").trim();
            Some(match mime {
                "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
                "audio/mp4" | "audio/x-m4a" => "m4a",
                "video/mp4" => "mp4",
                "audio/ogg" | "application/ogg" => "ogg",
                "audio/opus" => "opus",
                "audio/flac" | "audio/x-flac" => "flac",
                "audio/webm" | "video/webm" => "webm",
                "video/x-matroska" => "mkv",
                "audio/aac" => "aac",
                _ => return None,
            }.to_string())
        })
        .unwrap_or_else(|| "mp3".to_string())
}

fn fetch_with_ytdlp(url: &str, dest: &Path, id: &str, ffmpeg_override: &str) -> Result<PathBuf> {
    let mut cmd = Command::new("yt-dlp");
    cmd.args(["--no-playlist", "--no-progress", "-x", "--audio-format", "wav", "-o"])
        .arg(dest.join(format!("{id}.%(ext)s")));
    if let Some(ffmpeg) = crate::audio::find_ffmpeg(ffmpeg_override) {
        cmd.arg("--ffmpeg-location").arg(ffmpeg);
    }
    cmd.arg("--").arg(url);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let out = match cmd.output() {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!(
            "YouTube and Twitch links need yt-dlp. Install it and make sure it's on PATH, or paste a direct file link."
        ),
        Err(e) => return Err(e).context("Could not run yt-dlp"),
    };
    let wav = dest.join(format!("{id}.wav"));
    if out.status.success() && wav.is_file() {
        return Ok(wav);
    }
    // Leave nothing half-converted behind.
    if let Ok(entries) = fs::read_dir(dest) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(id) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let reason = stderr
        .lines()
        .rev()
        .find(|l| l.contains("ERROR"))
        .unwrap_or("yt-dlp could not download this link")
        .trim();
    bail!("{reason}")
}

#[test]
fn video_sites_and_extensions_are_recognized_safely() {
    assert!(is_video_site("www.youtube.com") && is_video_site("youtu.be") && is_video_site("m.twitch.tv"));
    assert!(!is_video_site("notyoutube.com") && !is_video_site("example.com"));
    let url = |s: &str| reqwest::Url::parse(s).unwrap();
    assert_eq!(extension_for(&url("https://a.test/talk.WAV?x=1"), ""), "wav");
    assert_eq!(extension_for(&url("https://a.test/dir.v2/stream"), "audio/ogg; codecs=opus"), "ogg");
    assert_eq!(extension_for(&url("https://a.test/x.y%2F..%5Cz"), ""), "mp3");
    assert_eq!(extension_for(&url("https://a.test/a.b/..%5C..%5Cevil"), "video/mp4"), "mp4");
    assert_eq!(extension_for(&url("https://a.test/"), ""), "mp3");
}

/// Serves a few responses on localhost to check the HTTP path end to end.
#[test]
fn http_import_saves_media_and_rejects_web_pages() {
    use std::io::{Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in server.incoming().take(3).flatten() {
            let mut stream = stream;
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let (ctype, body, claimed): (&str, &[u8], usize) = if req.starts_with("GET /clip.wav") {
                ("audio/wav", b"RIFF-not-really-audio", 21)
            } else if req.starts_with("GET /short") {
                ("audio/mpeg", b"abc", 10)
            } else {
                ("text/html", b"<html></html>", 13)
            };
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {claimed}\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(body);
        }
    });
    let dest = std::env::temp_dir().join(format!("verbatim-url-test-{}", std::process::id()));
    let saved = fetch(&format!("http://127.0.0.1:{port}/clip.wav"), &dest, "").unwrap();
    assert_eq!(saved.extension().unwrap(), "wav");
    assert_eq!(fs::read(&saved).unwrap(), b"RIFF-not-really-audio");
    assert!(fetch(&format!("http://127.0.0.1:{port}/short"), &dest, "").is_err());
    let err = fetch(&format!("http://127.0.0.1:{port}/watch"), &dest, "").unwrap_err();
    assert!(err.to_string().contains("web page"));
    let leftovers: Vec<_> = fs::read_dir(&dest).unwrap().flatten()
        .filter(|e| e.path() != saved).collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    assert!(fetch("ftp://example.test/a.mp3", &dest, "").is_err());
    let _ = fs::remove_dir_all(&dest);
}
