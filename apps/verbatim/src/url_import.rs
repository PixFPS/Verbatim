//! Import from URL: downloads media off the UI thread into a temp folder.

use crate::audio::media_check::{refuse_playlist, FFMPEG_INPUT_LIMITS};
use anyhow::{bail, Context, Result};
use reqwest::Url;
use speech_core::http::{self, Reply};
use std::fs::{self, File};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use speech_core::program::{self, Program};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::Duration;

pub type ImportResult = std::result::Result<Download, String>;

/// Left free on the disk, whatever a link sends.
const RESERVE: u64 = 1 << 30;

/// One import, shared with the interface.
#[derive(Default)]
pub struct Import {
    pub cancel: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
}

impl Import {
    /// `120 of 300 MB`, once something has arrived.
    pub fn progress(&self) -> Option<String> {
        let mb = |bytes: &AtomicU64| bytes.load(Ordering::Relaxed).div_ceil(1 << 20);
        match (mb(&self.done), mb(&self.total)) {
            (0, _) => None,
            (done, 0) => Some(format!("{done} MB")),
            (done, total) => Some(format!("{done} of {total} MB")),
        }
    }

    /// Part of the way there, for drawing.
    #[cfg(test)]
    pub fn example() -> Self {
        Self { done: AtomicU64::new(120 << 20), total: AtomicU64::new(300 << 20), ..Default::default() }
    }

    fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            bail!("The import was canceled");
        }
        Ok(())
    }
}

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

pub fn is_download(path: &Path) -> bool {
    path.starts_with(crate::spec::spec().url_import_dir())
}

/// Deletes what a crash or a canceled dialog left behind. `needed` are the files that jobs can
/// still be tried again with.
pub fn remove_leftovers(dir: &Path, needed: &[&Path]) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let folder = entry.path();
        // Only the folders `tempfile` made.
        let ours = entry.file_name().to_string_lossy().starts_with(".tmp") && entry.file_type().is_ok_and(|t| t.is_dir());
        if ours && !needed.iter().any(|file| file.starts_with(&folder)) {
            let _ = fs::remove_dir_all(folder);
        }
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
    let dest = crate::spec::spec().url_import_dir();
    fs::create_dir_all(&dest)?;
    let folder = tempfile::tempdir_in(dest)?;
    let path = folder.path().join("combined.mkv");
    let mut cmd = program::command(ffmpeg, program::FFMPEG_ADVICE)?;
    cmd.args(["-nostdin", "-v", "error", "-y"]);
    for file in files {
        refuse_playlist(file)?;
        cmd.args(FFMPEG_INPUT_LIMITS).arg("-i").arg(file);
    }
    for index in 0..files.len() {
        cmd.args(["-map", &format!("{index}:a:0")]);
    }
    let output = program::output(cmd.args(["-c:a", "copy"]).arg(&path))?;
    if !output.status.success() {
        let errors = String::from_utf8_lossy(&output.stderr);
        bail!("{}", errors.lines().last().unwrap_or("FFmpeg stopped unexpectedly."));
    }
    Ok(Download { path, folder })
}

pub fn spawn(url: String, ffmpeg_override: String, import: Arc<Import>, ctx: egui::Context) -> Receiver<ImportResult> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let dest = crate::spec::spec().url_import_dir();
        let room = free_space(&dest).saturating_sub(RESERVE);
        let result = fetch_with(&url, &dest, &ffmpeg_override, &import, room)
            .and_then(|download| refuse_playlist(&download.path).map(|()| download))
            .map_err(|e| speech_core::errors::explain(&e));
        let _ = tx.send(result);
        ctx.request_repaint();
    });
    rx
}

/// The space this user has left on the disk that holds `folder`.
fn free_space(folder: &Path) -> u64 {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let _ = fs::create_dir_all(folder);
        let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0;
        // Safety: `path` ends with a zero, and both outlive the call.
        let found = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
        };
        if found != 0 {
            return free;
        }
    }
    u64::MAX
}

