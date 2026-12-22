//! Import from URL: downloads media off the UI thread into a temp folder.

use anyhow::{bail, Context, Result};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

pub type ImportResult = std::result::Result<Download, String>;

#[derive(Debug)]
pub struct Download {
    pub path: PathBuf,
    folder: tempfile::TempDir,
}

impl Download {
    // Once queued, an interrupted or failed job needs its source for Retry.
    pub fn submit(self) -> PathBuf {
        let _ = self.folder.keep();
        self.path
    }
}

pub fn finish_download(path: &Path) {
    // Only the file we downloaded belongs to us. Leave any other files alone.
    if fs::remove_file(path).is_ok() {
        if let Some(folder) = path.parent() {
            let _ = fs::remove_dir(folder);
        }
    }
}

/// Joins the first audio track of each file into one multi-track file, without re-encoding.
pub fn combine_files(ffmpeg: &Path, files: &[PathBuf]) -> Result<Download> {
    let dest = std::env::temp_dir().join("verbatim_url_imports");
    fs::create_dir_all(&dest)?;
    let folder = tempfile::tempdir_in(dest)?;
    let path = folder.path().join("combined.mkv");
    let mut cmd = Command::new(ffmpeg);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x08000000);
    }
    cmd.args(["-nostdin", "-v", "error", "-y"]);
    for file in files {
        cmd.arg("-i").arg(file);
    }
    for index in 0..files.len() {
        cmd.args(["-map", &format!("{index}:a:0")]);
    }
    let output = cmd.args(["-c:a", "copy"]).arg(&path).output().context("FFmpeg could not start")?;
    if !output.status.success() {
        let errors = String::from_utf8_lossy(&output.stderr);
        bail!("{}", errors.lines().last().unwrap_or("FFmpeg stopped unexpectedly."));
    }
    Ok(Download { path, folder })
}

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

/// Each import gets its own folder, so the file can keep a readable name:
/// the new project's title comes from it.
fn fetch(url: &str, dest: &Path, ffmpeg_override: &str) -> Result<Download> {
    let parsed = reqwest::Url::parse(url.trim()).context("Enter a valid http:// or https:// URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("Enter a valid http:// or https:// URL.");
    }
    fs::create_dir_all(dest)?;
    let folder = tempfile::tempdir_in(dest)?;
    let path = if parsed.host_str().is_some_and(is_video_site) {
        fetch_with_ytdlp(parsed.as_str(), folder.path(), ffmpeg_override)?
    } else {
        fetch_http(&parsed, folder.path())?
    };
    Ok(Download { path, folder })
}

fn fetch_http(parsed: &reqwest::Url, folder: &Path) -> Result<PathBuf> {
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
    let ext = extension_for(parsed, &content_type);
    let target = folder.join(format!("{}.{ext}", title_from_url(parsed)));
    let part = folder.join("download.part");
    // Read before the body: afterwards reqwest reports what's left, which is 0.
    let expected_len = resp.content_length();
    let n = File::create(&part)
        .and_then(|mut out| {
            let n = std::io::copy(&mut resp, &mut out)?;
            out.sync_all()?;
            Ok(n)
        })
        .context("Could not save the download")?;
    if n == 0 || expected_len.is_some_and(|len| len != n) {
        bail!("Could not save the download: the download was incomplete");
    }
    fs::rename(&part, &target).context("Could not save the download")?;
    Ok(target)
}

