//! What belongs to the person at this PC and not to a test: their projects and settings, the
//! clipboard, the desktop, the sound devices, what the installer left in the registry, and files
//! that the installed app has in the temporary folder.
//!
//! Only the app gets at them, once [`crate::run`] has said that this is the app. In any other
//! program, such as a test or a process that a test started, asking for one of them is an error
//! or does nothing. So a test can't forget to ask for something else.
//!
//! The Recycle Bin has a gate of its own, see [`crate::recycle`].
pub use speech_core::this_pc::{is_the_app, this_is_the_app};
use std::path::PathBuf;

/// Returns `real` in the app. `what` names it for the one who wrote the test.
pub(crate) fn only_the_app(what: &str, real: impl FnOnce() -> PathBuf) -> PathBuf {
    if is_the_app() {
        return real();
    }
    #[cfg(test)]
    {
        let _ = what;
        folder_of_tests()
    }
    #[cfg(not(test))]
    panic!("a test asked for {what} of this PC")
}

/// What this library's own tests get instead of the data folder.
#[cfg(test)]
pub(crate) fn folder_of_tests() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join("verbatim-tests").join(std::process::id().to_string());
        // Another run can have had the same number.
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }).clone()
}

/// Puts text on the clipboard, and says whether that worked. A test's text goes nowhere.
pub(crate) fn copy(text: String) -> bool {
    !is_the_app() || arboard::Clipboard::new().is_ok_and(|mut clipboard| clipboard.set_text(text).is_ok())
}

/// A number in the registry, if it is there.
pub(crate) fn registry_number(root: windows_sys::Win32::System::Registry::HKEY, key: &str, name: &str) -> Option<u32> {
    use windows::core::HSTRING;
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_DWORD};
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let (mut value, mut len) = (0u32, 4u32);
    let rc = unsafe {
        RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut value as *mut u32).cast(), &mut len)
    };
    (rc == 0).then_some(value)
}

/// A text in the registry, if it is there.
pub(crate) fn registry_text(root: windows_sys::Win32::System::Registry::HKEY, key: &str, name: &str) -> Option<String> {
    use windows::core::HSTRING;
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_SZ};
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let (mut text, mut len) = ([0u16; 256], 512u32);
    let rc = unsafe {
        RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), text.as_mut_ptr().cast(), &mut len)
    };
    (rc == 0).then(|| String::from_utf16_lossy(&text[..(len as usize / 2).saturating_sub(1)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VERBATIM;
    use std::path::Path;

    #[test]
    fn tests_keep_out_of_the_real_folders() {
        assert!(!is_the_app());
        for dir in [crate::models::app_data_dir(), crate::models::projects_dir(), VERBATIM.models_dir(), VERBATIM.url_import_dir()] {
            assert!(!dir.starts_with(VERBATIM.real_data_dir()), "{}", dir.display());
            assert!(dir.starts_with(folder_of_tests()) || crate::models::data_dir_override().is_some_and(|own| dir.starts_with(own)), "{}", dir.display());
        }
    }

    /// Lines of the source that reach something real in another way than through its gate.
    #[test]
    fn real_things_are_only_reached_through_their_gate() {
        fn look(folder: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
                if path.is_dir() {
                    look(&path, found);
                } else if name.ends_with(".rs") {
                    for line in std::fs::read_to_string(&path).unwrap().lines() {
                        let real = [concat!("arboard", "::"), concat!("ProjectDirs", "::from("), concat!("this_is_the", "_app()"), "LOCALAPPDATA", "USERPROFILE"];
                        if real.iter().any(|r| line.contains(r)) && !line.trim_start().starts_with("//") {
                            found.push(format!("{name}: {}", line.trim()));
                        }
                    }
                }
            }
        }
        let mut found = Vec::new();
        look(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
        found.retain(|line| !line.starts_with("this_pc.rs"));
        found.sort();
        assert_eq!(found, [
            format!("lib.rs: this_pc::{}", concat!("this_is_the", "_app();")),
            format!("spec.rs: directories::{}", concat!("ProjectDirs", "::from(qualifier, organization, application)")),
        ], "use crate::this_pc and AppSpec::data_dir");
    }
}