fn is_video_site(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    ["youtube.com", "youtu.be", "twitch.tv"]
        .iter()
        .any(|site| host == *site || host.ends_with(&format!(".{site}")))
}

/// Each import gets its own folder, so the file can keep a readable name:
/// the new project's title comes from it. `room` is how many bytes it may take.
fn fetch_with(url: &str, dest: &Path, ffmpeg_override: &str, import: &Import, room: u64) -> Result<Download> {
    let parsed = Url::parse(url.trim()).context("Enter a valid http:// or https:// URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("Enter a valid http:// or https:// URL.");
    }
    fs::create_dir_all(dest)?;
    let folder = tempfile::tempdir_in(dest)?;
    let path = if parsed.host_str().is_some_and(is_video_site) {
        fetch_with_ytdlp(parsed.as_str(), folder.path(), ffmpeg_override, import)?
    } else {
        fetch_http(&parsed, folder.path(), import, room)?
    };
    Ok(Download { path, folder })
}

/// Tests use a disk with 64 MB left.
#[cfg(test)]
pub(crate) fn fetch(url: &str, dest: &Path, ffmpeg_override: &str) -> Result<Download> {
    fetch_with(url, dest, ffmpeg_override, &Import::default(), 64 << 20)
}

fn fetch_http(link: &Url, folder: &Path, import: &Import, room: u64) -> Result<PathBuf> {
    let too_big = || {
        anyhow::anyhow!("The download needs more space than the disk has left. {:.1} GB are free for it", room as f64 / (1u64 << 30) as f64)
    };
    let (mut reply, url) = open_link(link, import)?;
    let content_type = reply
        .headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.starts_with("text/") || content_type.contains("json") || content_type.contains("xml") {
        bail!("That link opens a web page, not an audio or video file. Use a direct file link.");
    }
    if reply.length.is_some_and(|len| len > room) {
        return Err(too_big());
    }
    import.total.store(reply.length.unwrap_or(0), Ordering::Relaxed);
    // The typed link says more than the storage address it may lead to.
    let ext = path_extension(link).unwrap_or_else(|| extension_for(&url, &content_type));
    let target = folder.join(format!("{}.{ext}", title_from_url(link)));
    let part = folder.join("download.part");
    let mut out = File::create(&part).context("Could not save the download")?;
    let mut done = 0;
    while let Some(data) = reply.next(&import.cancel)? {
        done += data.len() as u64;
        if done > room {
            return Err(too_big());
        }
        out.write_all(&data).context("Could not save the download")?;
        import.done.store(done, Ordering::Relaxed);
    }
    out.sync_all().context("Could not save the download")?;
    drop(out);
    if done == 0 || reply.length.is_some_and(|len| len != done) {
        bail!("Could not save the download: the download was incomplete");
    }
    fs::rename(&part, &target).context("Could not save the download")?;
    Ok(target)
}

/// Follows the link to its file. Only the address someone typed may lie on this PC or in the
/// local network. A redirect to one could make this app use a service there.
fn open_link(link: &Url, import: &Import) -> Result<(Reply, Url)> {
    let mut url = link.clone();
    // A typed private address may also send on within the same server.
    let typed_private = addresses(link).is_some_and(|found| !found.iter().all(|a| is_public(a.ip())));
    for _ in 0..=10 {
        import.check()?;
        let mut client = http::client_builder()
            .user_agent(crate::spec::spec().user_agent())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            // Limits each read, not the whole download: only a stall ends it.
            .timeout(Duration::from_secs(60));
        if !(typed_private && same_server(link, &url)) {
            let found = addresses(&url).unwrap_or_default();
            // Behind a proxy, which looks names up itself, there may be none. Then only the site
            // someone typed is opened: another name could belong to the local network.
            if found.is_empty() && !same_server(link, &url) && !same_but_www(link, &url) {
                bail!("The link leads to {}, which this PC can't look up, so it was not opened. Open the link in a browser and paste the final address.", url.host_str().unwrap_or_default());
            }
            if !found.iter().all(|a| is_public(a.ip())) {
                bail!("The link leads to an address on this PC or in the local network, so it was not opened.");
            }
            // Connects to the addresses just checked, whatever the name says a moment later.
            if let Some(url::Host::Domain(name)) = url.host() {
                client = client.resolve_to_addrs(name, &found);
            }
        }
        let reply = http::send(client.build()?.get(url.clone()), &import.cancel)?;
        let next = reply.headers.get(reqwest::header::LOCATION).filter(|_| matches!(reply.status.as_u16(), 301 | 302 | 303 | 307 | 308));
        let Some(next) = next else { return Ok((reply.ok()?, url)) };
        url = next.to_str().ok().and_then(|next| url.join(next).ok()).context("The link leads to an address that can't be read")?;
        if !matches!(url.scheme(), "http" | "https") {
            bail!("The link leads to something other than a web address.");
        }
    }
    bail!("The link was forwarded too many times.")
}

