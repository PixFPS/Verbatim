//! Search over everything said in saved projects.
//!
//! ```ignore
//! let index = search::Index::open(data_dir)?;
//! index.refresh(|_| true)?; // reads new and changed projects; slow the first time
//! for hit in index.query(&search::Query::new("Lijiang"))? {
//!     println!("{} {} {}", hit.project_title, hit.start, hit.text);
//! }
//! ```
//!
//! The index is a SQLite file, `search/index-<version>.sqlite`, in the folder all apps built on this
//! crate share ([`AppSpec::shared_data_dir`]). It only holds copies: deleting it costs
//! nothing but the time to read the projects again. Projects are never written. Any number
//! of apps, copies of them and command lines can use one index at the same time.
mod check;
#[cfg(test)]
mod corrections;
mod file;
mod packs;
mod query;
mod text;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_found;
#[cfg(test)]
mod tests_found2;
#[cfg(test)]
mod tests_found3;

pub use query::{ContextLine, Hit, Query, Results};

use crate::{recorded, spec::{AppSpec, CorrectedDates}};
use anyhow::{Context, Result, ensure};
use chrono::NaiveDateTime;
use packs::Synonyms;
use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc},
    time::{Duration, SystemTime},
};

/// Changes when the tables or the way words are cut change. A different index is rebuilt.
/// It is part of the file name, so apps of different versions each keep the index they can read.
const VERSION: i64 = 6;
/// An index of another version goes when no app has used it for so long.
const UNUSED: Duration = Duration::from_secs(60 * 86_400);
/// A line's id is its project's id and its position in the project.
const MAX_LINES: usize = 1 << 20;
use crate::voices::person;

/// How soon a speaker's next line has to follow to be read as one with the last.
const PAUSE_SECS: f64 = 6.0;
const SKIP_LINES: usize = 4;
/// How many folders deep projects are found.
pub const DEEPEST: usize = 16;

/// For how long a file can be written again without its time changing. FAT counts in 2 seconds.
const TICK: i64 = 3_000;
/// How long to wait for another copy that is writing.
const PATIENCE: Duration = Duration::from_secs(20);
const DAY: i64 = 86_400_000;

/// An id is never used again, as another copy of the app may still know it. `titled` is 0
/// when the title is only the name of the file. `since` is 0 when the size and time of the
/// file are proof enough that it didn't change, see `FoundFile::settle`. `date` is what the
/// clock showed in the time zone `zone` stands for.
///
/// `filled` is 0 until every project was read once. Before that, a search that finds nothing
/// may only be too early.
const TABLES: &str = "
    CREATE TABLE meta(state INTEGER NOT NULL, purge INTEGER NOT NULL, zone INTEGER NOT NULL, filled INTEGER NOT NULL);
    INSERT INTO meta VALUES(0, 0, 0, 0);
    CREATE TABLE projects(
        id INTEGER PRIMARY KEY AUTOINCREMENT, key TEXT NOT NULL UNIQUE, path TEXT NOT NULL,
        size INTEGER NOT NULL, modified INTEGER NOT NULL, since INTEGER NOT NULL, hash BLOB NOT NULL,
        title TEXT NOT NULL, titled INTEGER NOT NULL, date INTEGER, source TEXT, noted TEXT NOT NULL, correction TEXT NOT NULL,
        lines INTEGER NOT NULL,
        audio TEXT NOT NULL, problem TEXT);
    CREATE TABLE speakers(
        project INTEGER NOT NULL, speaker INTEGER NOT NULL, name TEXT NOT NULL,
        fold TEXT NOT NULL, lines INTEGER NOT NULL, PRIMARY KEY(project, speaker)) WITHOUT ROWID;
    CREATE TABLE lines(
        id INTEGER PRIMARY KEY, start REAL NOT NULL, end REAL NOT NULL,
        speaker INTEGER NOT NULL, source TEXT NOT NULL, next INTEGER, text TEXT NOT NULL);
    CREATE VIRTUAL TABLE words USING fts5(
        text, content='', contentless_delete=1, tokenize='ascii', prefix='2 3');";

pub struct Index {
    data_dir: PathBuf,
    /// How this app keeps the dates people corrected. An app without them leaves alone what
    /// another one put into the index.
    dates: Option<CorrectedDates>,
    reader: Mutex<Reader>,
    synonyms: Mutex<Arc<Synonyms>>,
    /// See [`unopened`](Self::unopened).
    unopened: Mutex<Vec<PathBuf>>,
    /// See [`used_by`]. `None` for an index that belongs to no app.
    marker: Option<PathBuf>,
}

struct Reader {
    db: Connection,
    vocabulary: Option<Arc<query::Vocabulary>>,
}

