//! Saving a project that more than one copy may have open: Verbatim and an app built on it,
//! two windows of one of them, or two PCs with one folder. Nobody's saved work may be lost.
//!
//! A save locks the project, reads the file and puts together what changed on both sides
//! (see [`merge`](super::merge)). Versions before this one don't know the lock and save
//! whatever they have in memory. Their files lack the [`Saves`] mark, which gives them away.
use super::names::{self, Ids, VoiceId};
use crate::safe_file::{in_use, NewFile};
pub use crate::safe_file::insist;
use super::{backup_path, belongings, hash, merge, name_parts, next_version, Project, TranscriptRow};
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What a save did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    /// This copy is in the file, as it was.
    Written,
    /// Someone else changed the file and this copy had nothing new, so it took that over.
    Loaded,
    /// Both had changes, to different things. All of them are in this copy and in the file.
    Merged,
    /// Both changed the same thing. This copy went to a file of its own beside the other, see
    /// [`Project::other_version`].
    TwoVersions,
}

/// Which saves a file is made from: how many each copy did, the latest first. A file that lacks
/// a save was written by someone who never saw it. The list has only the latest copies, so
/// there is also the line of saves that the file is the end of.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Saves {
    copies: Vec<(u32, u32)>,
    line: Option<Line>,
}

/// Saves that were each made from the one before. A program that doesn't mark its saves ends it,
/// and the next save begins another.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Line {
    id: u32,
    saves: u32,
}

impl Saves {
    pub(super) fn of(json: &Value) -> Self {
        let one = |s: &str| {
            let (copy, count) = s.split_once(':')?;
            Some((u32::from_str_radix(copy, 16).ok()?, count.parse().ok()?))
        };
        let all = || json.get("saves").and_then(Value::as_str).unwrap_or_default().split(' ');
        let line = all().find_map(|s| one(s.strip_prefix(Self::LINE)?)).map(|(id, saves)| Line { id, saves });
        Self { copies: all().filter_map(one).take(Self::MOST).collect(), line }
    }

    const MOST: usize = 16;
    /// Versions before this one don't read what begins like that, and don't write it either.
    const LINE: &str = "line-";

    /// `other` is taken in, but the line goes on from this one.
    fn and(mut self, other: &Self) -> Self {
        for (copy, count) in &other.copies {
            match self.copies.iter_mut().find(|(c, _)| c == copy) {
                Some((_, mine)) => *mine = (*mine).max(*count),
                None => self.copies.push((*copy, *count)),
            }
        }
        self
    }

    fn with_one_more(mut self, copy: u32) -> Self {
        let at = self.copies.iter().position(|(c, _)| *c == copy);
        let count = at.map_or(0, |at| self.copies.remove(at).1);
        self.copies.insert(0, (copy, count.saturating_add(1)));
        self.copies.truncate(Self::MOST);
        let line = self.line.unwrap_or_else(|| Line { id: CopyId::new().0, saves: 0 });
        self.line = Some(Line { saves: line.saves.saturating_add(1), ..line });
        self
    }

    /// Whether the file with these saves was made from the one with `earlier`.
    fn follow(&self, earlier: &Self) -> bool {
        let Some((copy, count)) = earlier.copies.first() else { return true };
        if let Some((_, now)) = self.copies.iter().find(|(c, _)| c == copy) {
            return now >= count;
        }
        // So many others have saved since that the list has no room for it. An older file that
        // someone put back is of the same line, but behind.
        let ahead = self.line.zip(earlier.line).is_some_and(|(now, then)| now.id == then.id && now.saves > then.saves);
        let behind = |(copy, count): &(u32, u32)| self.copies.iter().any(|(c, n)| c == copy && n < count);
        ahead && self.copies.len() == Self::MOST && !earlier.copies.iter().any(behind)
    }

    pub(super) fn write(&self) -> String {
        let copies = self.copies.iter().map(|(copy, count)| format!("{copy:08x}:{count}"));
        copies.chain(self.line.map(|l| format!("{}{:08x}:{}", Self::LINE, l.id, l.saves))).collect::<Vec<_>>().join(" ")
    }
}

