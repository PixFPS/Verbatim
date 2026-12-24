//! Keeps a live recording on disk while it runs, so a crash, power loss or closed
//! window loses a second or two instead of everything.
//!
//! Each recording has its own folder, `recordings\<uuid>\`:
//! - `audio.wav`: a 44-byte header, then 16 kHz mono 16-bit samples, only ever appended.
//!   Recovery ignores the header and trusts the file length, so the file can end anywhere.
//!   The header's lengths are refreshed on every sync for other players.
//! - `recording.json`: title, start time and, after Stop & Transcribe, the job's audio file.
//! - `active.lock`: locked while a process uses the recording. Windows releases it when
//!   the process ends, however it ends.
//!
//! A writer thread copies new samples out of the recorder's memory. The audio callback
//! never touches the disk, and a disk problem never touches the recording: everything
//! stays in memory until Stop, so the writer can also catch up after an error.
use super::{MAX_WAV_SAMPLES, TARGET_SAMPLE_RATE};
use crate::safe_file::insist;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const HEADER_LEN: u64 = 44;
/// Samples reach Windows this often, which is enough to survive a crash of the app.
const WRITE_EVERY: Duration = Duration::from_millis(250);
/// Samples reach the drive itself this often, which is enough to survive power loss.
const SYNC_EVERY: Duration = Duration::from_secs(1);
const RETRY_AFTER: Duration = Duration::from_secs(3);
/// Longest wait for a stuck drive when a recording stops.
const FINISH_WAIT: Duration = Duration::from_secs(10);
/// Half a second. Anything shorter is not worth transcribing or recovering.
pub const MIN_SAMPLES: usize = TARGET_SAMPLE_RATE as usize / 2;

pub fn recordings_dir() -> PathBuf {
    crate::models::app_data_dir().join("recordings")
}

pub fn audio_path(dir: &Path) -> PathBuf {
    dir.join("audio.wav")
}

fn info_path(dir: &Path) -> PathBuf {
    dir.join("recording.json")
}