/// The link's file name without its extension, made safe for Windows, else "Download".
fn title_from_url(url: &reqwest::Url) -> String {
    let segment = url.path_segments().and_then(|mut s| s.next_back()).unwrap_or("");
    let decoded = percent_decode(segment);
    let stem = match decoded.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && (1..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) => stem,
        _ => &decoded,
    };
    safe_file_title(stem).unwrap_or_else(|| "Download".into())
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        // A '+' in a path is a plus sign; only query strings use it for spaces.
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Keeps letters, digits, spaces and ordinary punctuation; drops path separators,
/// characters Windows forbids and device names. None when nothing usable is left.
fn safe_file_title(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { ' ' } else { c })
        .collect();
    let mut title = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((cut, _)) = title.char_indices().nth(80) {
        title.truncate(cut);
    }
    let title = title.trim_matches(|c: char| c == '.' || c == ' ').to_string();
    if title.is_empty() || title.chars().all(|c| c == '.') {
        return None;
    }
    let upper = title.to_ascii_uppercase();
    // Windows checks the part before the first dot, ignoring trailing spaces.
    let base = upper.split('.').next().unwrap_or("").trim_end();
    let reserved = matches!(base, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ((base.starts_with("COM") || base.starts_with("LPT")) && {
            // Windows 10 and Server 2022 also reserve the superscript digits ¹ ² ³.
            let mut rest = base[3..].chars();
            matches!((rest.next(), rest.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
        });
    // The suffix must go on the device part: "LPT1.final_" is still a device.
    Some(if reserved { format!("{}_{}", &title[..base.len()], &title[base.len()..]) } else { title })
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

fn fetch_with_ytdlp(url: &str, folder: &Path, ffmpeg_override: &str) -> Result<PathBuf> {
    let mut cmd = Command::new("yt-dlp");
    cmd.args(["--no-playlist", "--no-progress", "--windows-filenames", "-x", "--audio-format", "wav", "-o"])
        .arg(folder.join("%(title).80s.%(ext)s"));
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
    let wav = fs::read_dir(folder)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")));
    if let (true, Some(wav)) = (out.status.success(), wav) {
        // yt-dlp's title can still be a device name or end in a dot; rename if needed.
        let stem = wav.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let safe = safe_file_title(stem).unwrap_or_else(|| "Download".into());
        if safe != stem {
            let renamed = folder.join(format!("{safe}.wav"));
            fs::rename(&wav, &renamed)?;
            return Ok(renamed);
        }
        return Ok(wav);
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

#[test]
fn imported_files_get_readable_safe_titles() {
    let url = |s: &str| title_from_url(&reqwest::Url::parse(s).unwrap());
    assert_eq!(url("https://a.test/pod/Episode%2012%20-%20Caf%C3%A9.mp3?dl=1"), "Episode 12 - Café");
    assert_eq!(url("https://a.test/x.y%2F..%5Cz"), "x.y .. z");
    assert_eq!(url("https://a.test/a+b.mp3"), "a+b");
    assert_eq!(url("https://a.test/..%5C..%5Cevil.wav"), "evil");
    assert_eq!(url("https://a.test/"), "Download");
    assert_eq!(url("https://a.test/con.wav"), "con_");
    assert_eq!(url("https://a.test/%25zz%2"), "%zz%2");
    assert_eq!(url("https://a.test/a%3Ab%2Ac%0A.mp3"), "a b c");
    assert_eq!(safe_file_title("Talk: part 1/2?"), Some("Talk part 1 2".into()));
    assert_eq!(safe_file_title(" ..."), None);
    assert_eq!(safe_file_title("lpt1.final"), Some("lpt1_.final".into()));
    assert_eq!(safe_file_title("Con .x"), Some("Con_ .x".into()));
    assert_eq!(safe_file_title("Console"), Some("Console".into()));
    assert_eq!(safe_file_title(&"é".repeat(100)).unwrap().chars().count(), 80);
}

/// Serves a few responses on localhost to check the HTTP path end to end.
#[test]
fn http_import_saves_media_and_rejects_web_pages() {
    use std::io::{Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in server.incoming().take(4).flatten() {
            let mut stream = stream;
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let (ctype, body, claimed): (&str, &[u8], usize) = if req.starts_with("GET /Team%20Call.wav") {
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
    let url = format!("http://127.0.0.1:{port}/Team%20Call.wav");
    let saved = fetch(&url, &dest, "").unwrap();
    assert_eq!(saved.path.file_name().unwrap(), "Team Call.wav");
    assert_eq!(fs::read(&saved.path).unwrap(), b"RIFF-not-really-audio");
    // The same link twice must not overwrite the first download.
    let again = fetch(&url, &dest, "").unwrap();
    assert_ne!(again.path, saved.path);
    assert!(saved.path.is_file() && again.path.is_file());
    assert!(fetch(&format!("http://127.0.0.1:{port}/short"), &dest, "").is_err());
    let err = fetch(&format!("http://127.0.0.1:{port}/watch"), &dest, "").unwrap_err();
    assert!(err.to_string().contains("web page"));
    let folders = fs::read_dir(&dest).unwrap().flatten().count();
    assert_eq!(folders, 2, "failed imports must remove their folders");
    assert!(fetch("ftp://example.test/a.mp3", &dest, "").is_err());
    let canceled = again.path.clone();
    drop(again);
    assert!(!canceled.exists());
    let submitted = saved.submit();
    assert!(submitted.is_file());
    finish_download(&submitted);
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
    fs::remove_dir(&dest).unwrap();
}

/// Seeded property test: Windows itself must accept every cleaned title as a
/// plain file name and list it back unchanged.
#[cfg(windows)]
#[test]
fn cleaned_titles_are_real_windows_file_names() {
    // Reserved on older Windows even where this machine accepts them.
    for name in ["lpt³", "COM¹", "com² .x", "LPT1", "CONIN$", "conout$.wav"] {
        let title = safe_file_title(name).unwrap();
        assert!(title.to_ascii_uppercase().split('.').next().unwrap().trim_end().ends_with('_'), "{name:?} -> {title:?}");
    }
    let dir = tempfile::tempdir().unwrap();
    let mut seed: u64 = 0xD1B5_4A32_D192_ED03;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let pieces = ["con", "COM", "lpt", "1", "¹", "²", "³", "0", "$", "IN", "OUT", "nul", "aux", ".", " ", "..", "/", "\\",
        ":", "*", "?", "\"", "<", ">", "|", "\t", "\u{7}", "é", "東", "👍🏽", "\u{200B}", "\u{FEFF}", "a", "Song", "-", "_",
        "\u{A0}", "\u{3000}", "%", "~", "#"];
    for case in 0..4000 {
        let raw: String = (0..1 + next() % 8).map(|_| pieces[(next() % pieces.len() as u64) as usize]).collect();
        let Some(title) = safe_file_title(&raw) else { continue };
        let name = format!("{title}.wav");
        let path = dir.path().join(&name);
        std::fs::write(&path, b"x").unwrap_or_else(|e| panic!("case {case}: {raw:?} -> {name:?}: {e}"));
        let listed: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(listed, vec![std::ffi::OsString::from(&name)], "case {case}: {raw:?} -> {name:?}");
        std::fs::remove_file(&path).unwrap();
    }
}
