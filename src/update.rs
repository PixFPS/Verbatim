//! Startup check for a newer Verbatim release on GitHub.
//!
//! The request carries only a generic `Verbatim/<version>` User-Agent. Nothing is
//! downloaded or installed: a newer version is shown as a link to its release page.

use anyhow::Result;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

const LATEST_RELEASE_API: &str = "https://api.github.com/repos/PixFPS/Verbatim/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/PixFPS/Verbatim/releases/tag/v";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
}

/// Parses `1.2.3` or `v1.2.3`. Pre-release and build suffixes are rejected.
fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let mut parts = s.strip_prefix('v').unwrap_or(s).split('.');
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
}
