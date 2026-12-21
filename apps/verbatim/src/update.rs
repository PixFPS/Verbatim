//! Startup check for a newer Verbatim release on GitHub, and the in-app update.
//!
//! Requests carry only a generic `Verbatim/<version>` User-Agent. Nothing downloads
//! until the user clicks Update Now. The installer then comes from that release,
//! must match the release's SHA256SUMS, and runs as a silent per-user reinstall.

use anyhow::{anyhow, Result};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

const LATEST_RELEASE_API: &str = "https://api.github.com/repos/PixFPS/Verbatim/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/PixFPS/Verbatim/releases/tag/v";
const RELEASE_DOWNLOAD: &str = "https://github.com/PixFPS/Verbatim/releases/download/v";
const MAX_INSTALLER_BYTES: u64 = 200 * 1024 * 1024;

pub enum InstallProgress {
    /// Fraction downloaded, when the size is known.
    Downloading(Option<f32>),
    /// Verified installer, ready to run.
    Ready(PathBuf),
    Failed(String),
}

/// Only copies installed by the Verbatim installer can update themselves.
pub fn can_self_update() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("unins000.exe").is_file()))
        .unwrap_or(false)
}

/// Downloads and verifies the installer for `version` (already parsed by `newer_release`).
pub fn spawn_download(version: String, ctx: egui::Context) -> Receiver<InstallProgress> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("update-download".into())
        .spawn(move || {
            let progress_tx = tx.clone();
            let progress_ctx = ctx.clone();
            let result = download_installer(&version, move |f| {
                let _ = progress_tx.send(InstallProgress::Downloading(f));
                progress_ctx.request_repaint();
            });
            let _ = tx.send(match result {
                Ok(path) => InstallProgress::Ready(path),
                Err(e) => InstallProgress::Failed(e.to_string()),
            });
            ctx.request_repaint();
        });
    rx
}

/// Starts the verified installer. It shows a progress window, asks nothing, keeps
/// the install folder and options, and reopens Verbatim when it finishes.
pub fn run_installer(path: &std::path::Path) -> Result<()> {
    std::process::Command::new(path)
        .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS", "/relaunch=1"])
        .spawn()?;
    Ok(())
}

/// Finds the hash for `name` in a `sha256sum`-style manifest.
fn expected_hash<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.trim().split_once(char::is_whitespace)?;
        let file = file.trim_start().trim_start_matches('*');
        (file == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then_some(hash)
    })
}

fn download_installer(version: &str, on_progress: impl Fn(Option<f32>)) -> Result<PathBuf> {
    // Download only from URLs built from the parsed version number.
    if parse_version(version).is_none() {
        return Err(anyhow!("Unexpected version {version}"));
    }
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("Verbatim/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .build()?;
    let name = format!("Verbatim-Setup-{version}-x64.exe");
    let sums = client
        .get(format!("{RELEASE_DOWNLOAD}{version}/SHA256SUMS"))
        .timeout(Duration::from_secs(30))
        .send()?
        .error_for_status()?
        .text()?;
    let expected = expected_hash(&sums, &name)
        .ok_or_else(|| anyhow!("The release has no checksum for {name}"))?
        .to_owned();

    // The client's 30-second default limits each read, not the whole download.
    let mut response = client
        .get(format!("{RELEASE_DOWNLOAD}{version}/{name}"))
        .send()?
        .error_for_status()?;
    let total = response.content_length();
    if total.is_some_and(|t| t > MAX_INSTALLER_BYTES) {
        return Err(anyhow!("The installer is unexpectedly large"));
    }
    let dir = std::env::temp_dir().join("Verbatim-update");
    std::fs::create_dir_all(&dir)?;
    remove_old_installers(&dir, &name);
    let path = dir.join(&name);
    let saved = (|| -> Result<()> {
        let mut file = std::fs::File::create(&path)?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut done = 0u64;
        loop {
            let n = response.read(&mut buf)?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if done > MAX_INSTALLER_BYTES {
                return Err(anyhow!("The installer is unexpectedly large"));
            }
            file.write_all(&buf[..n])?;
            on_progress(total.map(|t| done as f32 / t.max(1) as f32));
        }
        file.sync_all()?;
        drop(file);
        crate::models::download::verify_sha256(&path, &expected)
    })();
    if let Err(e) = saved {
        // Never leave a partial or unverified installer behind.
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

/// Each update leaves its installer in the temp folder; keep only the one being fetched.
fn remove_old_installers(dir: &std::path::Path, keep: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name != keep && name.starts_with("Verbatim-Setup-") && name.ends_with("-x64.exe") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[test]
fn old_update_installers_are_cleared() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["Verbatim-Setup-0.1.8-x64.exe", "Verbatim-Setup-0.1.9-x64.exe", "Verbatim-Setup-0.1.10-x64.exe", "notes.txt"] {
        std::fs::write(dir.path().join(name), b"x").unwrap();
    }
    remove_old_installers(dir.path(), "Verbatim-Setup-0.1.10-x64.exe");
    let mut left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["Verbatim-Setup-0.1.10-x64.exe", "notes.txt"]);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
}

/// Parses `1.2.3` or `v1.2.3`. Pre-release and build suffixes are rejected.
fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.strip_prefix('v').unwrap_or(s);
    // Plain digits only: u64 parsing would also accept "+1".
    if !s.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let mut parts = s.split('.');
    let version = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    parts.next().is_none().then_some(version)
}

/// Returns the release to offer when `latest_tag` is newer than `current`.
/// The link is built from the parsed version, never taken from the response.
pub fn newer_release(latest_tag: &str, current: &str) -> Option<UpdateInfo> {
    let latest = parse_version(latest_tag)?;
    if latest <= parse_version(current)? {
        return None;
    }
    let version = format!("{}.{}.{}", latest.0, latest.1, latest.2);
    Some(UpdateInfo {
        url: format!("{RELEASE_PAGE}{version}"),
        version,
    })
}

/// Checks in the background. The receiver gets a value only when a newer release exists.
pub fn spawn_check(ctx: egui::Context) -> Receiver<UpdateInfo> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("update-check".into())
        .spawn(move || match fetch_latest_tag() {
            Ok(tag) => {
                if let Some(info) = newer_release(&tag, env!("CARGO_PKG_VERSION")) {
                    let _ = tx.send(info);
                    ctx.request_repaint();
                }
            }
            Err(e) => tracing::info!("Update check skipped: {e}"),
        });
    rx
}

