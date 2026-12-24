//! Startup check for a newer release of the app on GitHub, and the in-app update.
//!
//! Requests carry only a generic `<app name>/<version>` User-Agent. Nothing downloads
//! until the user clicks Update Now. The installer then comes from that release,
//! must match the release's SHA256SUMS, and runs as a silent per-user reinstall.

use crate::spec::{spec, UpdateFeed};
use anyhow::{anyhow, Context, Result};
use speech_core::errors::explain;
use speech_core::http;
use speech_core::models::download::sha256_of;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

const MAX_INSTALLER_BYTES: u64 = 200 * 1024 * 1024;

pub enum InstallProgress {
    /// Fraction downloaded, when the size is known.
    Downloading(Option<f32>),
    /// Verified installer, ready to run, and its SHA-256.
    Ready(PathBuf, String),
    Failed(String),
}

impl UpdateFeed {
    fn latest_release_api(&self) -> String {
        format!("https://api.github.com/repos/{}/releases/latest", self.repo)
    }

    fn release_page(&self, version: &str) -> String {
        format!("https://github.com/{}/releases/tag/v{version}", self.repo)
    }

    fn download_url(&self, version: &str, file: &str) -> String {
        format!("https://github.com/{}/releases/download/v{version}/{file}", self.repo)
    }

    fn installer_name(&self, version: &str) -> String {
        format!("{}-Setup-{version}-x64.exe", self.installer_prefix)
    }

    fn download_dir(&self) -> PathBuf {
        crate::this_pc::only_the_app("the folder for updates", std::env::temp_dir).join(format!("{}-update", self.installer_prefix))
    }
}

#[cfg(test)]
thread_local!(pub static PRETEND_INSTALLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// Only copies installed by the app's installer can update themselves.
pub fn can_self_update() -> bool {
    #[cfg(test)]
    if PRETEND_INSTALLED.get() {
        return true;
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("unins000.exe").is_file()))
        .unwrap_or(false)
}

/// Downloads and verifies the installer for `version` (already parsed by `newer_release`).
pub fn spawn_download(feed: UpdateFeed, version: String, ctx: egui::Context) -> Receiver<InstallProgress> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("update-download".into())
        .spawn(move || {
            let progress_tx = tx.clone();
            let progress_ctx = ctx.clone();
            let result = download_installer(&feed, &version, move |f| {
                let _ = progress_tx.send(InstallProgress::Downloading(f));
                progress_ctx.request_repaint();
            });
            let _ = tx.send(match result {
                Ok((path, hash)) => InstallProgress::Ready(path, hash),
                Err(e) => InstallProgress::Failed(explain(&e)),
            });
            ctx.request_repaint();
        });
    rx
}

/// Starts the verified installer. It shows a progress window, asks nothing, keeps
/// the install folder and options, and reopens the app when it finishes.
pub fn run_installer(path: &std::path::Path, sha256: &str) -> Result<()> {
    // It may have waited in the temp folder for hours. While this handle is open, nobody can
    // change the file between the check and the start.
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ);
    let mut installer = options.open(path).context("The downloaded installer is gone")?;
    anyhow::ensure!(sha256_of(&mut installer)?.eq_ignore_ascii_case(sha256), "The downloaded installer was changed, so it was not started");
    let mut cmd = speech_core::program::command(path, "Download the update again.")?;
    cmd.args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS", "/relaunch=1"]);
    // It goes on when the app closes for it.
    cmd.let_go()?;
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