/// The same host and port, or its move from http to https.
fn same_server(a: &Url, b: &Url) -> bool {
    let ports = (a.port_or_known_default(), b.port_or_known_default());
    a.host() == b.host() && (ports.0 == ports.1 || ports == (Some(80), Some(443)))
}

/// The same name with or without "www." in front, on the usual port or the typed one, and not
/// from https back to http.
fn same_but_www(typed: &Url, next: &Url) -> bool {
    let (Some(a), Some(b)) = (typed.domain(), next.domain()) else { return false };
    let secure = typed.scheme() == next.scheme() || next.scheme() == "https";
    let port = next.port().is_none() || next.port_or_known_default() == typed.port_or_known_default();
    secure && port && (a.strip_prefix("www.") == Some(b) || b.strip_prefix("www.") == Some(a))
}

/// Every address the URL's host stands for. `None` when it can't be looked up.
fn addresses(url: &Url) -> Option<Vec<SocketAddr>> {
    let port = url.port_or_known_default()?;
    match url.host()? {
        url::Host::Ipv4(ip) => Some(vec![(ip, port).into()]),
        url::Host::Ipv6(ip) => Some(vec![(ip, port).into()]),
        url::Host::Domain(name) => Some((name, port).to_socket_addrs().ok()?.collect()),
    }
}

/// Whether an address belongs to the internet, not to this PC, a home or company network, or
/// a range with a special use.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || a == 0
        || a >= 224 // Multicast, reserved and broadcast
        || (a, b) == (100, 64 | (b & 63)) // Shared by a provider's customers, also used by VPNs
        || (a, b, c) == (192, 0, 0)
        || (a, b & 254) == (198, 18))
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let v4 = |high: u16, low: u16| is_public_v4(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low)));
    match s {
        // An IPv4 address written as IPv6: mapped, compatible, translated and 6to4.
        [0, 0, 0, 0, 0, 0xFFFF | 0, high, low] | [0, 0, 0, 0, 0xFFFF, 0, high, low] | [0x64, 0xFF9B, 0, 0, 0, 0, high, low] => v4(high, low),
        [0x2002, high, low, ..] => v4(high, low),
        // Teredo and other special ranges, and documentation.
        [0x2001, second, ..] if second < 0x200 || second == 0xDB8 => false,
        // Everything handed out to the internet so far starts with 2 or 3.
        [first, ..] => first & 0xE000 == 0x2000,
    }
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

/// What else holds audio or video, besides the types people pick in the app.
pub(crate) const MORE_MEDIA: &[&str] = &[
    "m4v", "m4b", "mka", "mpg", "mpeg", "ts", "m2ts", "mts", "flv", "3gp", "3g2", "oga", "ogv", "ac3", "eac3", "dts", "aif", "aiff",
    "caf", "amr", "au", "ape", "wv", "tta", "vob", "mxf",
];