/// A clone may be saved as well, so it counts its own saves.
#[derive(Debug)]
struct CopyId(u32);

impl CopyId {
    fn new() -> Self {
        Self(uuid::Uuid::new_v4().as_fields().0)
    }
}

impl Clone for CopyId {
    fn clone(&self) -> Self {
        Self::new()
    }
}

/// A file as it was, and who its voices are, which it may not say itself.
#[derive(Debug, Clone)]
struct Seen {
    file: Arc<Vec<u8>>,
    voices: Ids,
}

impl Seen {
    fn parse(&self, path: &Path) -> Result<Project> {
        let mut project = Project::parse_project(path, std::str::from_utf8(&self.file)?)?;
        if self.voices.now.len() == project.names.len() {
            project.names.ids.clone_from(&self.voices);
        }
        Ok(project)
    }
}

/// What a copy knows about its file.
#[derive(Debug, Clone)]
pub struct Known {
    /// The file as this copy last read or wrote it.
    now: Seen,
    /// The file as this copy opened it.
    first: Seen,
    /// The last one from a program that doesn't mark its saves. Its next is made from this,
    /// whatever was saved in between.
    unmarked: Option<Seen>,
    /// Of `now`.
    file_saves: Saves,
    /// Everything this copy is made from.
    saves: Saves,
    id: CopyId,
}

impl Known {
    pub(super) fn new(file: Vec<u8>, saves: Saves, voices: &Ids) -> Self {
        let file = Seen { file: Arc::new(file), voices: voices.clone() };
        let unmarked = saves.copies.is_empty().then(|| file.clone());
        Self { now: file.clone(), first: file, unmarked, file_saves: saves.clone(), saves, id: CopyId::new() }
    }

    /// For a save in the background, which counts as one of this copy's own.
    fn same_copy(&self) -> Self {
        Self { id: CopyId(self.id.0), ..self.clone() }
    }

    /// The file as this copy last saw it.
    pub fn file(&self) -> Arc<Vec<u8>> {
        self.now.file.clone()
    }

    fn rename_voices(&mut self, to: &BTreeMap<VoiceId, VoiceId>) {
        [&mut self.now, &mut self.first].into_iter().chain(&mut self.unmarked).for_each(|seen| seen.voices.rename(to));
    }
}

impl Project {
    /// This copy as it is now, with `rows` for its lines, to be saved in the background with
    /// [`save_if_unchanged`](Self::save_if_unchanged). Until that is done and its
    /// [`known`](Self::known) is taken back, this copy must not be saved itself.
    pub(crate) fn snapshot(&mut self, rows: Vec<TranscriptRow>) -> Self {
        let own = std::mem::take(&mut self.rows);
        let copy = Self { rows, known: self.known.as_ref().map(Known::same_copy), ..self.clone() };
        self.rows = own;
        copy
    }

    /// Saves this copy unless someone else changed the file. Then it is `false`, and
    /// [`save`](Self::save) puts both together.
    pub(crate) fn save_if_unchanged(&mut self) -> Result<bool> {
        let path = self.path.clone().context("Project has no file path assigned")?;
        let _lock = Lock::take(&path)?;
        let now = read(&path)?;
        if now.as_ref().is_some_and(|now| !self.has_seen(now)) {
            return Ok(false);
        }
        let saves = self.next_saves();
        let json = self.to_json(&saves)?;
        if now.as_ref().is_some_and(|now| same_json(now, &json)) {
            return Ok(true);
        }
        let written = replace(&path, json.as_bytes(), Some(now.as_deref()))?;
        if written {
            self.saw(json.into_bytes(), saves, self.names.ids.clone());
        }
        Ok(written)
    }