fn lock_path(dir: &Path) -> PathBuf {
    dir.join("active.lock")
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Info {
    version: u32,
    title: String,
    started_at: Option<DateTime<Utc>>,
    /// The audio file of the job that transcribes this recording.
    job_source: Option<String>,
}

impl Info {
    fn load(dir: &Path) -> Option<Self> {
        serde_json::from_slice(&fs::read(info_path(dir)).ok()?).ok()
    }

    fn save(&self, dir: &Path) -> io::Result<()> {
        crate::safe_file::write(&info_path(dir), &serde_json::to_vec_pretty(self)?)
    }
}

/// Locks a recording for this process, or returns `None` if someone else has it.
fn try_lock(dir: &Path) -> io::Result<Option<File>> {
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(lock_path(dir))?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => return Err(e),
        }
        // Someone who only looks at it shares it, for a moment that is longer on a busy PC.
        let only_looked_at = file.try_lock_shared().is_ok();
        if only_looked_at {
            file.unlock()?;
        }
        if started.elapsed() >= Duration::from_millis(if only_looked_at { 3000 } else { 100 }) {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn is_in_use(dir: &Path) -> bool {
    // Never creates the lock file: looking must not change anything. Several can look at once.
    OpenOptions::new().write(true).open(lock_path(dir))
        .is_ok_and(|f| matches!(f.try_lock_shared(), Err(TryLockError::WouldBlock)))
}

fn wav_header(samples: u64) -> [u8; HEADER_LEN as usize] {
    // Past 37 hours, other players see the part that a WAV file can describe.
    let data = samples.min(MAX_WAV_SAMPLES as u64) as u32 * 2;
    let mut h = [0u8; HEADER_LEN as usize];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&data.saturating_add(36).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    h[24..28].copy_from_slice(&TARGET_SAMPLE_RATE.to_le_bytes());
    h[28..32].copy_from_slice(&(TARGET_SAMPLE_RATE * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

fn sample_count(dir: &Path) -> u64 {
    fs::metadata(audio_path(dir)).map_or(0, |m| m.len().saturating_sub(HEADER_LEN) / 2)
}

/// A recording on disk that this process holds.
pub struct RecordingFile {
    pub dir: PathBuf,
    /// Every sample was written and synced.
    pub complete: bool,
    lock: Arc<Mutex<Option<File>>>,
}

impl RecordingFile {
    /// Takes over an unfinished recording.
    pub fn claim(dir: &Path) -> Result<Self> {
        let lock = try_lock(dir)?.context("This recording is in use")?;
        Ok(Self { dir: dir.to_path_buf(), complete: true, lock: Arc::new(Mutex::new(Some(lock))) })
    }

    /// Everything readable, whatever state the file was left in.
    pub fn read_samples(&self) -> Result<Vec<f32>> {
        let mut file = File::open(audio_path(&self.dir))?;
        file.seek(SeekFrom::Start(HEADER_LEN))?;
        let mut samples = Vec::new();
        samples.try_reserve_exact(sample_count(&self.dir) as usize).context("Not enough memory for a recording this long")?;
        let mut file = io::BufReader::with_capacity(1 << 16, file);
        let mut pair = [0u8; 2];
        loop {
            match file.read_exact(&mut pair) {
                // The inverse of how samples are written, so nothing changes on the way.
                Ok(()) => samples.push(i16::from_le_bytes(pair) as f32 / 32767.0),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) if samples.is_empty() => return Err(e.into()),
                Err(e) => {
                    // A damaged drive. Clean-up keeps the file, because the project is shorter.
                    tracing::warn!("Recording is only partly readable: {e}");
                    break;
                }
            }
        }
        Ok(samples)
    }

    /// Notes which job transcribes this, so clean-up also works after a restart.
    pub fn set_job_source(&self, source: &str) -> io::Result<()> {
        let mut info = Info::load(&self.dir).unwrap_or_default();
        info.job_source = Some(source.to_string());
        info.save(&self.dir)
    }

    /// The user doesn't want it: to the Recycle Bin, or gone if there is nothing in it.
    pub fn discard(self) -> Result<()> {
        let dir = self.release();
        if !dir.exists() {
            return Ok(());
        }
        if sample_count(&dir) < MIN_SAMPLES as u64 {
            return Ok(remove_files(&dir)?);
        }
        crate::project::move_to_recycle_bin(&dir)
    }

    /// Deletes it for good.
    pub fn delete(self) -> Result<()> {
        Ok(remove_files(&self.release())?)
    }

    fn release(self) -> PathBuf {
        *self.lock.lock() = None;
        self.dir
    }
}

/// Writes a recording that is only in memory to a folder of its own, for the next start to
/// offer. `partial` is what the writer got to disk, and goes once this is complete. When it
/// can't be written, everything stays as it was.
pub fn store(root: &Path, title: &str, samples: &[f32], partial: &mut Option<RecordingFile>) -> io::Result<RecordingFile> {
    let dir = root.join(uuid::Uuid::new_v4().to_string());
    let old = partial.as_ref().and_then(|p| Info::load(&p.dir)).unwrap_or_default();
    let length = chrono::Duration::seconds((samples.len() / TARGET_SAMPLE_RATE as usize) as i64);
    let info = Info {
        version: 1,
        title: title.to_string(),
        started_at: old.started_at.or_else(|| Some(Utc::now() - length)),
        job_source: old.job_source,
    };
    fs::create_dir_all(&dir)?;
    let mut lock = None;
    let written = (|| {
        lock = try_lock(&dir)?;
        let mut file = File::create_new(audio_path(&dir))?;
        file.write_all(&wav_header(samples.len() as u64))?;
        for second in samples.chunks(TARGET_SAMPLE_RATE as usize) {
            file.write_all(&encode(second))?;
        }
        file.sync_all()?;
        info.save(&dir)
    })();
    if let Err(e) = written {
        drop(lock);
        let _ = remove_files(&dir);
        return Err(e);
    }
    if let Some(partial) = partial.take() {
        let _ = remove_files(&partial.release());
    }
    Ok(RecordingFile { dir, complete: true, lock: Arc::new(Mutex::new(lock)) })
}

/// Cuts a recording that is too long for one WAV file into several. All or none are stored.
pub fn store_parts(root: &Path, title: &str, samples: &[f32], longest: usize) -> io::Result<Vec<(String, RecordingFile)>> {
    let mut parts = Vec::new();
    for (n, part) in samples.chunks(longest).enumerate() {
        let title = format!("{title} (part {})", n + 1);
        match store(root, &title, part, &mut None) {
            Ok(file) => parts.push((title, file)),
            Err(e) => {
                parts.into_iter().for_each(|(_, file): (_, RecordingFile)| { let _ = file.delete(); });
                return Err(e);
            }
        }
    }
    Ok(parts)
}

/// The same rounding as `write_wav_16k`, which saves the finished job's audio.
fn encode(samples: &[f32]) -> Vec<u8> {
    samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes()).collect()
}

/// Deletes only what the writer created. Anything else keeps the folder in place.
fn remove_files(dir: &Path) -> io::Result<()> {
    crate::safe_file::clean(dir, std::time::Duration::ZERO, crate::safe_file::is_name);
    for path in [audio_path(dir), info_path(dir), dir.join("recording.json.part"), lock_path(dir)] {
        match insist(|| fs::remove_file(&path)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    fs::remove_dir(dir)
}

/// Deletes a recording once the project has its own complete copy on the drive.
/// Returns false, and deletes nothing, while that is not certain.
fn remove_if_stored(dir: &Path, project_file: &Path) -> Result<bool> {
    if is_in_use(dir) || !stores_all(project_file, sample_count(dir))? {
        return Ok(false);
    }
    remove_files(dir)?;
    Ok(true)
}

/// The same for the copy that was saved for the job itself.
fn remove_job_audio(job_source: &str, projects_root: &Path, project_file: &Path) -> Result<()> {
    let Some(dir) = crate::project::recording_folder(job_source, projects_root) else { return Ok(()) };
    let samples = insist(|| fs::metadata(job_source))?.len().saturating_sub(HEADER_LEN) / 2;
    if stores_all(project_file, samples)? {
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            insist(|| fs::remove_file(&path))?;
        }
        fs::remove_dir(dir)?;
    }
    Ok(())
}

/// Whether the project's own audio is safely on the drive and has at least `samples`.
fn stores_all(project_file: &Path, samples: u64) -> Result<bool> {
    let copy = project_file.with_file_name("audio.wav");
    if !project_file.is_file() || !copy.is_file() {
        return Ok(false);
    }
    let reader = hound::WavReader::new(io::BufReader::new(insist(|| File::open(&copy))?))?;
    let (spec, frames) = (reader.spec(), u64::from(reader.duration()));
    drop(reader);
    let whole = spec.channels == 1
        && spec.sample_rate == TARGET_SAMPLE_RATE
        && spec.bits_per_sample == 16
        && frames >= samples
        && insist(|| fs::metadata(&copy))?.len() >= HEADER_LEN + frames * 2;
    if !whole {
        return Ok(false);
    }
    for path in [copy.as_path(), project_file] {
        insist(|| OpenOptions::new().write(true).open(path))?.sync_all()?;
    }
    Ok(true)
}

/// The recordings waiting for this job.
pub fn folders_of_job(root: &Path, job_source: &str) -> Vec<PathBuf> {
    let mut dirs = recording_dirs(root);
    dirs.retain(|dir| Info::load(dir).is_some_and(|i| i.job_source.as_deref() == Some(job_source)));
    dirs
}

/// Runs after a job finishes. `held` is the recording this process kept for the job;
/// one retried after a restart is found by the job's audio file instead.
pub fn clean_up_finished(root: &Path, job_source: &str, project_file: &Path, held: Option<RecordingFile>) {
    // This one first: at the next start, a recording left below leads here again.
    if let Err(e) = remove_job_audio(job_source, &crate::models::projects_dir(), project_file) {
        tracing::warn!("Kept the audio of a finished job: {e}");
    }
    let mut dirs: Vec<PathBuf> = held.map(RecordingFile::release).into_iter().collect();
    for dir in folders_of_job(root, job_source) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    for dir in dirs.iter().filter(|d| d.exists()) {
        match remove_if_stored(dir, project_file) {
            Ok(true) => {}
            Ok(false) => tracing::warn!("Kept a recording: its project has no complete copy"),
            Err(e) => tracing::warn!("Kept a recording: {e}"),
        }
    }
}

/// An unfinished recording the user can recover.
#[derive(Debug, Clone, PartialEq)]
pub struct Unfinished {
    pub dir: PathBuf,
    pub title: String,
    pub started_at: Option<DateTime<Utc>>,
    pub duration_secs: f64,
    pub job_source: Option<String>,
}

fn recording_dirs(root: &Path) -> Vec<PathBuf> {
    fs::read_dir(root).into_iter().flatten().flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| e.file_name().to_str().is_some_and(|n| uuid::Uuid::parse_str(n).is_ok()))
        .map(|e| e.path())
        .collect()
}

/// Recordings no process is using, newest first. Unreadable and tiny ones are left alone.
pub fn find_unfinished(root: &Path) -> Vec<Unfinished> {
    let mut found: Vec<Unfinished> = recording_dirs(root).into_iter()
        .filter(|dir| sample_count(dir) >= MIN_SAMPLES as u64 && !is_in_use(dir))
        .map(|dir| {
            // The audio is still good when the details are damaged.
            let info = Info::load(&dir).unwrap_or_default();
            let created = || fs::metadata(audio_path(&dir)).ok()?.created().ok().map(DateTime::from);
            Unfinished {
                started_at: info.started_at.or_else(created),
                title: if info.title.trim().is_empty() { "Recording".into() } else { info.title.trim().into() },
                duration_secs: sample_count(&dir) as f64 / TARGET_SAMPLE_RATE as f64,
                job_source: info.job_source,
                dir,
            }
        })
        .collect();
    found.sort_by_key(|r| std::cmp::Reverse(r.started_at));
    found
}

/// Makes the header match the file, so ordinary players and `hound` read all of it.
pub fn repair_header(dir: &Path) -> io::Result<()> {
    OpenOptions::new().write(true).open(audio_path(dir))?.write_all(&wav_header(sample_count(dir)))
}

struct Shared {
    title: Mutex<String>,
    warning: Mutex<Option<&'static str>>,
    /// Samples known to be on the drive itself.
    synced: AtomicUsize,
    #[cfg(test)]
    fail_writes: std::sync::atomic::AtomicBool,
    /// How much longer the drive takes, in milliseconds.
    #[cfg(test)]
    slow_drive: AtomicUsize,
    /// The longest it took until everything was on the drive, in milliseconds.
    #[cfg(test)]
    slowest: AtomicUsize,
}

/// The writer thread of a running recording. Dropping it also finishes the file.
pub struct RecordingWriter {
    dir: PathBuf,
    shared: Arc<Shared>,
    lock: Arc<Mutex<Option<File>>>,
    stop: Sender<()>,
    done: Receiver<bool>,
}

impl RecordingWriter {
    pub fn start(root: &Path, title: &str, samples: Arc<Mutex<Vec<f32>>>) -> Self {
        Self::start_timed(root, title, samples, || 0)
    }

    /// `due` is how many samples there should be by now, for a device that sends nothing
    /// while it is silent.
    pub fn start_timed(root: &Path, title: &str, samples: Arc<Mutex<Vec<f32>>>, due: impl Fn() -> usize + Send + 'static) -> Self {
        let dir = root.join(uuid::Uuid::new_v4().to_string());
        let shared = Arc::new(Shared {
            title: Mutex::new(title.to_string()),
            warning: Mutex::default(),
            synced: AtomicUsize::new(0),
            #[cfg(test)]
            fail_writes: Default::default(),
            #[cfg(test)]
            slow_drive: Default::default(),
            #[cfg(test)]
            slowest: Default::default(),
        });
        let lock = Arc::new(Mutex::new(None));
        let (stop, stopped) = channel();
        let (finished, done) = channel();
        let output = Output {
            info: Info { version: 1, started_at: Some(Utc::now()), title: title.to_string(), job_source: None },
            info_saved: false,
            dir: dir.clone(),
            shared: shared.clone(),
            lock: lock.clone(),
            file: None,
            written: 0,
        };
        let spawned = std::thread::Builder::new().name("recording-writer".into()).spawn(move || {
            let complete = output.run(&samples, &stopped, due);
            let _ = finished.send(complete);
        });
        if let Err(e) = spawned {
            tracing::error!("Could not start the recording writer: {e}");
            *shared.warning.lock() = Some(CANNOT_WRITE);
        }
        Self { dir, shared, lock, stop, done }
    }

    pub fn set_title(&self, title: &str) {
        let mut current = self.shared.title.lock();
        if *current != title {
            *current = title.to_string();
        }
    }

    /// Why the recording is only in memory right now, if it is.
    pub fn warning(&self) -> Option<&'static str> {
        *self.shared.warning.lock()
    }

    /// Writes what is left and syncs it. The samples must stay in place until this returns.
    pub fn finish(self) -> RecordingFile {
        let _ = self.stop.send(());
        let complete = self.done.recv_timeout(FINISH_WAIT).unwrap_or(false);
        RecordingFile { dir: self.dir, complete, lock: self.lock }
    }
}

/// Does the slow work on the buffer that the audio callback appends to: growing it, and
/// adding long silence. In the callback, a long recording would lose sound meanwhile.
fn keep_ahead(samples: &Mutex<Vec<f32>>, due: usize) {
    const STEP: usize = 10 * TARGET_SAMPLE_RATE as usize;
    make_room(samples);
    // The last second may still be on its way.
    let due = due.saturating_sub(TARGET_SAMPLE_RATE as usize);
    loop {
        {
            let mut samples = samples.lock();
            let to = due.min(samples.len() + STEP);
            if to <= samples.len() {
                return;
            }
            samples.resize(to, 0.0);
        }
        make_room(samples);
    }
}

fn make_room(samples: &Mutex<Vec<f32>>) {
    const STEP: usize = 10 * TARGET_SAMPLE_RATE as usize;
    const AHEAD: usize = 30 * STEP;
    let (len, capacity) = { let samples = samples.lock(); (samples.len(), samples.capacity()) };
    let mut bigger: Vec<f32> = Vec::new();
    if capacity - len >= AHEAD || bigger.try_reserve_exact(len + (len / 2).max(2 * AHEAD)).is_err() {
        return;
    }
    // Copies a little at a time, so the callback never waits long.
    loop {
        let mut current = samples.lock();
        let Some(rest) = current.get(bigger.len()..) else { return };
        bigger.extend_from_slice(&rest[..rest.len().min(STEP)]);
        if bigger.len() == current.len() {
            std::mem::swap(&mut *current, &mut bigger);
            drop(current); // Before the old buffer.
            return;
        }
        drop(current);
        std::thread::yield_now();
    }
}

const DISK_FULL: &str = "The disk is full.";
const CANNOT_WRITE: &str = "The recording can't be saved to disk.";

struct Output {
    dir: PathBuf,
    shared: Arc<Shared>,
    lock: Arc<Mutex<Option<File>>>,
    info: Info,
    info_saved: bool,
    file: Option<File>,
    written: usize,
}

impl Output {
    fn run(mut self, samples: &Mutex<Vec<f32>>, stopped: &Receiver<()>, due: impl Fn() -> usize) -> bool {
        make_room(samples);
        // The first write also syncs, so the recording exists on the drive right away.
        let mut next_sync = Instant::now();
        let mut next_try = Instant::now();
        loop {
            let stopping = !matches!(stopped.recv_timeout(WRITE_EVERY), Err(RecvTimeoutError::Timeout));
            if !stopping {
                keep_ahead(samples, due());
            }
            let now = Instant::now();
            let mut ok = false;
            if stopping || now >= next_try {
                let sync = stopping || now >= next_sync;
                match self.write_new(samples, sync) {
                    Ok(()) => {
                        ok = true;
                        *self.shared.warning.lock() = None;
                        if sync {
                            next_sync = now + SYNC_EVERY;
                        }
                    }
                    Err(e) => {
                        tracing::warn!("Could not write the recording: {e}");
                        self.file = None;
                        let full = matches!(e.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded);
                        *self.shared.warning.lock() = Some(if full { DISK_FULL } else { CANNOT_WRITE });
                        next_try = Instant::now() + RETRY_AFTER;
                        next_sync = next_try;
                    }
                }
            }
            if stopping {
                // Another program may be reading the details right now.
                for _ in 0..10 {
                    if !ok || self.save_info() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                return ok;
            }
        }
    }

    /// Opens the file, or reopens it after an error and goes back to the last synced sample.
    fn open(&mut self) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        {
            let mut lock = self.lock.lock();
            // The old handle may belong to a drive that was unplugged. If not, letting go of it
            // would offer a running recording to another copy of the app.
            if !lock.as_ref().is_some_and(|l| l.metadata().is_ok()) || !lock_path(&self.dir).exists() {
                *lock = None;
                *lock = Some(try_lock(&self.dir)?.ok_or_else(|| io::Error::other("another copy of the app has it"))?);
            }
        }
        self.info_saved = false;
        self.save_info();
        let mut file = OpenOptions::new().create(true).truncate(false).write(true).open(audio_path(&self.dir))?;
        if file.metadata()?.len() < HEADER_LEN {
            file.write_all(&wav_header(0))?;
        }
        self.written = self.shared.synced.load(Ordering::Relaxed).min(sample_count(&self.dir) as usize);
        file.seek(SeekFrom::Start(HEADER_LEN + self.written as u64 * 2))?;
        self.file = Some(file);
        Ok(())
    }

    /// Title and start time. Never worth stopping the audio for: a later try can work.
    fn save_info(&mut self) -> bool {
        let title = self.shared.title.lock().clone();
        if title != self.info.title || !self.info_saved {
            self.info.title = title;
            self.info_saved = match self.info.save(&self.dir) {
                Ok(()) => true,
                Err(e) => {
                    tracing::debug!("Could not save the details of the recording yet: {e}");
                    false
                }
            };
        }
        self.info_saved
    }

    fn write_new(&mut self, samples: &Mutex<Vec<f32>>, sync: bool) -> io::Result<()> {
        #[cfg(test)]
        let started = Instant::now();
        if self.file.is_none() {
            self.open()?;
        }
        #[cfg(test)]
        if self.shared.fail_writes.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::StorageFull.into());
        }
        let file = self.file.as_mut().expect("opened above");
        loop {
            // Hold the lock only to copy, a second at a time: the audio callback needs it.
            let new = {
                let samples = samples.lock();
                let Some(new) = samples.get(self.written..) else {
                    return Err(io::Error::other("the samples are gone"));
                };
                new[..new.len().min(TARGET_SAMPLE_RATE as usize)].to_vec()
            };
            if new.is_empty() {
                break;
            }
            file.write_all(&encode(&new))?;
            self.written += new.len();
        }
        if sync {
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&wav_header(self.written as u64))?;
            file.seek(SeekFrom::Start(HEADER_LEN + self.written as u64 * 2))?;
            file.sync_all()?;
            #[cfg(test)]
            {
                std::thread::sleep(Duration::from_millis(self.shared.slow_drive.load(Ordering::Relaxed) as u64));
                self.shared.slowest.fetch_max(started.elapsed().as_millis() as usize, Ordering::Relaxed);
            }
            self.shared.synced.store(self.written, Ordering::Relaxed);
            self.save_info();
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "recording_file_tests.rs"]
mod tests;