/// The extension in the URL, when it names a media type.
fn path_extension(url: &Url) -> Option<String> {
    let name = url.path_segments()?.next_back()?;
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    crate::worker::MEDIA_EXTENSIONS.iter().chain(MORE_MEDIA).any(|known| ext == *known).then_some(ext)
}

/// The extension in the URL, then the content type, else `mp3`.
fn extension_for(url: &Url, content_type: &str) -> String {
    let from_type = || match content_type.split(';').next().unwrap_or("").trim() {
        "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => "wav",
        "audio/mp4" | "audio/x-m4a" | "audio/m4a" => "m4a",
        "video/mp4" | "video/x-m4v" => "mp4",
        "audio/ogg" | "application/ogg" | "video/ogg" => "ogg",
        "audio/opus" => "opus",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/webm" | "video/webm" => "webm",
        "video/x-matroska" | "audio/x-matroska" | "video/matroska" | "audio/matroska" => "mkv",
        "audio/aac" | "audio/aacp" => "aac",
        "video/quicktime" => "mov",
        "video/x-msvideo" | "video/avi" => "avi",
        "video/x-ms-wmv" => "wmv",
        "audio/x-ms-wma" => "wma",
        "video/mp2t" => "ts",
        "video/mpeg" => "mpg",
        "video/x-flv" => "flv",
        "video/3gpp" | "audio/3gpp" => "3gp",
        "audio/aiff" | "audio/x-aiff" => "aiff",
        _ => "mp3",
    };
    path_extension(url).unwrap_or_else(|| from_type().to_string())
}

fn fetch_with_ytdlp(url: &str, folder: &Path, ffmpeg_override: &str, import: &Import) -> Result<PathBuf> {
    let Some(ytdlp) = crate::audio::find_on_path("yt-dlp.exe") else {
        bail!("YouTube and Twitch links need yt-dlp. Install it and make sure it's on PATH, or paste a direct file link.");
    };
    let mut cmd = program::command(&ytdlp, "Install yt-dlp again.")?;
    cmd.args(["--no-playlist", "--no-progress", "--windows-filenames", "--socket-timeout", "60", "-x", "--audio-format", "wav", "-o"])
        .arg(folder.join("%(title).80s.%(ext)s"));
    if let Some(ffmpeg) = crate::audio::find_ffmpeg(ffmpeg_override) {
        // yt-dlp starts both.
        program::check(&ffmpeg, program::FFMPEG_ADVICE)?;
        let ffprobe = ffmpeg.with_file_name("ffprobe.exe");
        if ffprobe.is_file() {
            program::check(&ffprobe, program::FFMPEG_ADVICE)?;
        }
        cmd.arg("--ffmpeg-location").arg(ffmpeg);
    }
    // It waits up to a minute for a server, and then a little longer each time it tries again.
    cmd.arg("--").arg(url).current_dir(folder).may_rest(Duration::from_secs(180));
    let (done, stderr) = run_until_canceled(cmd, import, || free_space(folder) < RESERVE).context("Could not run yt-dlp")?;
    let wav = fs::read_dir(folder)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")));
    if let (true, Some(wav)) = (done, wav) {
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
    let reason = stderr
        .lines()
        .rev()
        .find(|l| l.contains("ERROR"))
        .unwrap_or("yt-dlp could not download this link")
        .trim();
    bail!("{reason}")
}

/// Runs a program that saves a download, and stops it with everything it started on Cancel or
/// when the disk is nearly full. Returns whether it succeeded, and its error output.
fn run_until_canceled(mut cmd: Program, import: &Import, full: impl Fn() -> bool) -> Result<(bool, String)> {
    let output = program::output_while(&mut cmd, || {
        import.check()?;
        anyhow::ensure!(!full(), "The disk is almost full, so the download was stopped");
        Ok(())
    })?;
    Ok((output.status.success(), String::from_utf8_lossy(&output.stderr).into_owned()))
}

#[cfg(test)]
#[path = "url_import_tests.rs"]
pub(crate) mod url_import_tests;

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
