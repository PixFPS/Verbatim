//! Moves files to the Recycle Bin, or does nothing. Windows by itself deletes for good, and
//! reports success, when a file can't go there: on a network drive or USB stick, when it is
//! larger than the bin, or when the bin is turned off.
use anyhow::{Context, Result};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Nothing was deleted, because it would have been for good.
#[derive(Debug)]
pub struct CantRecycle;

impl std::fmt::Display for CantRecycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Windows can't put it in the Recycle Bin, so nothing was deleted")
    }
}

impl std::error::Error for CantRecycle {}

pub fn cant_recycle(e: &anyhow::Error) -> bool {
    e.downcast_ref::<CantRecycle>().is_some()
}

enum Bin {
    Windows,
    /// For tests: what would be in the bin, and the files that were in it.
    StandIn(HashMap<PathBuf, Vec<String>>),
}

/// Only the running app gets the bin of this PC. Anything else, such as a test, that deletes
/// something without a stand-in gets an error.
static BIN: Mutex<Option<Bin>> = Mutex::new(None);

pub(crate) fn use_windows_bin() {
    BIN.lock().get_or_insert(Bin::Windows);
}

/// For tests: from now on this process never puts anything in the Recycle Bin. Windows is still
/// asked whether it would take a file, and what it would take is gone afterwards.
#[doc(hidden)]
pub fn stand_in() {
    let mut bin = BIN.lock();
    if !matches!(*bin, Some(Bin::StandIn(_))) {
        *bin = Some(Bin::StandIn(HashMap::new()));
    }
}

/// For tests: the files the Recycle Bin would have got with `path`, sorted, or `None` if it
/// wasn't moved there. A file has its own name, those of a folder their path in it.
#[doc(hidden)]
pub fn taken(path: &Path) -> Option<Vec<String>> {
    match &*BIN.lock() {
        Some(Bin::StandIn(taken)) => taken.get(&plain(path).ok()?).cloned(),
        _ => None,
    }
}

/// The shell doesn't take the form `canonicalize` returns.
fn plain(path: &Path) -> std::io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let text = path.to_string_lossy();
    Ok(text.strip_prefix(r"\\?\").filter(|p| !p.starts_with("UNC")).map_or(path.clone(), PathBuf::from))
}

/// Takes the files away as a whole or not at all, as the shell does.
#[cfg(windows)]
fn take(paths: &[PathBuf]) {
    for path in paths {
        let away = std::env::temp_dir().join(format!("verbatim-stand-in-{}", uuid::Uuid::new_v4()));
        if std::fs::rename(path, &away).is_err() {
            continue;
        }
        let mut files = Vec::new();
        if away.is_dir() {
            list(&away, "", &mut files);
            files.sort();
            let _ = std::fs::remove_dir_all(&away);
        } else {
            files.extend(path.file_name().map(|n| n.to_string_lossy().into_owned()));
            let _ = std::fs::remove_file(&away);
        }
        if let Some(Bin::StandIn(taken)) = &mut *BIN.lock() {
            taken.insert(path.clone(), files);
        }
    }
}

#[cfg(windows)]
fn list(dir: &Path, prefix: &str, files: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.path().is_dir() {
            list(&entry.path(), &format!("{name}/"), files);
        } else {
            files.push(name);
        }
    }
}

/// Moves all of `paths` to the Recycle Bin so a mistaken delete can be undone.
#[cfg(windows)]
pub fn recycle(paths: &[PathBuf]) -> Result<()> {
    let real = match &*BIN.lock() {
        Some(Bin::Windows) => true,
        Some(Bin::StandIn(_)) => false,
        None => anyhow::bail!("Only the app itself uses the Recycle Bin"),
    };
    move_all(paths, real)
}

#[cfg(windows)]
fn move_all(paths: &[PathBuf], real: bool) -> Result<()> {
    let mut all = Vec::new();
    for path in paths {
        anyhow::ensure!(path.exists(), "{} no longer exists", path.display());
        let path = plain(path)?;
        // The shell takes no longer paths than this.
        if path.as_os_str().len() >= 260 || !windows_bin::has_room(&path) {
            return Err(CantRecycle.into());
        }
        all.push(path);
    }
    // A thread of its own, because the shell runs a message loop while it works.
    let (moved, refused) = std::thread::scope(|s| s.spawn(|| windows_bin::recycle(&all, real)).join())
        .map_err(|_| anyhow::anyhow!("Windows couldn't open the Recycle Bin"))?
        .context("Windows couldn't open the Recycle Bin")?;
    if refused && moved == 0 {
        return Err(CantRecycle.into());
    }
    if !real && !refused {
        take(&all);
    }
    let left: Vec<_> = all.iter().filter(|p| p.exists()).map(|p| p.display().to_string()).collect();
    anyhow::ensure!(left.is_empty(), "Windows couldn't move {} to the Recycle Bin. It may be in use", left.join(", "));
    anyhow::ensure!(moved == all.len(), "Windows deleted it without using the Recycle Bin");
    Ok(())
}