/// Returns the installer's "check for updates" choice once, then clears it, so later
/// changes in Settings stick. `None` when nothing was set since the last start.
#[cfg(windows)]
pub fn take_installer_choice() -> Option<bool> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegDeleteKeyValueW, RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let key = wide(r"Software\Verbatim");
    let name = wide("InstallerCheckForUpdates");
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    if rc != ERROR_SUCCESS {
        return None;
    }
    unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
    Some(value != 0)
}

#[cfg(not(windows))]
pub fn take_installer_choice() -> Option<bool> {
    None
}

fn fetch_latest_tag() -> Result<String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("Verbatim/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()?;
    let release: serde_json::Value = client
        .get(LATEST_RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()?
        .error_for_status()?
        .json()?;
    Ok(release
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string())
}

#[test]
fn only_strictly_newer_releases_are_offered() {
    let offer = newer_release("v0.1.3", "0.1.2").unwrap();
    assert_eq!(offer.version, "0.1.3");
    assert_eq!(offer.url, "https://github.com/PixFPS/Verbatim/releases/tag/v0.1.3");
    assert!(newer_release("v0.1.10", "0.1.9").is_some());
    assert!(newer_release("v1.0.0", "0.9.9").is_some());
    assert!(newer_release("v0.1.2", "0.1.2").is_none());
    assert!(newer_release("v0.1.1", "0.1.2").is_none());
    assert!(newer_release("v0.2.0-beta", "0.1.2").is_none());
    assert!(newer_release("v0.2", "0.1.2").is_none());
    assert!(newer_release("../../evil", "0.1.2").is_none());
    assert!(newer_release("v+0.+1.+10", "0.1.2").is_none());
    assert!(newer_release("v0.1.10 ", "0.1.2").is_none());
}

#[test]
fn installer_hash_comes_only_from_its_own_manifest_line() {
    let a = "a".repeat(64);
    let b = "B".repeat(64);
    let sums = format!("{a}  Verbatim.exe\n{b}  Verbatim-Setup-0.1.6-x64.exe\n");
    assert_eq!(expected_hash(&sums, "Verbatim-Setup-0.1.6-x64.exe"), Some(b.as_str()));
    assert_eq!(expected_hash(&sums, "Verbatim-Setup-0.1.7-x64.exe"), None);
    assert_eq!(expected_hash("abc  Verbatim-Setup-0.1.6-x64.exe", "Verbatim-Setup-0.1.6-x64.exe"), None);
}

/// Live check against a published release: `cargo test -- --ignored downloads_and_verifies`.
#[test]
#[ignore]
fn downloads_and_verifies_a_published_installer() {
    let path = download_installer("0.1.5", |_| {}).unwrap();
    assert!(path.ends_with("Verbatim-Setup-0.1.5-x64.exe"));
    assert!(std::fs::metadata(&path).unwrap().len() > 1_000_000);
    std::fs::remove_file(path).unwrap();
}
