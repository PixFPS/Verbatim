//! The one way to read and write the small files the app keeps, and to read projects.
//!
//! A backup, a sync program or a virus scanner can hold a file for a moment. Then nobody knows
//! what is in it, which is something else than an empty or a missing file. So there are different
//! answers, and [`Found::Busy`] never overwrites anything, never counts as "no" and is never
//! remembered: whoever gets it keeps what was known before and looks again.
use crate::{project::Project, safe_file::{self, NewFile, insist_shortly}};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{fs, io::ErrorKind, path::Path, sync::atomic::{AtomicU64, Ordering}, time::Duration};

#[derive(Debug)]
pub enum Found<T> {
    Here(T),
    /// There is no such file.
    Missing,
    /// It was read and makes no sense. That stays so until someone changes it.
    Damaged(anyhow::Error),
    /// It can't be read right now, so nobody knows what it says.
    Busy(anyhow::Error),
}

impl<T> Found<T> {
    /// `None` only if there is no such file. For work that fails as a whole.
    pub fn known(self) -> Result<Option<T>> {
        match self {
            Self::Here(it) => Ok(Some(it)),
            Self::Missing => Ok(None),
            Self::Damaged(e) | Self::Busy(e) => Err(e),
        }
    }
    pub fn map<U>(self, f: impl FnOnce(T) -> Result<U>) -> Found<U> {
        match self {
            Self::Here(it) => f(it).map_or_else(Found::Damaged, Found::Here),
            Self::Missing => Found::Missing,
            Self::Damaged(e) => Found::Damaged(e),
            Self::Busy(e) => Found::Busy(e),
        }
    }
}

/// Reads a JSON file, and waits a moment if it is in use. Up to 0.8 seconds, so while drawing
/// only after a click.
pub fn look<T: serde::de::DeserializeOwned>(file: &Path) -> Found<T> {
    json(file, insist_shortly(|| fs::read(file)))
}
/// The same without waiting. For what is looked at again and again.
pub fn glance<T: serde::de::DeserializeOwned>(file: &Path) -> Found<T> {
    json(file, fs::read(file))
}
/// The same for a project.
pub fn glance_project(file: &Path) -> Found<Project> {
    sort(file, Project::load(file))
}
/// The contents as they are, after waiting like [`look`].
pub fn look_raw(file: &Path) -> Found<Vec<u8>> {
    raw(file, insist_shortly(|| fs::read(file)))
}

fn json<T: serde::de::DeserializeOwned>(file: &Path, read: std::io::Result<Vec<u8>>) -> Found<T> {
    raw(file, read).map(|bytes| {
        // Some editors put a byte order mark in front.
        serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes)).with_context(|| format!("Invalid JSON in {}", file.display()))
    })
}
fn raw(file: &Path, read: std::io::Result<Vec<u8>>) -> Found<Vec<u8>> {
    sort(file, read.with_context(|| format!("Reading {}", file.display())))
}

/// What the result of any function that opens `file` means.
pub fn sort<T>(file: &Path, read: Result<T>) -> Found<T> {
    match read {
        Ok(it) => Found::Here(it),
        Err(e) if !is_busy(&e) => match io(&e) {
            Some(why) if why.kind() == ErrorKind::NotFound => if has_drive(file) { Found::Missing } else { Found::Busy(e) },
            _ => Found::Damaged(e),
        },
        Err(e) => Found::Busy(e),
    }
}

/// Whether this error says that a file couldn't be read right now, and nothing about what is in it.
pub fn is_busy(e: &anyhow::Error) -> bool {
    // Text that isn't text is an io error too.
    io(e).is_some_and(|e| !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidData | ErrorKind::UnexpectedEof))
}
fn io(e: &anyhow::Error) -> Option<&std::io::Error> {
    e.chain().find_map(|e| e.downcast_ref())
}

/// Whether there is no such file or folder. Not if it is only out of reach.
pub fn is_missing(path: &Path) -> bool {
    matches!(fs::exists(path), Ok(false)) && has_drive(path)
}
/// Not a drive that is unplugged, or a NAS that is off.
fn has_drive(path: &Path) -> bool {
    std::path::absolute(path).is_ok_and(|p| p.ancestors().last().is_some_and(Path::is_dir))
}

/// For a file that has to be there. Where a missing one is fine, see [`look`].
pub fn read<T: serde::de::DeserializeOwned>(p: &Path) -> Result<T> {
    look(p).known()?.with_context(|| format!("There is no file {}", p.display()))
}
pub fn save(p: &Path, v: &impl Serialize) -> Result<()> {
    replace(p, &serde_json::to_vec_pretty(v)?, || Ok(()))
}
/// The same in the app's own folder, where nothing else tidies up.
pub fn save_ours(p: &Path, v: &impl Serialize) -> Result<()> {
    save(p, v)?;
    if let Some(folder) = p.parent() {
        clean(folder, false);
    }
    Ok(())
}
/// Writes a file whole or not at all. An error from `last_check`, asked when everything
/// but the last step is done, leaves the old file as it was.
pub fn replace(p: &Path, bytes: &[u8], last_check: impl FnOnce() -> Result<()>) -> Result<()> {
    let mut new = NewFile::beside(p)?;
    std::io::Write::write_all(&mut new, bytes)?;
    new.as_file_mut().sync_all()?;
    last_check()?;
    new.put(p)?;
    SAVES.fetch_add(1, Ordering::Relaxed);
    Ok(())
}
/// Goes up with everything this copy of the app saves here.
pub static SAVES: AtomicU64 = AtomicU64::new(0);
/// Removes what saves left in a folder with files of the app in it when they were cut off. They
/// hold what the file does: quotes, names, voiceprints. `now` also takes the newest ones.
pub fn clean(folder: &Path, now: bool) {
    let age = if now { Duration::ZERO } else { safe_file::ABANDONED };
    safe_file::clean(folder, age, safe_file::is_name_beside_ours);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::path::PathBuf;

    #[test]
    fn a_file_in_use_is_neither_missing_nor_damaged() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.json");
        assert!(matches!(glance::<Value>(&file), Found::Missing));
        assert!(matches!(glance::<Value>(&dir.path().join("no/folder/a.json")), Found::Missing));
        fs::write(&file, "\u{FEFF}[1]").unwrap();
        assert!(matches!(glance::<Vec<u8>>(&file), Found::Here(v) if v == [1]));
        fs::write(&file, "{").unwrap();
        assert!(matches!(look::<Value>(&file), Found::Damaged(_)));
        assert!(matches!(glance_project(&file), Found::Damaged(_)));
        fs::write(&file, b"\xFF\xFF").unwrap();
        assert!(matches!(glance_project(&file), Found::Damaged(_)), "not text");
        let held = fs::File::options().read(true).share_mode(0).open(&file).unwrap();
        assert!(matches!(glance::<Value>(&file), Found::Busy(_)));
        assert!(matches!(look::<Value>(&file), Found::Busy(_)));
        assert!(matches!(glance_project(&file), Found::Busy(_)));
        assert!(!is_missing(&file));
        drop(held);
        let away = ('D'..='Z').map(|d| PathBuf::from(format!("{d}:\\"))).find(|d| !d.is_dir()).unwrap().join("voices.json");
        assert!(matches!(glance::<Value>(&away), Found::Busy(_)), "an unplugged drive");
        assert!(!is_missing(&away) && is_missing(&dir.path().join("b.json")));
    }
}