/// The folders to search besides the projects in the shared data folder.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folders {
    /// The data folders of apps that have one of their own, by the name of the app. Each app
    /// puts itself here. Its projects are searched, and its word packs used.
    pub apps: BTreeMap<String, PathBuf>,
    /// Folders someone added, with everything inside them.
    pub added: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    /// New and changed projects. Zero while looking for them.
    pub total: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refreshed {
    pub read: usize,
    pub moved: usize,
    pub removed: usize,
    /// Recording dates corrected, or corrections taken back, in projects that are otherwise the same.
    pub dated: usize,
    /// In use by another program just now. The next refresh tries them again.
    pub busy: usize,
    /// `false` when stopped early.
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectInfo {
    pub path: PathBuf,
    pub title: String,
    /// When it was recorded, in local time. `None` when nothing says.
    pub date: Option<NaiveDateTime>,
    pub date_source: Option<recorded::Source>,
    pub lines: usize,
    /// Why the file can't be read. Its last readable version, if any, stays searchable.
    pub problem: Option<String>,
}

fn index_file(data_dir: &Path) -> PathBuf {
    data_dir.join("search").join(format!("index-{VERSION}.sqlite"))
}

/// Its time says when this app last used an index of this version.
fn used_by(data_dir: &Path, app: &str) -> PathBuf {
    index_file(data_dir).with_extension(format!("used-by-{app}"))
}

fn age(file: &Path) -> Option<Duration> {
    // A time in the future is no age.
    Some(fs::metadata(file).ok()?.modified().ok()?.elapsed().unwrap_or_default())
}

fn note_use(marker: &Path) {
    if age(marker).is_none_or(|a| a > Duration::from_secs(86_400)) {
        // Without it, the worst is that another version makes this one read the projects again.
        let _ = fs::File::create(marker).and_then(|f| f.set_modified(SystemTime::now()));
    }
}

/// Deletes the indexes of versions this app no longer uses, unless another app does. They hold
/// what was said, also in projects that are deleted by now.
fn delete_unused(data_dir: &Path, app: &str) {
    let mut versions: BTreeMap<i64, Vec<(PathBuf, String)>> = BTreeMap::new();
    let folder = data_dir.join("search");
    for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some((version, ending)) = name.to_str().and_then(|n| n.strip_prefix("index-")?.split_once('.')) else { continue };
        if let Some(version) = version.parse().ok().filter(|v| *v != VERSION) {
            versions.entry(version).or_default().push((entry.path(), ending.to_string()));
        }
    }
    for (version, files) in versions {
        let users = files.iter().filter(|(_, ending)| ending.strip_prefix("used-by-").is_some_and(|by| by != app));
        if users.filter_map(|(file, _)| age(file)).any(|a| a < UNUSED) {
            let _ = fs::remove_file(folder.join(format!("index-{version}.used-by-{app}")));
            continue;
        }
        // The index goes first. If it is open somewhere it can't be deleted, and nothing else is.
        let index = folder.join(format!("index-{version}.sqlite"));
        if matches!(fs::remove_file(index), Err(e) if e.kind() != std::io::ErrorKind::NotFound) {
            continue;
        }
        for (file, _) in files {
            let _ = fs::remove_file(file);
        }
    }
}

impl Folders {
    /// Where the apps keep their projects, those of the shared data folder first.
    pub fn of_apps(&self, data_dir: &Path) -> Vec<PathBuf> {
        std::iter::once(data_dir).chain(self.apps.values().map(PathBuf::as_path)).map(|d| d.join("projects")).collect()
    }
}

/// Every folder with projects on this PC that the apps know of.
pub fn project_folders(data_dir: &Path) -> Result<Vec<PathBuf>> {
    let folders = read_folders(data_dir)?;
    Ok(folders.of_apps(data_dir).into_iter().chain(folders.added).collect())
}

pub fn folders_file(data_dir: &Path) -> PathBuf {
    data_dir.join("search").join("folders.json")
}

/// The list is all there is about added folders, so a second file has the same.
fn folders_copy(data_dir: &Path) -> PathBuf {
    folders_file(data_dir).with_extension("backup.json")
}

/// Fails when neither the list nor its copy can be read.
pub fn read_folders(data_dir: &Path) -> Result<Folders> {
    let read = |file: &Path| -> Result<Option<Folders>> { crate::own_file::look(file).known() };
    let file = folders_file(data_dir);
    let copy = || read(&folders_copy(data_dir)).ok().flatten();
    match read(&file) {
        Ok(Some(folders)) => Ok(folders),
        Ok(None) => Ok(copy().unwrap_or_default()),
        Err(e) => copy().ok_or(e).with_context(|| {
            format!("The list of folders to search is damaged: {}. Delete that file, then add your folders again.", file.display())
        }),
    }
}

/// Differs between time zones. What the clock showed is worked out from this PC's zone, so
/// after a move to another one all of it has to be worked out again.
fn zone() -> i64 {
    use chrono::{Local, Offset, TimeZone};
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    // Every ten days from 1990 to 2040, as the rules differ in summer time too.
    for n in 0..1830 {
        let at = 631_152_000 + n * 864_000;
        Local.timestamp_opt(at, 0).single().map(|t| t.offset().fix().local_minus_utc()).hash(&mut hash);
    }
    hash.finish() as i64
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Windows paths differ in case and slashes and still mean one file.
pub fn key(path: &Path) -> String {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.into());
    let key = path.to_string_lossy();
    if cfg!(windows) { key.replace('/', "\\").to_lowercase() } else { key.into_owned() }
}

#[cfg(test)]
thread_local! {
    /// What another copy of the app does while this thread is in the middle of a change.
    static MEANWHILE: std::cell::RefCell<Option<Box<dyn FnMut(&str)>>> = const { std::cell::RefCell::new(None) };
}

/// A place where a test can have another copy step in.
fn step(_name: &str) {
    #[cfg(test)]
    if let Some(mut act) = MEANWHILE.take() {
        act(_name);
        MEANWHILE.set(Some(act));
    }
}

fn damaged(error: &anyhow::Error) -> bool {
    use rusqlite::Error::{FromSqlConversionFailure, IntegralValueOutOfRange, InvalidColumnType, Utf8Error};
    error.is::<check::Damage>()
        || error.chain().filter_map(|e| e.downcast_ref::<rusqlite::Error>()).any(|e| {
            // With a damaged version in its header, SQLite only reads the file.
            matches!(e.sqlite_error_code(), Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase | ErrorCode::ReadOnly))
                // What was written there was of the right kind.
                || matches!(e, FromSqlConversionFailure(..) | IntegralValueOutOfRange(..) | InvalidColumnType(..) | Utf8Error(..))
                || ["no such table", "unsupported file format"].iter().any(|why| e.to_string().contains(why))
        })
}