    /// The first half of [`save`](Self::save), for a [`snapshot`](Self::snapshot) in the
    /// background: puts someone else's changes together with this copy's. The project's file
    /// stays as it is until this copy is saved.
    pub(crate) fn take_in_changes(&mut self) -> Result<Saved> {
        let path = self.path.clone().context("Project has no file path assigned")?;
        let Some(now) = read(&path)?.filter(|now| !self.has_seen(now)) else { return Ok(Saved::Written) };
        if let Some(did) = self.take_in(&path, &now)? {
            return Ok(did);
        }
        self.save_as_version_of(&path)?;
        self.other_version = Some(path);
        Ok(Saved::TwoVersions)
    }

    /// Whether nothing was changed between two states of one copy.
    pub(crate) fn is_as(&self, other: &Self) -> bool {
        self.rows == other.rows
            && self.names == other.names
            && self.names.ids == other.names.ids
            && self.title == other.title
            && self.expected_speakers == other.expected_speakers
            && self.model_name == other.model_name
            && self.language == other.language
            && self.recorded == other.recorded
            && self.duration_secs == other.duration_secs
            && self.audio_sources == other.audio_sources
    }

    /// Saves this copy, together with what someone else saved since.
    pub fn save(&mut self) -> Result<Saved> {
        self.save_with(false)
    }

    /// [`save`](Self::save) for a copy that surely has changes, which needn't be looked for.
    pub(crate) fn save_changes(&mut self) -> Result<Saved> {
        self.save_with(true)
    }

    fn save_with(&mut self, changed: bool) -> Result<Saved> {
        let path = self.path.clone().context("Project has no file path assigned")?;
        let _lock = Lock::take(&path)?;
        let mut did = Saved::Written;
        for _ in 0..50 {
            let now = read(&path)?;
            if let Some(now) = now.as_ref().filter(|now| !self.has_seen(now)) {
                match self.take_in(&path, now)? {
                    Some(new) if did == Saved::Written => did = new,
                    Some(_) => {}
                    None => {
                        self.save_beside(&path)?;
                        self.other_version = Some(path);
                        return Ok(Saved::TwoVersions);
                    }
                }
                if did == Saved::Loaded {
                    return Ok(did);
                }
            }
            let saves = self.next_saves();
            let json = self.to_json(&saves)?;
            let changed = did == Saved::Merged || changed && did == Saved::Written && now.as_ref().is_some_and(|now| self.has_seen(now));
            if let Some(now) = now.as_ref().filter(|now| !changed && same_json(now, &json)) {
                let file_saves = serde_json::from_slice(strip_mark(now)).map(|v| Saves::of(&v)).unwrap_or_default();
                self.saw(now.clone(), file_saves, self.names.ids.clone());
                return Ok(did);
            }
            // Someone without the lock may have been faster.
            if replace(&path, json.as_bytes(), Some(now.as_deref()))? {
                self.saw(json.into_bytes(), saves, self.names.ids.clone());
                return Ok(did);
            }
        }
        anyhow::bail!("Another program keeps changing the file")
    }

    /// Takes over what someone else saved. Only for a copy without changes of its own.
    pub fn refresh(&mut self) -> Result<Saved> {
        let path = self.path.clone().context("Project has no file path assigned")?;
        match read(&path)? {
            Some(now) if !self.has_seen(&now) => self.save(),
            _ => Ok(Saved::Written),
        }
    }

    /// Whether someone else changed the file since this copy last read or wrote it.
    pub fn changed_elsewhere(&self) -> bool {
        self.path.as_ref().and_then(|path| read(path).ok()?).is_some_and(|now| !self.has_seen(&now))
    }

