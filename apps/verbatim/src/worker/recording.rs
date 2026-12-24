//! Recognizes a recording whatever its name is, so a waiting job reads the file it was
//! made for and not another one that got its name.
use super::is_supported_media;
use serde::{Deserialize, Serialize};
use std::fs::{File, Metadata};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recording {
    pub len: u64,
    /// Times are in nanoseconds since 1970.
    pub modified: Option<i64>,
    pub created: Option<i64>,
    /// Drive and file number. Some network drives have none, or use one again.
    pub id: Option<(u32, u64)>,
    /// A sum over parts of the content. Unknown for files that were only listed.
    pub sample: Option<u64>,
}

impl Recording {
    /// What a folder listing tells.
    pub fn listed(m: &Metadata) -> Self {
        let nanos = |time: std::io::Result<SystemTime>| {
            let time = time.ok()?;
            let nanos = match time.duration_since(UNIX_EPOCH) {
                Ok(after) => after.as_nanos() as i128,
                Err(before) => -(before.duration().as_nanos() as i128),
            };
            i64::try_from(nanos).ok()
        };
        Self { len: m.len(), modified: nanos(m.modified()), created: nanos(m.created()), id: None, sample: None }
    }

    pub fn of(path: &Path) -> std::io::Result<Self> {
        let mut file = File::open(path)?;
        let listed = Self::listed(&file.metadata()?);
        Ok(Self { id: file_id(&file), sample: Some(sample(&mut file, listed.len)?), ..listed })
    }

    /// Whether nothing suggests a change since `other` was seen.
    pub fn untouched(&self, other: &Self) -> bool {
        self.len == other.len && self.modified == other.modified
    }

    /// Whether both hold the same sound.
    pub fn same_content(&self, other: &Self) -> bool {
        self.len == other.len && match (self.sample, other.sample) {
            (Some(a), Some(b)) => a == b,
            _ => self.modified == other.modified && self.id.zip(other.id).is_none_or(|(a, b)| a == b),
        }
    }

    /// Whether it is the same file, also in another place. Drives can give the number of a
    /// deleted file to a new one, so that one was not created later.
    pub fn same_file(&self, other: &Self) -> bool {
        self.id.is_some() && self.id == other.id && self.created == other.created && self.same_content(other)
    }

    /// Whether both are one recording, as far as the drive can tell.
    pub fn is(&self, other: &Self) -> bool {
        self.same_content(other) && self.id.zip(other.id).is_none_or(|(a, b)| a == b)
    }

    pub fn is_at(&self, path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == self.len)
            && Self::of(path).is_ok_and(|now| self.same_content(&now))
    }

    /// Where the recording is now: at `path`, moved elsewhere on its drive, or under another
    /// name in the same folder.
    pub fn find(&self, path: &Path) -> Option<PathBuf> {
        if self.is_at(path) {
            return Some(path.to_path_buf());
        }
        if let Some(moved) = self.id.and_then(|id| path_of_id(path, id)) {
            let deleted = moved.components().any(|c| c.as_os_str().eq_ignore_ascii_case("$Recycle.Bin"));
            if !deleted && self.is_at(&moved) {
                return Some(moved);
            }
        }
        let files = std::fs::read_dir(path.parent()?).ok()?;
        files
            .flatten()
            .filter(|e| e.metadata().is_ok_and(|m| m.is_file() && m.len() == self.len))
            .map(|e| e.path())
            .find(|p| p != path && is_supported_media(p) && self.is_at(p))
    }
}

/// Reads up to 2 MiB in 64 places, so whole videos don't have to be read. The result is saved,
/// so the sum must stay the same in every version.
fn sample(file: &mut File, len: u64) -> std::io::Result<u64> {
    const PARTS: u64 = 64;
    const PART: u64 = 32 << 10;
    let (parts, part) = if len <= PARTS * PART { (1, len) } else { (PARTS, PART) };
    let mut sum = len ^ 0x9E37_79B9_7F4A_7C15;
    let mut buf = Vec::with_capacity(part as usize);
    for i in 0..parts {
        file.seek(SeekFrom::Start(if parts == 1 { 0 } else { (len - part) / (parts - 1) * i }))?;
        buf.clear();
        file.by_ref().take(part).read_to_end(&mut buf)?;
        for eight in buf.chunks(8) {
            let mut word = [0; 8];
            word[..eight.len()].copy_from_slice(eight);
            // Each step can be undone, so one different byte is enough for another sum.
            sum = (sum ^ u64::from_le_bytes(word)).wrapping_mul(0x9FB2_1C65_1E98_DF25).rotate_left(29);
        }
    }
    Ok(sum)
}

/// Tests set it to act as a network drive that has no file numbers.
#[doc(hidden)]
pub static WITHOUT_IDS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
fn file_id(file: &File) -> Option<(u32, u64)> {
    if WITHOUT_IDS.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    // SAFETY: the handle is open and the struct is plain data.
    let info = unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        (GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) != 0).then_some(info)?
    };
    let index = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    (index != 0 && index != u64::MAX).then_some((info.dwVolumeSerialNumber, index))
}