fn connect(data_dir: &Path) -> Result<Connection> {
    let file = index_file(data_dir);
    fs::create_dir_all(file.parent().unwrap()).with_context(|| format!("Creating {}", file.display()))?;
    let mut db = Connection::open(&file)?;
    db.busy_timeout(PATIENCE)?;
    // Switching to WAL can fail right away when another copy does the same.
    let mut tries = 0;
    while let Err(e) = db.pragma_update(None, "journal_mode", "wal") {
        tries += 1;
        if tries > 50 || e.sqlite_error_code() != Some(ErrorCode::DatabaseBusy) {
            return Err(e.into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    db.pragma_update(None, "synchronous", "normal")?;
    db.pragma_update(None, "cache_size", -65536)?;
    // What is deleted is overwritten, not only left out.
    db.pragma_update(None, "secure_delete", true)?;
    if db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? != VERSION {
        let _changing = check::Changing::new(data_dir)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Another copy may have made the tables while this one waited.
        if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? != VERSION {
            clear(&tx)?;
        }
        tx.commit()?;
        tidy(data_dir, &mut db)?;
    }
    Ok(db)
}

fn clear(db: &Connection) -> Result<()> {
    db.execute_batch("DROP TABLE IF EXISTS words; DROP TABLE IF EXISTS lines; DROP TABLE IF EXISTS speakers; DROP TABLE IF EXISTS projects; DROP TABLE IF EXISTS meta;")?;
    db.execute_batch(TABLES)?;
    check::new_state(db)?;
    db.pragma_update(None, "user_version", VERSION)?;
    Ok(())
}

/// After [`clear`]: gives back the space, which in older versions still holds deleted words.
fn tidy(data_dir: &Path, db: &mut Connection) -> Result<()> {
    step("cleared");
    {
        // This changes the file, so nobody may make its fingerprint meanwhile, and one that
        // someone just made no longer counts.
        let _alone = check::Sealing::new(data_dir)?;
        check::new_state(db)?;
        match db.execute_batch("VACUUM") {
            Err(e) if e.sqlite_error_code() != Some(ErrorCode::DatabaseBusy) => return Err(e.into()),
            _ => {}
        }
    }
    step("tidied");
    check::seal(data_dir, db)
}

fn reader(data_dir: &Path) -> Result<Reader> {
    let db = connect(data_dir)?;
    db.execute_batch("CREATE VIRTUAL TABLE temp.vocabulary USING fts5vocab('main', 'words', 'row')")?;
    ensure!(check::is_whole(data_dir, &db)?, check::Damage);
    Ok(Reader { db, vocabulary: None })
}

/// An empty index in place of the one that is there, which nothing of this program may have open.
fn start_over(data_dir: &Path) -> Result<Reader> {
    // Another copy may have done it just now, and may hold the file for a moment.
    for _ in 0..25 {
        if delete_index(data_dir).is_ok() {
            return reader(data_dir);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Another copy has it open, so it can only be emptied.
    let emptied = (|| {
        let mut db = connect(data_dir)?;
        let _changing = check::Changing::new(data_dir)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        clear(&tx)?;
        tx.commit()?;
        tidy(data_dir, &mut db)?;
        let found: String = db.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
        ensure!(found == "ok", check::Damage);
        drop(db);
        reader(data_dir)
    })();
    emptied.context("The search index is damaged and another copy of the app is using it. Close the other copy and try again.")
}

fn delete_index(data_dir: &Path) -> std::io::Result<()> {
    let file = index_file(data_dir);
    // The index itself goes first: without it the others mean nothing.
    for suffix in ["", "-wal", "-shm"] {
        let mut path = file.clone().into_os_string();
        path.push(suffix);
        match fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

impl Index {
    /// Opens the index in the app's data folder, or starts an empty one. Doesn't read any
    /// project: see [`refresh`](Self::refresh). A damaged index is replaced.
    pub fn open(data_dir: &Path) -> Result<Self> {
        Self::open_with(data_dir, None)
    }

    /// The same for an app where people can correct the date of a recording.
    pub fn open_with(data_dir: &Path, dates: Option<CorrectedDates>) -> Result<Self> {
        // Stored paths must not depend on where this program was started.
        let data_dir = &std::path::absolute(data_dir)?;
        // Once more, as another copy may just have replaced a damaged one.
        let reader = match reader(data_dir).or_else(|e| if damaged(&e) { reader(data_dir) } else { Err(e) }) {
            Err(e) if damaged(&e) => start_over(data_dir)?,
            other => other?,
        };
        let index = Self { data_dir: data_dir.into(), dates, reader: Mutex::new(reader), synonyms: Default::default(), unopened: Default::default(), marker: None };
        index.load_synonyms();
        Ok(index)
    }

    /// Opens the index all apps share, and lists the app's own projects there. A copy with a
    /// data folder of its own keeps to that folder.
    pub fn open_app(app: &AppSpec) -> Result<Self> {
        let mut index = Self::open_with(&app.shared_data_dir(), app.corrected_dates)?;
        let marker = used_by(&index.data_dir, &app.slug());
        note_use(&marker);
        index.marker = Some(marker);
        delete_unused(&index.data_dir, &app.slug());
        // What saves left that were cut off.
        crate::own_file::clean(&index.data_dir.join("search"), false);
        let own = std::path::absolute(app.data_dir())?;
        if key(&own) != key(&index.data_dir) {
            index.set_app(app.name, Some(own))?;
        }
        Ok(index)
    }

    /// Every place the words were said, grouped by project.
    pub fn query(&self, query: &Query) -> Result<Vec<Hit>> {
        Ok(self.search(query)?.hits)
    }

    /// Like [`query`](Self::query), and says how complete the result is.
    pub fn search(&self, query: &Query) -> Result<Results> {
        if let (Some(from), Some(to)) = (query.from, query.to) {
            ensure!(from <= to, "The first day is after the last one.");
        }
        let synonyms = lock(&self.synonyms).clone();
        let search = || self.read(|r| Ok(Results { filling: !r.is_filled()?, ..r.search(query, &synonyms)? }));
        match search() {
            Err(e) if damaged(&e) => {
                self.reset()?;
                self.update(&mut |_| true)?;
                search()
            }
            other => other,
        }
    }

    /// Reads from one state of the index, whatever is written meanwhile.
    fn read<T>(&self, f: impl FnOnce(&mut Reader) -> Result<T>) -> Result<T> {
        let mut reader = lock(&self.reader);
        reader.db.execute_batch("BEGIN")?;
        let result = f(&mut reader);
        reader.db.execute_batch("ROLLBACK")?;
        result
    }

    /// Prepares the typo lookup. Optional, and worth doing after a refresh.
    pub fn warm(&self) -> Result<()> {
        self.read(Reader::warm)
    }

    /// Whether every project was read since the index was made, by this copy of the app or
    /// another. Before, it can be empty although there are projects.
    pub fn is_filled(&self) -> Result<bool> {
        self.read(|r| r.is_filled())
    }

    /// Another number after every change, by any copy of the app.
    pub(crate) fn state(&self) -> Result<i64> {
        self.read(|r| check::state(&r.db))
    }

    /// New or changed projects the last refresh couldn't open: in use, or without permission.
    pub fn unopened(&self) -> Vec<PathBuf> {
        lock(&self.unopened).clone()
    }

    /// Newest first.
    pub fn projects(&self) -> Result<Vec<ProjectInfo>> {
        self.read(|r| {
            let mut all = r.db.prepare_cached("SELECT path, title, date, source, lines, problem FROM projects ORDER BY date DESC NULLS LAST, id DESC")?;
            let rows = all.query_map([], |r| {
                Ok(ProjectInfo {
                    path: r.get::<_, String>(0)?.into(),
                    title: r.get(1)?,
                    date: r.get::<_, Option<i64>>(2)?.map(query::local_time),
                    date_source: r.get::<_, Option<String>>(3)?.and_then(|s| source(&s)),
                    lines: r.get::<_, i64>(4)? as usize,
                    problem: r.get(5)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Everyone with a name, whoever said most first.
    pub fn speakers(&self) -> Result<Vec<String>> {
        self.read(|r| {
            // Of several ways to write a name the one that is used for most lines, then the one
            // in the newest recording.
            let mut all = r.db.prepare_cached(
                "SELECT name, fold FROM (
                    SELECT s.name, s.fold, sum(sum(s.lines)) OVER (PARTITION BY s.fold) AS said,
                        row_number() OVER (PARTITION BY s.fold ORDER BY sum(s.lines) DESC, max(p.date) DESC NULLS LAST, s.name) AS place
                    FROM speakers s JOIN projects p ON p.id = s.project GROUP BY s.fold, s.name)
                 WHERE place = 1 ORDER BY said DESC, fold",
            )?;
            let names = all.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            let names: Vec<_> = names.collect::<rusqlite::Result<_>>()?;
            // "Voice 01" is someone else in every project.
            let nameless = |fold: &str| fold.strip_prefix("voice ").is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
            Ok(names.into_iter().filter(|n| !nameless(&n.1)).map(|n| n.0).collect())
        })
    }

    /// The audio files a project names, by track.
    pub fn audio_sources(&self, project: &Path) -> Result<BTreeMap<String, PathBuf>> {
        self.read(|r| {
            let audio: Option<String> = r.db.query_row("SELECT audio FROM projects WHERE key = ?1", [key(project)], |r| r.get(0)).optional()?;
            let names: BTreeMap<String, PathBuf> = audio.map(|a| serde_json::from_str(&a)).transpose()?.unwrap_or_default();
            // Projects name the files beside them. Older ones hold full paths, which stay as they are.
            let folder = project.parent().unwrap_or(Path::new(""));
            Ok(names.into_iter().map(|(track, file)| (track, folder.join(file))).collect())
        })
    }

    pub fn read_folders(&self) -> Result<Folders> {
        read_folders(&self.data_dir)
    }

    pub fn folders(&self) -> Folders {
        read_folders(&self.data_dir).unwrap_or_default()
    }

    /// Reads the list, changes it and saves it, while no other copy of the app does.
    fn change_folders(&self, change: impl FnOnce(&mut Folders)) -> Result<()> {
        let files = [folders_file(&self.data_dir), folders_copy(&self.data_dir)];
        let _held = crate::project::Lock::take(&files[0]).context("Saving the folders to search")?;
        let mut folders = read_folders(&self.data_dir)?;
        change(&mut folders);
        let raw = serde_json::to_vec_pretty(&folders)?;
        // Never both at once, so one of them is always whole.
        let mut changed = false;
        for file in files {
            // If it can't be read right now, writing it again does no harm.
            if fs::read(&file).is_ok_and(|now| now == raw) {
                continue;
            }
            crate::safe_file::write(&file, &raw).with_context(|| format!("Saving {}", file.display()))?;
            changed = true;
        }
        if changed {
            crate::own_file::clean(&self.data_dir.join("search"), false);
            self.load_synonyms();
        }
        Ok(())
    }

    /// Whether to search the projects of an app with a data folder of its own. Remembered.
    pub fn set_app(&self, name: &str, data_dir: Option<PathBuf>) -> Result<()> {
        self.change_folders(|folders| match data_dir {
            Some(dir) => { folders.apps.insert(name.into(), dir); }
            None => { folders.apps.remove(name); }
        })
    }

    /// Takes effect with the next [`refresh`](Self::refresh).
    pub fn add_folder(&self, folder: &Path) -> Result<()> {
        ensure!(folder.is_dir(), "{} is not a folder", folder.display());
        let folder = std::path::absolute(folder)?;
        self.change_folders(|folders| {
            if !folders.added.iter().any(|f| key(f) == key(&folder)) {
                folders.added.push(folder);
            }
        })
    }

    pub fn remove_folder(&self, folder: &Path) -> Result<()> {
        self.change_folders(|folders| folders.added.retain(|f| key(f) != key(folder)))
    }

    fn load_synonyms(&self) {
        let folders: Vec<_> = std::iter::once(self.data_dir.clone()).chain(self.folders().apps.into_values()).map(|d| d.join("wordpacks")).collect();
        let new = Arc::new(Synonyms::load(folders.iter().map(PathBuf::as_path)));
        *lock(&self.synonyms) = new;
    }

    /// Forgets everything. The next [`refresh`](Self::refresh) reads every project again.
    pub fn reset(&self) -> Result<()> {
        let mut reader = lock(&self.reader);
        // The file can only be deleted once it is closed.
        *reader = Reader { db: Connection::open_in_memory()?, vocabulary: None };
        *reader = start_over(&self.data_dir)?;
        Ok(())
    }

    /// Brings the index up to date with the project files. Unchanged files are not opened,
    /// so this is quick after the first time. Searching works meanwhile. Return `false`
    /// from `tell` to stop: what was read stays.
    pub fn refresh(&self, mut tell: impl FnMut(Progress) -> bool) -> Result<Refreshed> {
        self.load_synonyms();
        if let Some(marker) = &self.marker {
            note_use(marker);
        }
        match self.update(&mut tell) {
            Err(e) if damaged(&e) => {
                self.reset()?;
                self.update(&mut tell)
            }
            other => other,
        }
    }

    fn update(&self, tell: &mut dyn FnMut(Progress) -> bool) -> Result<Refreshed> {
        let folders = read_folders(&self.data_dir)?;
        let mut db = connect(&self.data_dir)?;
        let _changing = check::Changing::new(&self.data_dir)?;
        let before = db.total_changes();
        let done = self.write_changes(&mut db, folders, tell);
        let purge = |db: &Connection| -> Result<bool> { Ok(db.query_row("SELECT purge FROM meta", [], |r| r.get(0))?) };
        // Whoever stops wants to go. The next refresh does it.
        let stopped = done.as_ref().is_ok_and(|d| !d.complete);
        if !stopped && purge(&db)? {
            // Words are only marked as deleted until the parts they are in are written anew.
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute("INSERT INTO words(words) VALUES('optimize')", [])?;
            check::new_state(&tx)?;
            tx.commit()?;
            // Until it worked, the next refresh tries again.
            if (0..20).any(|_| check::empty_journal(&db).unwrap_or(false)) {
                step("before purged");
                // Every change needs a new state, or else the file no longer fits the fingerprint
                // another copy may have made of it by now, and the index counts as damaged.
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                tx.execute("UPDATE meta SET purge = 0", [])?;
                check::new_state(&tx)?;
                tx.commit()?;
            }
        }
        step("changed");
        if db.total_changes() != before || !check::is_sealed(&self.data_dir, &db)? {
            check::seal(&self.data_dir, &mut db)?;
        }
        done
    }

    fn write_changes(&self, db: &mut Connection, folders: Folders, tell: &mut dyn FnMut(Progress) -> bool) -> Result<Refreshed> {
        let mut done = Refreshed::default();
        let own = folders.of_apps(&self.data_dir);
        let roots: Vec<PathBuf> = own.iter().cloned().chain(folders.added).collect();
        let Some(mut scan) = Scan::run(&roots, &own, self.dates.as_ref(), &mut || tell(Progress::default())) else { return Ok(done) };

        let known: HashMap<String, Known> = db
            .prepare("SELECT key, id, size, modified, hash, path, correction, since FROM projects")?
            .query_map([], |r| {
                Ok((r.get(0)?, Known { id: r.get(1)?, size: r.get(2)?, modified: r.get(3)?, hash: r.get(4)?, path: r.get(5)?, correction: r.get(6)?, since: r.get(7)? }))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for (key, file) in &mut scan.files {
            file.settle(known.get(key));
        }
        let gone: Vec<(&String, &Known)> = known
            .iter()
            .filter(|(key, k)| !scan.files.contains_key(*key) && !scan.unknown(key, &roots) && crate::own_file::is_missing(Path::new(&k.path)))
            .chain(known.iter().filter(|(key, _)| !scan.files.contains_key(*key) && !within(key, &roots)))
            .collect();
        let changed: Vec<(&String, &FoundFile)> = scan
            .files
            .iter()
            // A new name only in upper and lower case has the same key.
            .filter(|(key, f)| known.get(*key).is_none_or(|k| !k.is_like(f) || k.since != 0 || k.path != f.path.to_string_lossy()))
            .collect();
        // A corrected date is kept beside the project, which stays as it was.
        let dates = self.dates.as_ref();
        let zone = zone();
        let moved_zone = db.query_row("SELECT zone FROM meta", [], |r| r.get::<_, i64>(0))? != zone;
        let dated: Vec<(i64, &FoundFile)> = scan.files.iter()
            .filter_map(|(key, f)| Some((known.get(key).filter(|k| moved_zone || f.correction.as_ref().is_some_and(|c| *c != k.correction))?.id, f)))
            .collect();
        if !(dated.is_empty() && changed.is_empty() && gone.is_empty()) {
            // What is damaged now would count as whole afterwards.
            ensure!(!check::is_changed(&self.data_dir, db)?, check::Damage);
        }
        if moved_zone || !dated.is_empty() {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if moved_zone {
                // Those that are out of reach are dated once they are back.
                tx.execute("UPDATE projects SET correction = '?'", [])?;
                tx.execute("UPDATE meta SET zone = ?1", [zone])?;
            }
            for (id, file) in dated {
                done.dated += usize::from(set_date(&tx, id, file, dates)?);
            }
            check::new_state(&tx)?;
            tx.commit()?;
        }
        // Newest first, so a first search during a long first read finds recent projects.
        let mut changed = changed;
        changed.sort_by_key(|(key, f)| (std::cmp::Reverse(f.modified), *key));
        // A project that moved is a file that is gone and one that is new, with the same contents.
        let moved: Mutex<HashMap<&[u8], i64>> = Mutex::new(gone.iter().filter(|(_, k)| !k.hash.is_empty()).map(|(_, k)| (k.hash.as_slice(), k.id)).collect());
        let mut kept: HashSet<i64> = HashSet::new();

        let mut unopened = vec![];
        let total = changed.len();
        if total > 0 && !tell(Progress { done: 0, total }) {
            return Ok(done);
        }
        let todo = Mutex::new(changed.iter());
        let stopped = std::thread::scope(|scope| -> Result<bool> {
            // Dropped on every way out, which ends the readers.
            let (send, receive) = mpsc::sync_channel::<(&String, &FoundFile, Read)>(16);
            let threads = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 4).min(total.max(1));
            for _ in 0..threads {
                let (send, todo, moved, known) = (send.clone(), &todo, &moved, &known);
                scope.spawn(move || {
                    loop {
                        let Some((key, file)) = lock(todo).next() else { return };
                        let read = read(file, known.get(*key), moved);
                        if send.send((key, file, read)).is_err() {
                            return;
                        }
                    }
                });
            }
            drop(send);
            let mut count = 0;
            let mut next = receive.recv().ok();
            while next.is_some() {
                // Short transactions, so another copy can write in between.
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let began = std::time::Instant::now();
                let mut go = true;
                while let Some((key, file, read)) = next.take() {
                    match read {
                        Read::Busy => {
                            unopened.push(file.path.clone());
                            done.busy += 1;
                        }
                        Read::Same(id, hash) => touch(&tx, id, key, file, &hash)?,
                        Read::Moved(id) => {
                            if relocate(&tx, id, key, file, dates)? {
                                kept.insert(id);
                                done.moved += 1;
                            } else {
                                done.busy += 1;
                            }
                        }
                        Read::Broken(problem) => note_problem(&tx, key, file, &problem, dates)?,
                        Read::New(project) => {
                            store(&tx, key, file, &project, dates)?;
                            done.read += 1;
                        }
                    }
                    count += 1;
                    go = tell(Progress { done: count, total });
                    if !go || began.elapsed() > Duration::from_millis(250) {
                        break;
                    }
                    next = receive.try_recv().ok();
                }
                check::new_state(&tx)?;
                tx.commit()?;
                if !go {
                    return Ok(true);
                }
                next = receive.recv().ok();
            }
            Ok(false)
        })?;
        if stopped {
            return Ok(done);
        }
        let gone: Vec<_> = gone.into_iter().filter(|(_, k)| !kept.contains(&k.id)).collect();
        for some in gone.chunks(20) {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for (key, k) in some {
                // Another copy may have found where it moved.
                if tx.execute("DELETE FROM projects WHERE id = ?1 AND key = ?2", params![k.id, key])? == 1 {
                    forget(&tx, k.id)?;
                    done.removed += 1;
                }
            }
            check::new_state(&tx)?;
            tx.commit()?;
        }
        if done.read > 50 {
            // One tidy index instead of the many small ones a large update leaves.
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute("INSERT INTO words(words, rank) VALUES('merge', 2000)", [])?;
            check::new_state(&tx)?;
            tx.commit()?;
        }
        if !db.query_row("SELECT filled FROM meta", [], |r| r.get::<_, bool>(0))? {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute("UPDATE meta SET filled = 1", [])?;
            check::new_state(&tx)?;
            tx.commit()?;
        }
        unopened.sort();
        *lock(&self.unopened) = unopened;
        done.complete = true;
        Ok(done)
    }
}

struct Known {
    id: i64,
    size: i64,
    modified: i64,
    since: i64,
    /// Empty for a file that was never readable.
    hash: Vec<u8>,
    path: String,
    correction: String,
}

impl Known {
    fn is_like(&self, file: &FoundFile) -> bool {
        self.size == file.size && self.modified == file.modified
    }
}

struct FoundFile {
    path: PathBuf,
    size: i64,
    modified: i64,
    /// When this PC first saw it with this size and time, in ms. 0 once that is long enough ago.
    since: i64,
    /// The file with a corrected date, or empty without one. `None` if this app has no such
    /// files, and so can't tell.
    correction: Option<String>,
}

impl FoundFile {
    /// Two saves of the same length in one tick of the clock look alike. So a file is read
    /// again at each refresh until it has looked the same for longer than a tick. That
    /// doesn't compare the file's time with this PC's clock, as a NAS has a clock of its own.
    /// Only a time more than a day ago is old whichever clock is wrong.
    ///
    /// Must run before the file is read. A program that sets the time of a file back after a
    /// change of the same length is noticed until then, not later.
    fn settle(&mut self, known: Option<&Known>) {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        let known = known.filter(|k| k.is_like(self));
        let since = known.map_or(now, |k| k.since);
        self.since = if since == 0 || self.modified / 1_000_000 < now - DAY || now - since > TICK { 0 } else { since.min(now) };
    }
}

#[derive(Default)]
struct Scan {
    files: BTreeMap<String, FoundFile>,
    /// Folders that couldn't be listed: a drive that is unplugged, or no access.
    /// Projects in them are not gone, just out of reach.
    unreadable: Vec<String>,
}

fn inside(key: &str, folder: &str) -> bool {
    key.strip_prefix(folder.trim_end_matches(['\\', '/'])).is_some_and(|rest| rest.starts_with(['\\', '/']))
}

fn within(key: &str, roots: &[PathBuf]) -> bool {
    roots.iter().any(|r| inside(key, &self::key(r)))
}

impl Scan {
    fn unknown(&self, key: &str, roots: &[PathBuf]) -> bool {
        !within(key, roots) || self.unreadable.iter().any(|u| inside(key, u))
    }

    /// `None` when told to stop. `own` are the folders of the apps: one of those that isn't
    /// there has no projects, while anything else may be on a drive that is away.
    fn run(roots: &[PathBuf], own: &[PathBuf], dates: Option<&CorrectedDates>, go: &mut dyn FnMut() -> bool) -> Option<Self> {
        let mut scan = Self::default();
        let mut seen = HashSet::new();
        let mut corrections: HashMap<String, String> = HashMap::new();
        let stamp = |meta: &fs::Metadata| {
            let time = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            (meta.len() as i64, time.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i64))
        };
        let mut folders: Vec<(PathBuf, usize)> = roots.iter().rev().map(|r| (r.clone(), 0)).collect();
        while let Some((folder, depth)) = folders.pop() {
            if !seen.insert(key(&folder)) {
                continue;
            }
            if !go() {
                return None;
            }
            let Ok(entries) = fs::read_dir(&folder) else {
                if !(own.contains(&folder) && crate::own_file::is_missing(&folder)) {
                    scan.unreadable.push(key(&folder));
                }
                continue;
            };
            let (mut has_project, mut has_leftovers) = (false, false);
            for entry in entries {
                let Ok(entry) = entry else {
                    scan.unreadable.push(key(&folder));
                    break;
                };
                // A link could lead back here, or to a slow network drive.
                let Ok(kind) = entry.file_type() else { continue };
                if kind.is_dir() && depth < DEEPEST {
                    folders.push((entry.path(), depth + 1));
                } else if kind.is_file() && entry.file_name().to_str().is_some_and(file::is_project) {
                    has_project = true;
                    let path = entry.path();
                    let Ok(meta) = entry.metadata() else { continue };
                    let (size, modified) = stamp(&meta);
                    scan.files.insert(key(&path), FoundFile { path, size, modified, since: 0, correction: dates.map(|_| String::new()) });
                } else if kind.is_file() && entry.file_name().to_str().is_some_and(|n| dates.is_some_and(|d| n.ends_with(d.suffix))) {
                    // Small and few, so they are compared by what they say.
                    let path = entry.path();
                    let text = fs::read(&path).map_or_else(|_| "!".into(), |raw| String::from_utf8_lossy(&raw).into_owned());
                    corrections.insert(key(&path), text);
                } else {
                    has_leftovers |= entry.file_name().to_str().is_some_and(crate::safe_file::is_name_beside_ours);
                }
            }
            if has_project && has_leftovers {
                // A save here was cut off, and its transcript or quotes stay until someone removes it.
                crate::own_file::clean(&folder, false);
            }
        }
        if let Some(dates) = dates.filter(|_| !corrections.is_empty()) {
            for file in scan.files.values_mut() {
                file.correction = Some(corrections.get(&key(&dates.file(&file.path))).cloned().unwrap_or_default());
            }
        }
        Some(scan)
    }
}

enum Read {
    /// Touched, not changed.
    Same(i64, Vec<u8>),
    Moved(i64),
    New(Box<Prepared>),
    Broken(String),
    Busy,
}

struct Prepared {
    hash: Vec<u8>,
    title: String,
    titled: bool,
    /// The project's own note of when it was recorded, as JSON.
    noted: String,
    audio: String,
    /// Name and number of lines.
    speakers: BTreeMap<usize, (String, usize)>,
    rows: Vec<file::Row>,
    /// For each row, the speaker's next one and the words to index.
    links: Vec<Option<usize>>,
    words: Vec<String>,
}

fn read(file: &FoundFile, known: Option<&Known>, moved: &Mutex<HashMap<&[u8], i64>>) -> Read {
    // Read in one go and close, so an app saving the project is never in the way for long.
    let raw = match fs::read(&file.path) {
        Ok(raw) => raw,
        Err(_) => return Read::Busy,
    };
    let hash = ring::digest::digest(&ring::digest::SHA256, &raw).as_ref().to_vec();
    if let Some(known) = known.filter(|k| k.hash == hash) {
        return Read::Same(known.id, hash);
    }
    if known.is_none() {
        if let Some(id) = lock(moved).remove(hash.as_slice()) {
            return Read::Moved(id);
        }
    }
    let saved = match file::Saved::parse(&raw) {
        Ok(saved) if saved.rows.len() < MAX_LINES => saved,
        Ok(_) => return Read::Broken("The project has too many lines".into()),
        Err(e) => return Read::Broken(format!("{e:#}")),
    };
    drop(raw);
    let title = saved.title.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(String::from);
    let titled = title.is_some();
    let title = title.unwrap_or_else(|| file::stem(&file.path));
    let mut speakers = BTreeMap::new();
    for row in &saved.rows {
        speakers.entry(row.speaker).or_insert_with(|| (saved.speaker(row.speaker), 0)).1 += 1;
    }
    let rows = saved.rows;
    let links: Vec<Option<usize>> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let next = rows.iter().enumerate().skip(i + 1).take(SKIP_LINES).find(|(_, r)| r.speaker == row.speaker);
            next.filter(|(_, r)| r.start - row.end <= PAUSE_SECS && r.start >= row.start).map(|(n, _)| n)
        })
        .collect();
    let folded: Vec<Vec<String>> = rows.iter().map(|r| text::words(&r.text)).collect();
    let words = (0..rows.len())
        .map(|i| {
            let mut all = folded[i].join(" ");
            let (mut left, mut at) = (query::TAIL_WORDS, i);
            while let Some(next) = links[at].filter(|_| left > 0) {
                for word in folded[next].iter().take(left) {
                    all.push(' ');
                    all += word;
                }
                left = left.saturating_sub(folded[next].len());
                at = next;
            }
            all
        })
        .collect();
    let noted = saved.recorded.as_ref().and_then(|r| serde_json::to_string(r).ok()).unwrap_or_default();
    let audio = serde_json::to_string(&saved.audio_sources).unwrap_or_default();
    Read::New(Box::new(Prepared { hash, title, titled, noted, audio, speakers, rows, links, words }))
}

fn source(name: &str) -> Option<recorded::Source> {
    serde_json::from_value(name.into()).ok()
}

/// Works out when a project was recorded. `false` if that is what the index already had.
fn set_date(db: &Connection, id: i64, file: &FoundFile, dates: Option<&CorrectedDates>) -> Result<bool> {
    type Old = (String, String, Option<i64>, Option<String>);
    let row: Option<Old> = db
        .prepare_cached("SELECT title, noted, date, source FROM projects WHERE id = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()?;
    // Another copy of the app may have removed it.
    let Some((title, noted, old, old_source)) = row else { return Ok(false) };
    let corrected = dates.and_then(|dates| (dates.read)(&dates.file(&file.path)));
    if dates.is_none() && old_source.as_deref().and_then(source) == Some(recorded::Source::Corrected) {
        // An app that knows such dates put it there, and looks after it.
        return Ok(false);
    }
    // A correction that can't be read just now is tried again next time.
    let correction = file.correction.as_deref().map(|c| if corrected.is_some() == c.is_empty() { "?" } else { c });
    let found = corrected.map(|at| recorded::When { at, source: recorded::Source::Corrected })
        .or_else(|| recorded::when(&file.path, &title, serde_json::from_str(&noted).ok().as_ref()));
    let date = found.as_ref().map(|d| d.local().and_utc().timestamp());
    let source = found.and_then(|d| Some(serde_json::to_value(d.source).ok()?.as_str()?.to_string()));
    db.prepare_cached("UPDATE projects SET date = ?2, source = ?3, correction = coalesce(?4, correction) WHERE id = ?1")?
        .execute(params![id, date, source, correction])?;
    Ok((date, source) != (old, old_source))
}

/// Does nothing when another copy of the app has stored other contents meanwhile.
fn touch(db: &Connection, id: i64, key: &str, file: &FoundFile, hash: &[u8]) -> Result<()> {
    db.prepare_cached("UPDATE projects SET size = ?2, modified = ?3, since = ?5, path = ?7, title = iif(titled, title, ?8), problem = NULL WHERE id = ?1 AND key = ?4 AND hash = ?6")?
        .execute(params![id, file.size, file.modified, key, file.since, hash, file.path.to_string_lossy(), file::stem(&file.path)])?;
    Ok(())
}

fn id_of(db: &Connection, key: &str) -> Result<Option<i64>> {
    Ok(db.prepare_cached("SELECT id FROM projects WHERE key = ?1")?.query_row([key], |r| r.get(0)).optional()?)
}

/// `false` when another copy of the app got there first.
fn relocate(db: &Connection, id: i64, key: &str, file: &FoundFile, dates: Option<&CorrectedDates>) -> Result<bool> {
    if id_of(db, key)?.is_some() {
        return Ok(false);
    }
    let changed = db.execute(
        "UPDATE projects SET key = ?2, path = ?3, size = ?4, modified = ?5, title = iif(titled, title, ?6), since = ?7, problem = NULL WHERE id = ?1",
        params![id, key, file.path.to_string_lossy(), file.size, file.modified, file::stem(&file.path), file.since],
    )?;
    if changed == 0 {
        return Ok(false);
    }
    // Its folder or file name may be what tells the date.
    set_date(db, id, file, dates)?;
    Ok(true)
}

fn note_problem(db: &Connection, key: &str, file: &FoundFile, problem: &str, dates: Option<&CorrectedDates>) -> Result<()> {
    db.execute(
        "INSERT INTO projects(key, path, size, modified, hash, title, titled, noted, correction, lines, audio, problem, since)
         VALUES(?1, ?2, ?3, ?4, x'', ?5, 0, '', '', 0, '{}', ?6, ?7)
         ON CONFLICT(key) DO UPDATE SET path = ?2, title = iif(titled, title, ?5), size = ?3, modified = ?4, problem = ?6, since = ?7",
        params![key, file.path.to_string_lossy(), file.size, file.modified, file::stem(&file.path), problem, file.since],
    )?;
    if let Some(id) = id_of(db, key)? {
        set_date(db, id, file, dates)?;
    }
    Ok(())
}

/// Removes a project's lines, not the project.
fn forget(db: &Connection, id: i64) -> Result<()> {
    let (first, end) = (id << 20, (id + 1) << 20);
    let ids: Vec<i64> = db
        .prepare_cached("SELECT id FROM lines WHERE id >= ?1 AND id < ?2")?
        .query_map([first, end], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if !ids.is_empty() {
        db.execute("UPDATE meta SET purge = 1", [])?;
    }
    let mut delete = db.prepare_cached("DELETE FROM words WHERE rowid = ?1")?;
    for line in ids {
        delete.execute([line])?;
    }
    db.prepare_cached("DELETE FROM lines WHERE id >= ?1 AND id < ?2")?.execute([first, end])?;
    db.prepare_cached("DELETE FROM speakers WHERE project = ?1")?.execute([id])?;
    Ok(())
}

fn store(db: &Connection, key: &str, file: &FoundFile, p: &Prepared, dates: Option<&CorrectedDates>) -> Result<()> {
    let old: Option<(i64, Vec<u8>)> = db
        .prepare_cached("SELECT id, hash FROM projects WHERE key = ?1")?
        .query_row([key], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if let Some((id, hash)) = old {
        if hash == p.hash {
            // Another copy of the app has just read it.
            return touch(db, id, key, file, &hash);
        }
        forget(db, id)?;
    }
    let id: i64 = db
        .prepare_cached(
            "INSERT INTO projects(key, path, size, modified, hash, title, titled, noted, correction, lines, audio, problem, since)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?10, ?7, '', ?8, ?9, NULL, ?11)
             ON CONFLICT(key) DO UPDATE SET path = ?2, size = ?3, modified = ?4, hash = ?5, title = ?6, titled = ?10, noted = ?7, lines = ?8, audio = ?9, problem = NULL, since = ?11
             RETURNING id",
        )?
        .query_row(
            params![key, file.path.to_string_lossy(), file.size, file.modified, p.hash, p.title, p.noted, p.rows.len() as i64, p.audio, p.titled, file.since],
            |r| r.get(0),
        )?;
    set_date(db, id, file, dates)?;
    let mut speaker = db.prepare_cached("INSERT INTO speakers(project, speaker, name, fold, lines) VALUES(?1, ?2, ?3, ?4, ?5)")?;
    for (index, (name, lines)) in &p.speakers {
        speaker.execute(params![id, *index as i64, name, person(name), *lines as i64])?;
    }
    let mut line = db.prepare_cached("INSERT INTO lines(id, start, end, speaker, source, next, text) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)")?;
    let mut words = db.prepare_cached("INSERT INTO words(rowid, text) VALUES(?1, ?2)")?;
    for (i, row) in p.rows.iter().enumerate() {
        let at = id << 20 | i as i64;
        line.execute(params![at, row.start, row.end, row.speaker as i64, row.source, p.links[i].map(|n| n as i64), row.text])?;
        words.execute(params![at, p.words[i]])?;
    }
    Ok(())
}