#[cfg(windows)]
mod windows_bin {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::{Arc, Mutex};
    use windows::core::{implement, Ref, Result, HRESULT, HSTRING, PCWSTR};
    use windows::Win32::Foundation::E_ABORT;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{
        FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
        SHCreateItemFromParsingName, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION,
        FOF_NOERRORUI, FOF_NO_CONNECTED_ELEMENTS, FOF_SILENT, TSF_DELETE_RECYCLE_IF_POSSIBLE,
    };
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeNameForVolumeMountPointW, GetVolumePathNameW};
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};

    /// How many items reached the bin, or would if it isn't for `real`, and whether one was refused.
    pub fn recycle(paths: &[PathBuf], real: bool) -> Result<(usize, bool)> {
        struct Com;
        impl Drop for Com {
            fn drop(&mut self) {
                unsafe { CoUninitialize() }
            }
        }
        let outcome = Arc::new(Mutex::new((0, false)));
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let _com = Com;
            let sink: IFileOperationProgressSink = Sink { outcome: outcome.clone(), real }.into();
            // The first item that is stopped ends an operation, so only asking takes one for each.
            for paths in paths.chunks(if real { paths.len().max(1) } else { 1 }) {
                let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
                op.SetOperationFlags(
                    FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_NO_CONNECTED_ELEMENTS
                        | FOFX_RECYCLEONDELETE | FOFX_EARLYFAILURE,
                )?;
                for path in paths {
                    let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_path()), None)?;
                    op.DeleteItem(&item, &sink)?;
                }
                // The outcome says more than this error, which is the refusal itself.
                let _ = op.PerformOperations();
            }
        }
        let outcome = *outcome.lock().unwrap();
        Ok(outcome)
    }

    #[implement(IFileOperationProgressSink)]
    struct Sink {
        outcome: Arc<Mutex<(usize, bool)>>,
        real: bool,
    }

    #[allow(non_snake_case)]
    impl IFileOperationProgressSink_Impl for Sink_Impl {
        /// Without this flag the item is about to be deleted for good. An error stops that.
        fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Result<()> {
            if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
                self.outcome.lock().unwrap().1 = true;
                return Err(E_ABORT.into());
            }
            if !self.real {
                self.outcome.lock().unwrap().0 += 1;
                return Err(E_ABORT.into());
            }
            Ok(())
        }
        fn PostDeleteItem(&self, _: u32, _: Ref<IShellItem>, result: HRESULT, in_bin: Ref<IShellItem>) -> Result<()> {
            if result.is_ok() && in_bin.is_some() {
                self.outcome.lock().unwrap().0 += 1;
            }
            Ok(())
        }
        fn StartOperations(&self) -> Result<()> { Ok(()) }
        fn FinishOperations(&self, _: HRESULT) -> Result<()> { Ok(()) }
        fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
        fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
        fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
        fn PostMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
        fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
        fn PostCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
        fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
        fn PostNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
        fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> { Ok(()) }
        fn ResetTimer(&self) -> Result<()> { Ok(()) }
        fn PauseTimer(&self) -> Result<()> { Ok(()) }
        fn ResumeTimer(&self) -> Result<()> { Ok(()) }
    }

    const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume";
    const POLICY: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";

    /// Asks the bin's settings for this drive. Where they say nothing, Windows' own check decides.
    pub fn has_room(path: &Path) -> bool {
        let off = |root| number(root, POLICY, "NoRecycleFiles");
        let volume = volume_id(path).map(|id| format!(r"{EXPLORER}\{id}"));
        let setting = |name| volume.as_ref().and_then(|key| number(HKEY_CURRENT_USER, key, name));
        let disabled = [off(HKEY_CURRENT_USER), off(HKEY_LOCAL_MACHINE), setting("NukeOnDelete")];
        takes(&disabled, setting("MaxCapacity"), || size(path))
    }

    /// Windows deletes anything larger than the whole bin for good.
    fn takes(disabled: &[Option<u32>], capacity_mb: Option<u32>, size: impl Fn() -> u64) -> bool {
        !disabled.iter().any(|d| d.is_some_and(|d| d != 0)) && capacity_mb.is_none_or(|mb| size() < u64::from(mb) << 20)
    }

    fn size(path: &Path) -> u64 {
        let Ok(meta) = path.symlink_metadata() else { return 0 };
        if !meta.is_dir() {
            return meta.len();
        }
        std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| size(&e.path())).sum()
    }

    /// `{guid}`, the name the bin's settings use.
    fn volume_id(path: &Path) -> Option<String> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let (mut root, mut name) = ([0u16; 261], [0u16; 60]);
        unsafe {
            if GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) == 0
                || GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32) == 0
            {
                return None;
            }
        }
        let name = String::from_utf16_lossy(&name);
        Some(name[name.find('{')?..=name.find('}')?].to_string())
    }

    fn number(root: HKEY, key: &str, name: &str) -> Option<u32> {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (mut value, mut len) = (0u32, 4u32);
        let rc = unsafe {
            RegGetValueW(root, wide(key).as_ptr(), wide(name).as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut value as *mut u32).cast(), &mut len)
        };
        (rc == 0).then_some(value)
    }

    #[test]
    fn a_full_or_disabled_bin_takes_nothing() {
        assert!(takes(&[None, Some(0)], None, || u64::MAX));
        assert!(takes(&[None, Some(0)], Some(1), || (1 << 20) - 1));
        assert!(!takes(&[None], Some(1), || 1 << 20));
        assert!(!takes(&[None, Some(1)], Some(1000), || 1));
        assert!(volume_id(&std::env::temp_dir()).is_some_and(|id| id.len() == 38));
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::fs;

    /// Asks Windows about one tiny synthetic file, and says whether the app's claim is true.
    fn recycle_is_honest(dir: &Path) -> Result<()> {
        stand_in();
        let name = "call.verbatim.json";
        let path = dir.join(name);
        fs::write(&path, "{}").unwrap();
        let said = recycle(&[path.clone()]);
        assert_eq!(taken(&path).is_some_and(|files| files == [name]), !path.exists(), "said {said:?}");
        assert_eq!(said.is_ok(), !path.exists(), "said {said:?}");
        said
    }

    #[test]
    fn a_normal_file_is_recycled() {
        recycle_is_honest(tempfile::tempdir().unwrap().path()).unwrap();
    }

    /// Every entry of this PC's bin that came from `path`: its description and the file itself.
    fn entries_of(path: &Path) -> Vec<(PathBuf, PathBuf)> {
        let drive: PathBuf = path.components().take(2).collect();
        let users = fs::read_dir(drive.join("$Recycle.Bin")).unwrap().flatten();
        users.flat_map(|user| fs::read_dir(user.path()).into_iter().flatten().flatten()).filter_map(|entry| {
            let id = entry.file_name().to_str()?.strip_prefix("$I")?.to_string();
            // Version 2, size, time, the length of the path, and the path with a zero at its end.
            let about = fs::read(entry.path()).ok().filter(|b| b.len() > 28 && b[..8] == 2u64.to_le_bytes())?;
            let from: Vec<u16> = about[28..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
            (Path::new(&String::from_utf16(&from).ok()?) == path).then(|| (entry.path(), entry.path().with_file_name(format!("$R{id}"))))
        }).collect()
    }

    /// The only test that uses the real bin. Its file has a name that exists once, and only the
    /// entry that came from this very path, with this very content, is taken out again.
    #[test]
    #[ignore = "moves one small test file into this PC's Recycle Bin, and takes it out again"]
    fn the_real_bin_gets_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let name = format!("verbatim-recycle-test-{}.txt", uuid::Uuid::new_v4());
        let path = dir.path().join(&name);
        fs::write(&path, &name).unwrap();
        assert!(entries_of(&path).is_empty());
        move_all(&[path.clone()], true).unwrap();
        assert!(!path.exists());
        let found = entries_of(&path);
        assert_eq!(found.len(), 1, "{found:?}");
        let (about, file) = &found[0];
        assert_eq!(fs::read_to_string(file).unwrap(), name);
        fs::remove_file(file).unwrap();
        fs::remove_file(about).unwrap();
        assert!(entries_of(&path).is_empty() && !file.exists());
    }

    /// This PC's own C: through its admin share, the same as a NAS to the shell. Needs an administrator.
    #[test]
    fn a_network_file_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().to_string_lossy().into_owned();
        let share = PathBuf::from(format!(r"\\localhost\{}${}", &local[..1], &local[2..]));
        if fs::metadata(&share).is_err() {
            return println!("skipped: no admin share");
        }
        assert!(cant_recycle(&recycle_is_honest(&share).unwrap_err()));
    }

    #[test]
    fn a_file_with_a_long_path_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let deep = (0..6).fold(dir.path().to_path_buf(), |d, i| d.join(format!("{i}{}", "a".repeat(50))));
        fs::create_dir_all(&deep).unwrap();
        assert!(cant_recycle(&recycle_is_honest(&deep).unwrap_err()));
    }

    #[test]
    fn a_folder_in_use_is_kept_whole() {
        stand_in();
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        fs::create_dir(&folder).unwrap();
        for name in ["a.wav", "b.json"] {
            fs::write(folder.join(name), "x").unwrap();
        }
        use std::os::windows::fs::OpenOptionsExt;
        let held = fs::OpenOptions::new().read(true).share_mode(1).open(folder.join("a.wav")).unwrap();
        let said = recycle(&[folder.clone()]).unwrap_err();
        assert!(!cant_recycle(&said), "{said}");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
        drop(held);
        recycle(&[folder.clone()]).unwrap();
        assert!(!folder.exists());
        assert_eq!(taken(&folder).unwrap(), ["a.wav", "b.json"]);
    }
}
