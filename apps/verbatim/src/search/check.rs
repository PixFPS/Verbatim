//! Notices a damaged index. SQLite only sees some damage: a changed letter in a page of the
//! word list means a wrong count and no error. So after each change the index file gets a
//! fingerprint, in `index-<version>.check`, and opening the index compares it.
//!
//! Each change gives the index another `state`, a random number. A state other than the one
//! in there means that the last change was cut off, by a crash for example. What was written until
//! then is kept if SQLite finds nothing wrong with it: an index can take minutes to make.
use super::index_file;
use crate::own_file;
use anyhow::{Context, Result};
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    hash::{BuildHasher, Hasher},
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Serialize, Deserialize)]
struct Check {
    state: i64,
    /// `None` if the last change was finished, but someone was reading for so long that no
    /// fingerprint could be made. The next refresh does it.
    file: Option<u64>,
}

/// The index says something that can't be. Repaired like damage that SQLite notices.
#[derive(Debug)]
pub(super) struct Damage;

impl std::fmt::Display for Damage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The search index is damaged")
    }
}

impl std::error::Error for Damage {}

fn beside(data_dir: &Path, ending: &str) -> PathBuf {
    index_file(data_dir).with_extension(ending)
}

/// Held by every copy of the app that is changing the index.
pub(super) struct Changing(#[allow(dead_code)] fs::File);

impl Changing {
    pub fn new(data_dir: &Path) -> Result<Self> {
        let file = lock_file(data_dir)?;
        file.lock_shared()?;
        Ok(Self(file))
    }
}

/// Held while the fingerprint is made, and by what changes the file without a transaction.
pub(super) struct Sealing(#[allow(dead_code)] fs::File);

impl Sealing {
    pub fn new(data_dir: &Path) -> Result<Self> {
        let file = open_lock(data_dir, "seal")?;
        file.lock()?;
        Ok(Self(file))
    }
}

fn lock_file(data_dir: &Path) -> Result<fs::File> {
    open_lock(data_dir, "lock")
}

fn open_lock(data_dir: &Path, ending: &str) -> Result<fs::File> {
    let file = beside(data_dir, ending);
    fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&file).with_context(|| format!("Opening {}", file.display()))
}

pub(super) fn state(db: &Connection) -> Result<i64> {
    Ok(db.query_row("SELECT state FROM meta", [], |r| r.get(0))?)
}

/// Goes into every transaction that changes something.
pub(super) fn new_state(db: &Connection) -> Result<()> {
    let random = std::hash::RandomState::new().build_hasher().finish() as i64;
    db.prepare_cached("UPDATE meta SET state = ?1")?.execute([random])?;
    Ok(())
}

/// `None` if there is no fingerprint of the index as it is now.
fn compare(data_dir: &Path, db: &Connection) -> Result<Option<bool>> {
    for _ in 0..20 {
        let before = state(db)?;
        let Some(check) = read_check(data_dir)?.filter(|c| c.state == before) else { return Ok(None) };
        let Some(sealed) = check.file else { return Ok(Some(true)) };
        let file = fingerprint(&index_file(data_dir))?;
        // Otherwise another copy changed it just now.
        if state(db)? == before {
            return Ok(Some(file == sealed));
        }
    }
    Ok(None)
}

pub(super) fn is_sealed(data_dir: &Path, db: &Connection) -> Result<bool> {
    let now = state(db)?;
    Ok(read_check(data_dir)?.is_some_and(|c| c.state == now && c.file.is_some()))
}

/// Whether something other than this app changed the file since the last fingerprint.
pub(super) fn is_changed(data_dir: &Path, db: &Connection) -> Result<bool> {
    Ok(compare(data_dir, db)? == Some(false))
}

/// `false` if the index can't be trusted.
pub(super) fn is_whole(data_dir: &Path, db: &Connection) -> Result<bool> {
    if let Some(whole) = compare(data_dir, db)? {
        return Ok(whole);
    }
    // Another copy that is changing it has checked it before.
    let lock = lock_file(data_dir)?;
    if lock.try_lock().is_err() {
        return Ok(true);
    }
    // It may have finished in this moment.
    match compare(data_dir, db)? {
        Some(whole) => Ok(whole),
        // Cut off. The lock is still held, so nobody changes it meanwhile.
        None => match holds_together(db) {
            Err(e) if super::damaged(&e) => Ok(false),
            other => other,
        },
    }
}

/// Whether everything that can be checked without the projects is right.
fn holds_together(db: &Connection) -> Result<bool> {
    let found: String = db.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
    if found != "ok" {
        return Ok(false);
    }
    db.execute("INSERT INTO words(words) VALUES('integrity-check')", [])?;
    // Every project has its lines, and every line its words.
    let counts = "SELECT (SELECT count(*) FROM lines), (SELECT coalesce(sum(lines), 0) FROM projects), (SELECT count(*) FROM words_docsize)";
    let (lines, said, words): (i64, i64, i64) = db.query_row(counts, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(lines == said && lines == words)
}

/// After a change: moves everything into the index file and notes its fingerprint. If another
/// copy is reading all the time, only that the change was finished.
pub(super) fn seal(data_dir: &Path, db: &mut Connection) -> Result<()> {
    let _alone = Sealing::new(data_dir)?;
    let note = |check: &Check| -> Result<()> { Ok(crate::safe_file::write(&beside(data_dir, "check"), &serde_json::to_vec(check)?)?) };
    let mut wal = index_file(data_dir).into_os_string();
    wal.push("-wal");
    for _ in 0..25 {
        if empty_journal(db)? {
            // Keeps others from writing.
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let empty = match fs::metadata(&wal) {
                Ok(journal) => journal.len() == 0,
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            };
            if empty {
                let check = Check { state: state(&tx)?, file: Some(fingerprint(&index_file(data_dir))?) };
                if note(&check).is_ok() {
                    return Ok(());
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Without this, the next start would take it for a change that was cut off.
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = state(&tx)?;
    if read_check(data_dir)?.is_none_or(|c| c.state != now) {
        note(&Check { state: now, file: None })?;
    }
    Ok(())
}

/// Moves what was written into the index file, and empties the journal it was in.
///
/// Doesn't wait long for others: whoever calls this tries again, and someone may be reading for
/// minutes.
pub(super) fn empty_journal(db: &Connection) -> Result<bool> {
    db.busy_timeout(Duration::from_millis(100))?;
    let done = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0));
    db.busy_timeout(super::PATIENCE)?;
    match done {
        Ok(busy) => Ok(busy == 0),
        Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// `None` without a fingerprint. If the file is only in use, that is an error: the index would
/// count as damaged and be made anew.
fn read_check(data_dir: &Path) -> Result<Option<Check>> {
    match own_file::look(&beside(data_dir, "check")) {
        own_file::Found::Damaged(_) => Ok(None),
        other => other.known(),
    }
}

/// Not against forgery, only against accidents. Fast, because the index can be large.
fn fingerprint(file: &Path) -> Result<u64> {
    const PRIMES: [u64; 4] = [0x9e37_79b1_85eb_ca87, 0xc2b2_ae3d_27d4_eb4f, 0x1656_67b1_9e37_79f9, 0x85eb_ca77_c2b2_ae63];
    let mut file = fs::File::open(file)?;
    let mut lanes = PRIMES;
    let mut buffer = vec![0; 1 << 20];
    let mut len = 0;
    loop {
        // Full buffers but for the last, so the same bytes always go to the same lane.
        let mut filled = 0;
        while filled < buffer.len() {
            match file.read(&mut buffer[filled..])? {
                0 => break,
                n => filled += n,
            }
        }
        if filled == 0 {
            break;
        }
        len += filled as u64;
        buffer[filled..].fill(0);
        for block in buffer[..filled.next_multiple_of(32)].as_chunks::<32>().0 {
            for (i, lane) in lanes.iter_mut().enumerate() {
                let word = u64::from_le_bytes(block[i * 8..i * 8 + 8].try_into().unwrap());
                // Each step can be undone, so a single changed byte always changes the result.
                *lane = (*lane ^ word).wrapping_mul(PRIMES[i]).rotate_left(29);
            }
        }
    }
    Ok(lanes.iter().zip(PRIMES).fold(len, |all, (lane, prime)| (all ^ lane).wrapping_mul(prime).rotate_left(31)))
}