    /// Saves a copy, whatever is there now.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        let _lock = Lock::take(path)?;
        let saves = self.known.as_ref().map(|k| k.saves.clone()).unwrap_or_default();
        let json = self.to_json(&saves.with_one_more(CopyId::new().0))?;
        if !read(path)?.is_some_and(|now| same_json(&now, &json)) {
            replace(path, json.as_bytes(), None)?;
        }
        Ok(())
    }

    /// Saves this copy as another version of a project, whose file stays as it is.
    pub(super) fn save_as_version_of(&mut self, path: &Path) -> Result<()> {
        let _lock = Lock::take(path)?;
        self.save_beside(path)
    }

    fn save_beside(&mut self, path: &Path) -> Result<()> {
        let saves = self.next_saves();
        let json = self.to_json(&saves)?;
        let mine = next_version(path);
        // First, so the project never goes on without them. The next save tries again.
        belongings::bring_along(path, &mine, false)?;
        replace(&mine, json.as_bytes(), None)?;
        self.path = Some(mine);
        self.known = Some(Known::new(json.into_bytes(), saves, &self.names.ids));
        Ok(())
    }

    /// After [`Saved::TwoVersions`]: this copy becomes the project again, and the other
    /// version gets the file of its own. Returns that file.
    pub fn swap_versions(&mut self) -> Result<PathBuf> {
        let (mine, path) = self.path.clone().zip(self.other_version.clone()).context("There is only one version")?;
        // Changes made to this copy's file in the meantime come along.
        self.save()?;
        anyhow::ensure!(self.path.as_ref() == Some(&mine), "Your version was changed somewhere else too");
        let _lock = Lock::take(&path)?;
        for _ in 0..50 {
            let theirs = read(&path)?.context("The other version was moved or deleted")?;
            let kept = next_version(&path);
            replace(&kept, &theirs, None)?;
            belongings::bring_along(&path, &kept, false)?;
            let their_saves = serde_json::from_slice(strip_mark(&theirs)).map(|v| Saves::of(&v)).unwrap_or_default();
            let saves = their_saves.and(&self.next_saves()).with_one_more(self.known.as_ref().map_or_else(|| CopyId::new().0, |k| k.id.0));
            let json = self.to_json(&saves)?;
            if !replace(&path, json.as_bytes(), Some(Some(&theirs)))? {
                belongings::drop_brought(&kept, &path);
                let _ = fs::remove_file(&kept);
                continue;
            }
            let own_file = self.known.as_ref().is_some_and(|k| read(&mine).is_ok_and(|now| now.as_ref() == Some(&k.now.file)));
            self.known = Some(Known::new(json.into_bytes(), saves, &self.names.ids));
            self.path = Some(path.clone());
            self.other_version = None;
            // The other version has its own, so nothing is lost.
            belongings::bring_along(&mine, &path, false).with_context(|| format!("Your version is the project now. What is beside “{}” stays there", mine.file_name().unwrap_or_default().to_string_lossy()))?;
            // What this copy's own file says is in the project now.
            if own_file {
                let _ = fs::remove_file(&mine);
                let _ = fs::remove_file(backup_path(&mine));
                belongings::drop_brought(&mine, &path);
            }
            return Ok(kept);
        }
        anyhow::bail!("Another program keeps changing the file")
    }

    fn has_seen(&self, file: &[u8]) -> bool {
        self.known.as_ref().is_some_and(|k| *k.now.file == file)
    }

    fn next_saves(&self) -> Saves {
        self.known.as_ref().map_or_else(|| Saves::default().with_one_more(CopyId::new().0), |k| k.saves.clone().with_one_more(k.id.0))
    }

    fn saw(&mut self, file: Vec<u8>, saves: Saves, voices: Ids) {
        match &mut self.known {
            Some(known) => {
                known.now = Seen { file: Arc::new(file), voices };
                known.saves = saves.clone().and(&known.saves);
                known.file_saves = saves;
                if known.file_saves.copies.is_empty() {
                    known.unmarked = Some(known.now.clone());
                }
            }
            None => self.known = Some(Known::new(file, saves, &voices)),
        }
    }

    /// Puts `file` and this copy together, in this copy. `None` if both changed the same thing.
    fn take_in(&mut self, path: &Path, file: &[u8]) -> Result<Option<Saved>> {
        let parse = |file: &[u8]| Project::parse_project(path, std::str::from_utf8(file)?);
        // Reading a long project takes a while, so all three are read at once.
        let last = self.known.as_ref().map(|known| known.now.clone());
        let (theirs, mine, last) = std::thread::scope(|s| {
            let theirs = s.spawn(|| parse(file));
            let last = last.map(|last| s.spawn(move || last.parse(path)));
            // The same way both others went: times are rounded and names filled in.
            let mine = self.to_json(&Saves::default()).and_then(|json| parse(json.as_bytes()));
            (theirs.join(), mine, last.map(std::thread::ScopedJoinHandle::join))
        });
        let stopped = |_| anyhow::anyhow!("Reading the project stopped unexpectedly");
        let Ok(mut theirs) = theirs.map_err(stopped)? else { return Ok(None) };
        let mut mine = mine?;
        let saves = theirs.known.as_ref().map(|k| k.saves.clone()).unwrap_or_default();
        let Some((known, last)) = self.known.clone().zip(last) else {
            // A new project never replaces another that is there already.
            if !merge::same_content(&mine, &theirs) {
                return Ok(None);
            }
            self.names = theirs.names;
            self.saw(file.to_vec(), saves, self.names.ids.clone());
            return Ok(Some(Saved::Written));
        };
        let mut last = last.map_err(stopped)??;
        let follows = saves.follow(&known.file_saves);
        let earlier = known.unmarked.as_ref().unwrap_or(&known.first);
        let mut base = if follows { last.clone() } else { earlier.parse(path)? };
        let had_ids = names::has_ids(&theirs.names);
        let Some(renamed) = names::recognize(&mut theirs, had_ids, [&mut base, &mut last, &mut mine]) else { return Ok(None) };
        let Some(merged) = merge::merge(&base, &mine, &theirs) else { return Ok(None) };
        if !follows && known.unmarked.is_none() {
            // Nobody knows what it was made from, so what looks like a change may be from
            // before the last ones.
            let (had, left) = (merge::said(&mine), merge::said(&merged));
            if !had.is_subset(&left) {
                let kept = next_version(path);
                belongings::bring_along(path, &kept, false)?;
                replace(&kept, self.to_json(&self.next_saves())?.as_bytes(), None)?;
                self.kept_version = Some(kept);
            }
        }
        if !renamed.is_empty() {
            self.names.ids.rename(&renamed);
            self.replaced.iter_mut().for_each(|(_, names)| names.ids.rename(&renamed));
            self.known.iter_mut().for_each(|known| known.rename_voices(&renamed));
        }
        let did = if merge::same_content(&merged, &theirs) { Saved::Loaded } else { Saved::Merged };
        if !merge::same_content(&merged, &mine) {
            if self.replaced.is_none() {
                self.replaced = Some((std::mem::take(&mut self.rows), self.names.clone()));
            }
            let ids = merged.names.ids.clone();
            *self = merge::with_content(self, merged);
            self.names.ids = ids;
        } else {
            self.names.ids = merged.names.ids;
        }
        self.saw(file.to_vec(), saves, std::mem::take(&mut theirs.names.ids));
        // Nobody has to wait until the memory of a long project is given back.
        let _ = std::thread::Builder::new().spawn(move || drop((base, last, mine, theirs)));
        Ok(Some(did))
    }
}