/// Where a file with this number is now, on the drive that `near` is on.
#[cfg(windows)]
fn path_of_id(near: &Path, id: (u32, u64)) -> Option<PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::{fs::OpenOptionsExt, io::{AsRawHandle, FromRawHandle}};
    use windows_sys::Win32::Foundation::{GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdType, GetFinalPathNameByHandleW, OpenFileById, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_DESCRIPTOR,
        FILE_ID_DESCRIPTOR_0, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let folder = near.ancestors().skip(1).find_map(|p| {
        std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(p).ok()
    })?;
    if file_id(&folder)?.0 != id.0 {
        return None;
    }
    let wanted = FILE_ID_DESCRIPTOR {
        dwSize: std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: FileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: id.1 as i64 },
    };
    // SAFETY: the folder's handle is open, and the new handle is closed by `File`.
    let file = unsafe {
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let handle = OpenFileById(folder.as_raw_handle() as _, &wanted, GENERIC_READ, share, std::ptr::null(), 0);
        (handle != INVALID_HANDLE_VALUE).then(|| File::from_raw_handle(handle as _))?
    };
    let mut name = vec![0u16; 32_768];
    // SAFETY: the buffer is as long as the call is told.
    let len = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle() as _, name.as_mut_ptr(), name.len() as u32, 0) } as usize;
    let name = name.get(..len).filter(|n| !n.is_empty())?;
    // \\?\C:\a and \\?\UNC\server\a, as the user knows them.
    let start = |text: &str| name.starts_with(&std::ffi::OsStr::new(text).encode_wide().collect::<Vec<_>>());
    Some(if start(r"\\?\UNC\") {
        let mut path = std::ffi::OsString::from(r"\\");
        path.push(std::ffi::OsString::from_wide(&name[8..]));
        path.into()
    } else {
        std::ffi::OsString::from_wide(if start(r"\\?\") { &name[4..] } else { name }).into()
    })
}

#[cfg(not(windows))]
fn file_id(_: &File) -> Option<(u32, u64)> {
    None
}

#[cfg(not(windows))]
fn path_of_id(_: &Path, _: (u32, u64)) -> Option<PathBuf> {
    None
}

/// Runs `read` on the job's recording, wherever it is by then. If the file is swapped for
/// another one meanwhile, it reads again.
pub(super) fn read_from<T>(path: &Path, recording: Option<&Recording>, read: impl Fn(&Path) -> anyhow::Result<T>) -> anyhow::Result<(T, PathBuf)> {
    let Some(recording) = recording else {
        anyhow::ensure!(path.exists(), "Source file does not exist: {}", path.display());
        return Ok((read(path)?, path.to_path_buf()));
    };
    for _ in 0..5 {
        let Some(at) = recording.find(path) else { break };
        let result = read(&at);
        // Gone after it was read is fine. Another file in its place may have been read instead.
        if recording.is_at(&at) || (result.is_ok() && !at.exists()) {
            return Ok((result?, at));
        }
    }
    anyhow::bail!("This recording was moved, deleted or replaced: {}", path.display())
}

/// Whether a search led to this file. Windows can give its long name where the test has a short one,
/// as in `PROGRA~1`.
#[cfg(test)]
pub(super) fn led_to(found: Option<PathBuf>, path: &Path) -> bool {
    found.is_some_and(|found| crate::project::same_file(&found, path))
}

#[test]
fn a_recording_is_found_under_its_new_name_or_folder() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    std::fs::create_dir(at("later")).unwrap();
    std::fs::write(at("a.wav"), b"first").unwrap();
    let first = Recording::of(&at("a.wav")).unwrap();
    assert!(led_to(first.find(&at("a.wav")), &at("a.wav")));
    std::fs::rename(at("a.wav"), at("b.wav")).unwrap();
    // Another recording of the same length takes the name.
    std::fs::write(at("a.wav"), b"other").unwrap();
    assert!(led_to(first.find(&at("a.wav")), &at("b.wav")));
    // A network drive without file numbers.
    assert!(led_to(Recording { id: None, ..first.clone() }.find(&at("a.wav")), &at("b.wav")));
    std::fs::rename(at("b.wav"), at("later/c.wav")).unwrap();
    assert!(led_to(first.find(&at("a.wav")), &at("later/c.wav")), "moved on the same drive");
    std::fs::remove_file(at("later/c.wav")).unwrap();
    assert_eq!(first.find(&at("a.wav")), None);
}

#[test]
fn one_changed_part_of_a_long_file_changes_its_sample() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.wav");
    let mut bytes = vec![0u8; 5 << 20];
    std::fs::write(&path, &bytes).unwrap();
    let silent = Recording::of(&path).unwrap();
    // A fifth of the way in, for a quarter of a megabyte.
    bytes[1 << 20..(1 << 20) + (1 << 18)].fill(1);
    std::fs::write(&path, &bytes).unwrap();
    let spoken = Recording::of(&path).unwrap();
    assert!(silent.len == spoken.len && !silent.same_content(&spoken));
}

#[test]
fn a_file_swapped_while_it_is_read_is_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.wav"), dir.path().join("b.wav"));
    std::fs::write(&a, b"first").unwrap();
    let first = Recording::of(&a).unwrap();
    let swap = std::cell::Cell::new(true);
    let (text, at) = read_from(&a, Some(&first), |path| {
        if swap.take() {
            std::fs::rename(&a, &b)?;
            std::fs::write(&a, b"other")?;
        }
        Ok(std::fs::read(path)?)
    }).unwrap();
    assert_eq!(text.as_slice(), b"first");
    assert!(led_to(Some(at), &b));
    std::fs::remove_file(&b).unwrap();
    let error = read_from(&a, Some(&first), |path| Ok(std::fs::read(path)?)).unwrap_err();
    assert!(error.to_string().contains("moved, deleted or replaced"), "{error}");
}