fn download_installer(feed: &UpdateFeed, version: &str, on_progress: impl Fn(Option<f32>)) -> Result<(PathBuf, String)> {
    // Download only from URLs built from the parsed version number.
    if parse_version(version).is_none() {
        return Err(anyhow!("Unexpected version {version}"));
    }
    let client = speech_core::http::client_builder()
        .user_agent(spec().user_agent())
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .build()?;
    let name = feed.installer_name(version);
    let go = AtomicBool::new(false); // An update has no Cancel.
    let request = client.get(feed.download_url(version, "SHA256SUMS")).timeout(Duration::from_secs(30));
    let sums = http::send(request, &go)?.ok()?.text(&go, 64 << 10)?;
    let expected = expected_hash(&sums, &name)
        .ok_or_else(|| anyhow!("The release has no checksum for {name}"))?
        .to_owned();

    // The client's 30-second default limits each read, not the whole download.
    let mut response = http::send(client.get(feed.download_url(version, &name)), &go)?.ok()?;
    let total = response.length;
    if total.is_some_and(|t| t > MAX_INSTALLER_BYTES) {
        return Err(anyhow!("The installer is unexpectedly large"));
    }
    let dir = feed.download_dir();
    std::fs::create_dir_all(&dir)?;
    remove_old_installers(feed, &dir, &name);
    let path = dir.join(&name);
    let saved = (|| -> Result<()> {
        let mut file = std::fs::File::create(&path)?;
        let mut done = 0u64;
        while let Some(data) = response.next(&go)? {
            done += data.len() as u64;
            if done > MAX_INSTALLER_BYTES {
                return Err(anyhow!("The installer is unexpectedly large"));
            }
            file.write_all(&data).context("Could not save the installer")?;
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
    Ok((path, expected))
}

/// Each update leaves its installer in the temp folder; keep only the one being fetched.
fn remove_old_installers(feed: &UpdateFeed, dir: &std::path::Path, keep: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name != keep && name.starts_with(&format!("{}-Setup-", feed.installer_prefix)) && name.ends_with("-x64.exe") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
const FEED: UpdateFeed = UpdateFeed { repo: "PixFPS/Verbatim", installer_prefix: "Verbatim", registry_key: r"Software\Verbatim" };

#[test]
fn old_update_installers_are_cleared() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["Verbatim-Setup-0.1.8-x64.exe", "Verbatim-Setup-0.1.9-x64.exe", "Verbatim-Setup-0.1.10-x64.exe", "notes.txt"] {
        std::fs::write(dir.path().join(name), b"x").unwrap();
    }
    remove_old_installers(&FEED, dir.path(), "Verbatim-Setup-0.1.10-x64.exe");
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

/// Returns the release to offer when `latest_tag` is newer than `current`. A test version such as
/// `1.2.3-beta.1` comes before the finished `1.2.3`.
/// The link is built from the parsed version, never taken from the response.
pub fn newer_release(feed: &UpdateFeed, latest_tag: &str, current: &str) -> Option<UpdateInfo> {
    let latest = parse_version(latest_tag)?;
    let current = current.split('+').next()?;
    let (finished, test) = current.split_once('-').map_or((current, false), |(finished, _)| (finished, true));
    let current = parse_version(finished)?;
    if latest < current || (latest == current && !test) {
        return None;
    }
    let version = format!("{}.{}.{}", latest.0, latest.1, latest.2);
    Some(UpdateInfo {
        url: feed.release_page(&version),
        version,
    })
}

/// Checks in the background. The receiver gets a value only when a newer release exists.
pub fn spawn_check(feed: UpdateFeed, ctx: egui::Context) -> Receiver<UpdateInfo> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("update-check".into())
        .spawn(move || match fetch_latest_tag(&feed) {
            Ok(tag) => {
                if let Some(info) = newer_release(&feed, &tag, spec().version) {
                    let _ = tx.send(info);
                    ctx.request_repaint();
                }
            }
            Err(e) => tracing::info!("Update check skipped: {}", explain(&e)),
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
    // It is gone once it was read, so only the app may.
    if !crate::this_pc::is_the_app() {
        return None;
    }
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let key = wide(spec().update_feed?.registry_key);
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

fn fetch_latest_tag(feed: &UpdateFeed) -> Result<String> {
    let client = speech_core::http::client_builder()
        .user_agent(spec().user_agent())
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()?;
    let go = AtomicBool::new(false);
    let request = client.get(feed.latest_release_api()).header("Accept", "application/vnd.github+json");
    let release: serde_json::Value = serde_json::from_str(&http::send(request, &go)?.ok()?.text(&go, 4 << 20)?)?;
    Ok(release
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string())
}

#[test]
fn only_strictly_newer_releases_are_offered() {
    let offer = newer_release(&FEED, "v0.1.3", "0.1.2").unwrap();
    assert_eq!(offer.version, "0.1.3");
    assert_eq!(offer.url, "https://github.com/PixFPS/Verbatim/releases/tag/v0.1.3");
    assert!(newer_release(&FEED, "v0.1.10", "0.1.9").is_some());
    assert!(newer_release(&FEED, "v1.0.0", "0.9.9").is_some());
    assert!(newer_release(&FEED, "v0.1.2", "0.1.2").is_none());
    assert!(newer_release(&FEED, "v0.1.1", "0.1.2").is_none());
    assert!(newer_release(&FEED, "v0.2.0-beta", "0.1.2").is_none());
    assert!(newer_release(&FEED, "v0.2", "0.1.2").is_none());
    assert!(newer_release(&FEED, "../../evil", "0.1.2").is_none());
    assert!(newer_release(&FEED, "v+0.+1.+10", "0.1.2").is_none());
    assert!(newer_release(&FEED, "v0.1.10 ", "0.1.2").is_none());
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
    let (path, _) = download_installer(&FEED, "0.1.5", |_| {}).unwrap();
    assert!(path.ends_with("Verbatim-Setup-0.1.5-x64.exe"));
    assert!(std::fs::metadata(&path).unwrap().len() > 1_000_000);
    std::fs::remove_file(path).unwrap();
}

/// Someone testing 0.2.0-beta.1 should be offered the finished 0.2.0.
#[test]
fn a_prerelease_copy_is_offered_the_finished_release() {
    let feed = crate::VERBATIM.update_feed.unwrap();
    assert!(crate::update::newer_release(&feed, "v0.2.0", "0.2.0-beta.1").is_some());
    assert!(newer_release(&feed, "v0.1.9", "0.2.0-beta.1").is_none());
    assert!(newer_release(&feed, "v0.2.0", "0.2.0+build-7").is_none());
}

#[test]
fn a_changed_installer_is_not_started() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("setup.exe");
    std::fs::write(&path, "not what was checked").unwrap();
    let err = run_installer(&path, &"0".repeat(64)).unwrap_err().to_string();
    assert!(err.contains("changed"), "{err}");
    let err = run_installer(&dir.path().join("gone.exe"), &"0".repeat(64)).unwrap_err().to_string();
    assert!(err.contains("gone"), "{err}");
    // The very file that was published, but no program.
    let hash = sha256_of(&mut std::fs::File::open(&path).unwrap()).unwrap();
    let err = run_installer(&path, &hash).unwrap_err().to_string();
    assert!(err.contains("setup.exe is damaged or not a program for this PC") && err.ends_with("Download the update again."), "{err}");
}