/// Text editors may put a byte order mark first.
pub(super) fn strip_mark(file: &[u8]) -> &[u8] {
    file.strip_prefix("\u{FEFF}".as_bytes()).unwrap_or(file)
}

/// Map ordering and pretty printing can differ across launches, and who saved it doesn't
/// matter. Neither do voice ids that every copy gives this file the same.
fn same_json(old: &[u8], new: &str) -> bool {
    let content = |json: &[u8]| {
        let mut json = serde_json::from_slice::<Value>(json).ok()?;
        if let Some(json) = json.as_object_mut() {
            json.remove("saves");
        }
        Some(json)
    };
    old == new.as_bytes()
        || content(old).zip(content(new.as_bytes())).is_some_and(|(old, mut new)| {
            if old.get("voices").is_none() && names::all_guessed(&new) {
                new.as_object_mut().into_iter().for_each(|new| { new.remove("voices"); new.remove("merged_voices"); });
            }
            old == new
        })
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match insist(|| fs::read(path)) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Replaces a file in one step and keeps the old one as the backup. With `expected`, only if
/// that is still what is there, else `false`.
#[allow(clippy::option_option)]
fn replace(path: &Path, content: &[u8], expected: Option<Option<&[u8]>>) -> Result<bool> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::metadata(path).is_ok_and(|m| m.permissions().readonly()) {
        anyhow::bail!("The file is read-only");
    }
    // Never overwrite another project's temporary file or rotate the backup
    // before the new contents have been written successfully.
    let mut new = NewFile::beside(path)?;
    new.write_all(content)?;
    new.as_file_mut().sync_all()?;
    if path.exists() {
        let backup = backup_path(path);
        allow_writing(&backup)?;
        insist(|| fs::copy(path, &backup))?;
    }
    if let Some(expected) = expected {
        if read(path)?.as_deref() != expected {
            return Ok(false);
        }
    }
    new.put(path)?;
    Ok(true)
}

/// Backups made of a read-only project were read-only too, and then stopped every save.
#[allow(clippy::permissions_set_readonly_false)]
fn allow_writing(backup: &Path) -> Result<()> {
    if let Ok(meta) = fs::metadata(backup) {
        if meta.permissions().readonly() {
            let mut permissions = meta.permissions();
            permissions.set_readonly(false);
            fs::set_permissions(backup, permissions)?;
        }
    }
    Ok(())
}

/// Held while saving a project, against another copy that saves at the same moment, also on
/// another PC. It is an open file beside the project that nobody else can open. Windows
/// removes it when it is closed, even if the app crashes.
pub struct Lock(#[allow(dead_code)] Option<fs::File>);

impl Lock {
    /// Also for what an app built on this one keeps beside a project. Waits up to 30 seconds,
    /// as a save to a slow drive can take several and others may be next, but not that long while
    /// the window stands still.
    /// Not while this thread holds it already, as in [`Project::save`].
    pub fn take(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // All versions of a project have one lock. Named like what a save leaves behind, so
        // that every version of the app knows what it is.
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let (stem, kind) = name_parts(&name);
        let key = format!("{stem}{kind}").to_lowercase();
        let lock = path.with_file_name(format!("save-{:016x}{:016x}.tmp", hash(key.as_bytes()), hash(format!("lock {key}").as_bytes())));
        let (start, patience) = (Instant::now(), patience(std::thread::current().name()));
        loop {
            match open_alone(&lock) {
                Ok(file) => return Ok(Self(Some(file))),
                // Someone has it. Or, if access is denied, it is just being removed. On a busy PC
                // that can meet one try after another, so only a folder that takes no file at all
                // counts as one without locks.
                Err(e) if in_use(&e) || e.kind() == ErrorKind::WouldBlock
                    || e.kind() == ErrorKind::PermissionDenied && (start.elapsed() < Duration::from_millis(500) || takes_files(path)) =>
                {
                    anyhow::ensure!(start.elapsed() < patience, "Another program is saving this project right now");
                }
                // Where no lock is possible, saving says itself whether it works.
                Err(_) => return Ok(Self(None)),
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn patience(thread: Option<&str>) -> Duration {
    Duration::from_secs(if thread == Some("main") { 5 } else { 30 })
}

fn takes_files(beside: &Path) -> bool {
    open_alone(&beside.with_file_name(format!("save-{}.tmp", uuid::Uuid::new_v4().simple()))).is_ok()
}

#[cfg(windows)]
fn open_alone(path: &Path) -> std::io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::GENERIC_WRITE;
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_FLAG_DELETE_ON_CLOSE};
    fs::OpenOptions::new().write(true).create(true).truncate(false)
        .access_mode(GENERIC_WRITE | DELETE).share_mode(0).custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(path)
}

#[cfg(not(windows))]
fn open_alone(path: &Path) -> std::io::Result<fs::File> {
    let file = fs::OpenOptions::new().write(true).create(true).truncate(false).open(path)?;
    file.try_lock().map_err(std::io::Error::from)?;
    Ok(file)
}
