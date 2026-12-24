use super::recording::Recording;
#[cfg(test)]
use super::recording::led_to;
use super::{is_supported_media, FolderWatchConfig, WorkerEvent, WorkerHandle};
use crate::safe_file;
use crossbeam_channel::{bounded, never, select, tick, unbounded, Receiver, Sender};
use notify::event::{ModifyKind, RenameMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// How long a file has to be seen unchanged before it counts as finished, in milliseconds.
/// Only tests change it. Only time between looks counts, see [`Pending::still`]. A copy that
/// pauses for longer is recognized by its header, or by the pauses it made before.
#[doc(hidden)]
pub static QUIET_MS: AtomicU64 = AtomicU64::new(2000);
/// Tests set it to have a watcher that is late every now and then, by up to so many milliseconds.
#[doc(hidden)]
pub static LATE_MS: AtomicU64 = AtomicU64::new(0);
/// How many watchers have yet to end. The app doesn't wait for them when it closes; tests that
/// close it do, as the app's process would be gone by then.
#[doc(hidden)]
pub static WATCHERS: AtomicU64 = AtomicU64::new(0);
/// The longest that a writer known to pause is waited for.
const LONGEST_QUIET: Duration = Duration::from_secs(120);
/// How long a file that ends too early for its own header can stay that way. After that it is
/// taken for a damaged one, whose sound can often still be read. A copy that goes on later
/// counts as new content.
const INCOMPLETE: Duration = LONGEST_QUIET;
/// How long switching the watch on waits for the first look at the folder. If that takes
/// longer, the files' own times tell which of them came since, see [`Monitor::first_look`].
pub(super) const FIRST_LOOK: Duration = Duration::from_millis(300);
/// How long an error other than "in use" may last, such as a network drive's, before the
/// user hears of it. The file is looked for again after that.
const READ_ERROR: Duration = Duration::from_secs(5);
/// How many of the files that were there before are read, newest first, to notice new content
/// of the same length later.
const READ_OLD: usize = 200;

fn quiet() -> Duration {
    Duration::from_millis(QUIET_MS.load(Ordering::Relaxed))
}

/// What the app tells the watcher. It stops when the sender is dropped.
pub(super) enum Order {
    /// The job for this recording is saved.
    Saved(Recording),
    /// Transcribe the recordings that arrived while the app was closed, or leave them.
    Arrived { transcribe: bool },
}

impl WorkerHandle {
    pub fn configure_folder_watch(&mut self, cfg: &FolderWatchConfig) {
        let target = PathBuf::from(cfg.input_dir.trim());
        if cfg.enabled && self.watched_dir.as_ref() == Some(&target) && self.watcher.is_some() {
            return;
        }
        // Stops the old watcher, also if the new folder can't be watched.
        self.watcher = None;
        self.watched_dir = None;
        self.watch_generation = self.watch_generation.wrapping_add(1);
        let generation = self.watch_generation;
        *self.remembers.lock() = generation;
        if !cfg.enabled || target.as_os_str().is_empty() {
            // Switched on again, it starts with what is there by then.
            if let Some(file) = &self.watch_memory {
                forget(file, &self.remembers, generation);
            }
            return;
        }
        let (orders_tx, orders) = unbounded();
        let (looked, first_look) = bounded(1);
        let mut monitor = Monitor::new(self.evt_tx.clone(), generation, target.clone(), self.watch_memory.clone());
        monitor.remembers = self.remembers.clone();
        monitor.start_memory();
        let spawned = std::thread::Builder::new().name("verbatim-folder-watch".into()).spawn(move || {
            WATCHERS.fetch_add(1, Ordering::SeqCst);
            watch(monitor, orders, looked);
            WATCHERS.fetch_sub(1, Ordering::SeqCst);
        });
        match spawned {
            Ok(_) => {
                // A file saved from now on is new. A drive that is slow to answer isn't waited for.
                let _ = first_look.recv_timeout(self.first_look);
                self.watched_dir = Some(target);
                self.watcher = Some(orders_tx);
            }
            Err(error) => {
                let _ = self.evt_tx.send(WorkerEvent::WatchError { generation, error: error.to_string(), lost: true });
            }
        }
    }

    /// Call it once the job for a watched recording is saved. Until then, the recording is
    /// found again after a restart.
    pub fn watched_job_saved(&self, recording: &Recording) {
        self.order(Order::Saved(recording.clone()));
    }

    /// The answer about the recordings that arrived while the app was closed.
    pub fn answer_arrived(&self, transcribe: bool) {
        self.order(Order::Arrived { transcribe });
    }

    fn order(&self, order: Order) {
        if let Some(watcher) = &self.watcher {
            let _ = watcher.send(order);
        }
    }
}

/// Removes what the watch remembers. The names in it are the user's, so a virus scanner that
/// holds the file only delays it. The next start tries again, too.
fn forget(file: &Path, remembers: &Arc<Mutex<u64>>, generation: u64) {
    // Once here, so that nobody waits for the scanner, and then for as long as it takes.
    let removed = |file: &Path| safe_file::gone(std::fs::remove_file(file)).is_ok();
    if removed(file) {
        return;
    }
    let (file, remembers) = (file.to_path_buf(), remembers.clone());
    let _ = std::thread::Builder::new().name("verbatim-forget-folder".into()).spawn(move || {
        for _ in 0..600 {
            std::thread::sleep(Duration::from_millis(100));
            // Switched on again, the file has a new use.
            let current = remembers.lock();
            if *current != generation || removed(&file) {
                return;
            }
        }
        tracing::warn!("Could not remove the watched folder's state");
    });
}

/// Watches the folder until the other end of `orders` is gone. A folder that goes away, such
/// as a network drive, is looked for until it is back.
fn watch(mut monitor: Monitor, orders: Receiver<Order>, looked: Sender<()>) {
    let timer = tick(quiet() / 8);
    let mut attached: Option<(RecommendedWatcher, Option<SystemTime>)> = None;
    let mut changes = never();
    let (mut checked, mut listed) = (None::<Instant>, Instant::now());
    let mut told = false;
    let mut turn = 6;
    loop {
        let late = LATE_MS.load(Ordering::Relaxed);
        if late > 0 {
            turn += 1;
            if turn % 7 == 0 {
                std::thread::sleep(Duration::from_millis(turn * 7919 % late));
            }
        }
        if checked.is_none_or(|t| t.elapsed() >= quiet() / 2) {
            // Another folder can have taken the name in the meantime.
            let made = std::fs::metadata(&monitor.folder).ok().filter(|m| m.is_dir()).map(|m| m.created().ok());
            if attached.as_ref().is_some_and(|(_, before)| made != Some(*before)) {
                attached = None;
                changes = never();
            }
            if let (None, Some(made)) = (&attached, made) {
                let (tx, rx) = unbounded();
                let watcher = notify::recommended_watcher(move |event| { let _ = tx.send(event); })
                    .and_then(|mut w| w.watch(&monitor.folder, RecursiveMode::NonRecursive).map(|()| w));
                if let Ok(watcher) = watcher {
                    attached = Some((watcher, made));
                    changes = rx;
                    monitor.back();
                    monitor.look();
                    listed = Instant::now();
                }
            }
            if !monitor.looked {
                monitor.away();
            }
            monitor.remember();
            let _ = looked.try_send(());
            if told != attached.is_none() {
                told = attached.is_none();
                let generation = monitor.generation;
                let _ = monitor.events.send(if told {
                    let error = format!("Can't reach {}. Watching continues as soon as it is back.", monitor.folder.display());
                    WorkerEvent::WatchError { generation, error, lost: true }
                } else {
                    WorkerEvent::WatchRestored { generation }
                });
            }
            checked = Some(Instant::now());
        }
        select! {
            recv(orders) -> order => match order {
                Ok(order) => monitor.order(order),
                Err(_) => {
                    // What came a moment before closing is found again after a restart.
                    changes.try_iter().flatten().filter(|_| attached.is_some()).for_each(|e| monitor.event(e));
                    monitor.remember();
                    return;
                }
            },
            recv(changes) -> change => {
                if !change.is_ok_and(|change| monitor.change_reported(change)) {
                    attached = None;
                    changes = never();
                    checked = None;
                }
            },
            recv(timer) -> _ => {
                // Everything that is known by now, before anything is decided.
                if !changes.try_iter().all(|change| monitor.change_reported(change)) {
                    attached = None;
                    changes = never();
                    checked = None;
                }
                if attached.is_some() {
                    // Some network drives don't report every change.
                    if listed.elapsed() >= quiet() * 15 {
                        monitor.look();
                        listed = Instant::now();
                    }
                    monitor.finished();
                    monitor.tell_arrived();
                }
            }
        }
        monitor.remember();
    }
}

/// What a file looks like that nobody is writing, or None while it is empty.
fn ready(path: &Path) -> std::io::Result<Option<Recording>> {
    let metadata = open_unless_written(path)?.metadata()?;
    Ok((metadata.is_file() && metadata.len() > 0).then(|| Recording::listed(&metadata)))
}

fn open_unless_written(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Don't read a paused copy while its writer still holds the file. Renaming and
        // deleting go on meanwhile (FILE_SHARE_READ and _DELETE).
        options.share_mode(1 | 4);
    }
    options.open(path)
}

/// Whether Windows would first have to download the content, as OneDrive does.
fn is_online_only(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_OFFLINE, _RECALL_ON_OPEN and _RECALL_ON_DATA_ACCESS
        std::fs::symlink_metadata(path).is_ok_and(|m| m.file_attributes() & (0x1000 | 0x4_0000 | 0x40_0000) != 0)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Whether the file ends before its own header says it does, as during a copy. Formats
/// and headers that don't tell count as complete.
fn ends_early(file: &mut (impl Read + Seek), len: u64) -> std::io::Result<bool> {
    let mut read = |at: u64| -> std::io::Result<[u8; 16]> {
        let mut head = [0; 16];
        file.seek(SeekFrom::Start(at))?;
        let mut filled = 0;
        while filled < head.len() {
            match file.read(&mut head[filled..])? {
                0 => break,
                n => filled += n,
            }
        }
        Ok(head)
    };
    let u32_at = |b: &[u8]| u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let head = read(0)?;
    if &head[..4] == b"RIFF" && matches!(&head[8..12], b"WAVE" | b"AVI ") {
        let size = u64::from(u32::from_le_bytes([head[4], head[5], head[6], head[7]]));
        return Ok(size != 0 && !crate::audio::is_placeholder_wav_size(size) && size + 8 > len);
    }
    if matches!(&head[4..8], b"ftyp" | b"moov" | b"mdat" | b"wide" | b"free" | b"skip") {
        let (mut at, mut index) = (0, false);
        while at + 8 <= len {
            let head = read(at)?;
            if head[4..8] == [0; 4] {
                return Ok(true);
            }
            if !head[4..8].iter().all(|b| b.is_ascii_graphic() || *b == b' ' || *b == 0xA9) {
                return Ok(false);
            }
            index |= matches!(&head[4..8], b"moov" | b"moof");
            at += match u32_at(&head) {
                // Up to the end of the file.
                0 => return Ok(!index),
                1 => (u32_at(&head[8..]) << 32 | u32_at(&head[12..])).max(16),
                size => size.max(8),
            };
        }
        return Ok(at > len || !index);
    }
    if head[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        // A number whose first set bit tells how many bytes it takes. All ones: unknown.
        let number = |b: &[u8]| -> Option<(u64, u64)> {
            let bytes = b[0].leading_zeros() as usize + 1;
            let value = b.get(1..bytes)?.iter().fold(u64::from(b[0]) & ((1u64 << (8 - bytes)) - 1), |v, b| v << 8 | u64::from(*b));
            (bytes <= 8 && value != (1u64 << (7 * bytes)) - 1).then_some((value, bytes as u64))
        };
        let Some((size, bytes)) = number(&head[4..]) else { return Ok(false) };
        let segment = 4 + bytes + size;
        let head = read(segment)?;
        if head[..4] == [0x18, 0x53, 0x80, 0x67] {
            return Ok(number(&head[4..]).is_some_and(|(size, bytes)| segment + 4 + bytes + size > len));
        }
        return Ok(segment + 12 > len);
    }
    Ok(false)
}

/// A file that is still being written, or was a moment ago.
struct Pending {
    /// The longest that it was still between two changes so far.
    pause: Duration,
    /// When it was last looked at since the last change, and what it looked like. None inside
    /// if it couldn't be looked at.
    seen: Option<(Instant, Option<Recording>)>,
    /// How long it has been seen unchanged: the time between looks, but only up to a quarter
    /// of [`quiet`] for each. If this thread gets no turn, or the PC sleeps, the writer may
    /// have had none either, so a long gap between two looks says little.
    still: Duration,
    /// Somebody was seen writing, so it is more than a new date.
    written: bool,
    /// Its length when the app started, if it arrived before that.
    arrived: Option<u64>,
    /// It was found before the app was closed.
    again: bool,
}

impl Pending {
    fn new(arrived: Option<u64>) -> Self {
        Self { pause: Duration::ZERO, seen: None, still: Duration::ZERO, written: false, arrived, again: false }
    }

    fn start_over(&mut self) {
        (self.seen, self.still) = (None, Duration::ZERO);
    }

    fn changed(&mut self) {
        self.pause = self.pause.max(self.still);
        self.start_over();
    }

    /// Looks at the file. `now` tells the time.
    fn look(&mut self, path: &Path, known: Option<&Recording>, now: impl Fn() -> Instant) {
        let start = now();
        let state = std::fs::metadata(path).ok().map(|m| Recording::listed(&m));
        self.written |= known.zip(state.as_ref()).is_some_and(|(k, s)| k.len != s.len);
        match &self.seen {
            Some((last, before)) if match (before, &state) {
                (Some(a), Some(b)) => a.untouched(b),
                (a, b) => a.is_none() && b.is_none(),
            } => self.still += start.saturating_duration_since(*last).min(quiet() / 4),
            // Network drives can be late to report a change, or not report it.
            Some(_) => self.changed(),
            None => {}
        }
        self.seen = Some((now(), state));
    }
}

/// What the watch remembers while the app is closed.
#[derive(Serialize, Deserialize, Default)]
struct Memory {
    folder: String,
    files: HashMap<String, Remembered>,
    gone: Vec<Recording>,
    /// Everything from before that time is taken as known. Set while the folder couldn't be
    /// looked at yet, or if this file was damaged.
    #[serde(default)]
    before: Option<SystemTime>,
}

#[derive(Serialize, Deserialize)]
struct Remembered {
    /// What it looked like when it was dealt with.
    known: Option<Recording>,
    /// It has yet to be dealt with.
    waiting: bool,
}

impl Memory {
    fn load(file: &Path, folder: &Path) -> Option<Self> {
        let raw = std::fs::read(file).ok()?;
        match serde_json::from_slice::<Self>(&raw) {
            Ok(memory) => (Path::new(&memory.folder) == folder).then_some(memory),
            Err(_) => {
                let written = std::fs::metadata(file).and_then(|m| m.modified()).ok()?;
                Some(Self { before: Some(written), ..Default::default() })
            }
        }
    }

    fn save(&self, file: &Path) -> std::io::Result<()> {
        safe_file::write(file, &serde_json::to_vec(self)?)
    }
}

struct Monitor {
    events: Sender<WorkerEvent>,
    generation: u64,
    folder: PathBuf,
    /// When watching was switched on.
    asked: (Instant, SystemTime),
    /// Set if the folder couldn't be reached when watching started.
    away_since: Option<SystemTime>,
    /// Whether the files that were there before are known.
    looked: bool,
    pending: HashMap<PathBuf, Pending>,
    /// Files that need nothing more: they were there before, or were queued. Sync tools change
    /// attributes afterwards; only new content should queue a file again.
    known: HashMap<PathBuf, Recording>,
    /// Queued, but the app hasn't saved the job yet.
    unsaved: Vec<Recording>,
    /// Arrived while the app was closed, until the user decides.
    arrived: HashMap<PathBuf, Recording>,
    told_arrived: usize,
    /// Dealt with and then moved out of the folder. They can come back.
    gone: Vec<Recording>,
    /// Others took their names. They can be among the files that are still pending.
    displaced: Vec<Recording>,
    /// Old files whose content is still to be read.
    unread: Vec<PathBuf>,
    /// The old name of a file being renamed. Its new name comes next.
    renaming: Option<PathBuf>,
    memory: Option<PathBuf>,
    /// Nothing was remembered about this folder when the watch started.
    first_time: bool,
    /// The watcher that may write the memory: this one, until the watch is switched off or
    /// gets another folder.
    remembers: Arc<Mutex<u64>>,
    /// When the memory has to be saved.
    save_by: Option<Instant>,
    /// Tests let time pass with it.
    #[cfg(test)]
    ahead: Duration,
}

impl Monitor {
    fn new(events: Sender<WorkerEvent>, generation: u64, folder: PathBuf, memory: Option<PathBuf>) -> Self {
        Self {
            events, generation, folder, memory,
            asked: (Instant::now(), SystemTime::now()),
            away_since: None,
            looked: false,
            pending: HashMap::new(),
            known: HashMap::new(),
            unsaved: Vec::new(),
            arrived: HashMap::new(),
            told_arrived: 0,
            gone: Vec::new(),
            displaced: Vec::new(),
            unread: Vec::new(),
            renaming: None,
            first_time: false,
            remembers: Arc::new(Mutex::new(generation)),
            save_by: None,
            #[cfg(test)]
            ahead: Duration::ZERO,
        }
    }

    fn clock(&self) -> impl Fn() -> Instant + Copy + use<> {
        #[cfg(test)]
        let ahead = self.ahead;
        #[cfg(not(test))]
        let ahead = Duration::ZERO;
        move || Instant::now() + ahead
    }

    /// Notes when the watch of a new folder started, so that a restart knows what is new even
    /// if the first look never ends. The names from the folder before go right away.
    fn start_memory(&mut self) {
        let Some(file) = &self.memory else { return };
        let current = self.remembers.lock();
        if *current != self.generation || Memory::load(file, &self.folder).is_some() {
            return;
        }
        self.first_time = true;
        let started = self.folder.to_str().map(|folder| Memory { folder: folder.into(), before: Some(self.asked.1), ..Default::default() });
        if !started.is_some_and(|memory| memory.save(file).is_ok()) {
            let _ = safe_file::gone(std::fs::remove_file(file));
            self.save_by = Some(Instant::now());
        }
    }

    /// Takes in what Windows reports. False if the folder was deleted, or a network drive let
    /// go of it.
    fn change_reported(&mut self, change: notify::Result<Event>) -> bool {
        match change {
            Ok(event) if !self.is_folder_removed(&event) => self.event(event),
            _ => return false,
        }
        true
    }

    /// Whether the file is the one that is known under that name. Windows can tell about a
    /// change when that and what followed is already dealt with.
    fn is_current(&self, path: &Path) -> bool {
        let known = self.known.get(path).or(self.arrived.get(path));
        known.is_some_and(|k| std::fs::metadata(path).is_ok_and(|m| k.untouched(&Recording::listed(&m))))
    }

    fn is_folder_removed(&self, event: &Event) -> bool {
        matches!(event.kind, EventKind::Remove(_)) && event.paths.contains(&self.folder)
    }

    fn save_soon(&mut self, delay: Duration) {
        let by = Instant::now() + delay;
        self.save_by = Some(self.save_by.map_or(by, |other| other.min(by)));
    }

    /// Saves what a restart must know.
    fn remember(&mut self) {
        if !self.looked || self.save_by.is_none_or(|by| by > Instant::now()) {
            return;
        }
        self.save_by = None;
        let (Some(file), Some(folder)) = (&self.memory, self.folder.to_str()) else { return };
        let mut memory = Memory { folder: folder.into(), gone: self.gone.clone(), ..Default::default() };
        let name = |path: &Path| path.file_name().and_then(|n| n.to_str()).map(str::to_string);
        for (path, known) in &self.known {
            let Some(name) = name(path) else { continue };
            let unsaved = self.unsaved.iter().any(|r| r.is(known));
            memory.files.insert(name, Remembered { known: (!unsaved).then(|| known.clone()), waiting: unsaved });
        }
        for (path, _) in self.pending.iter().filter(|(_, p)| p.arrived.is_none()) {
            let Some(name) = name(path) else { continue };
            memory.files.entry(name).or_insert(Remembered { known: None, waiting: true }).waiting = true;
        }
        let remembers = self.remembers.clone();
        let current = remembers.lock();
        if *current != self.generation {
            return;
        }
        if let Err(error) = memory.save(file) {
            tracing::warn!("Could not save the watched folder's state: {error}");
            self.save_soon(Duration::from_secs(5));
        }
    }

    fn order(&mut self, order: Order) {
        match order {
            Order::Saved(recording) => self.unsaved.retain(|r| !r.is(&recording)),
            Order::Arrived { transcribe } => {
                let mut arrived: Vec<_> = self.arrived.drain().collect();
                arrived.sort_by_key(|(_, r)| r.created);
                for (path, recording) in arrived {
                    if transcribe {
                        self.queue(path, recording, false);
                    } else {
                        self.known.insert(path, recording);
                    }
                }
                self.told_arrived = 0;
            }
        }
        self.save_soon(Duration::ZERO);
    }

    /// `again`: it was found before the app was closed.
    fn queue(&mut self, path: PathBuf, recording: Recording, again: bool) {
        self.known.insert(path.clone(), recording.clone());
        self.unsaved.push(recording.clone());
        let _ = self.events.send(WorkerEvent::FolderWatchFileDetected { generation: self.generation, path, recording, again });
    }

    fn event(&mut self, event: Event) {
        // Windows dropped some changes, so look for the files ourselves.
        if event.need_rescan() {
            self.look();
        }
        for path in event.paths {
            // The new name follows right after the old one, or was lost.
            let from = self.renaming.take();
            match event.kind {
                EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                    self.renaming = Some(path);
                    continue;
                }
                EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
                    if let Some(from) = from {
                        self.rename(&from, &path);
                    }
                }
                _ => {}
            }
            match event.kind {
                EventKind::Create(_) | EventKind::Modify(_) if is_supported_media(&path) => self.change(path),
                // Another one has the name by now, or the same one is back.
                EventKind::Remove(_) if is_supported_media(&path) && path.exists() => {
                    if !self.is_current(&path) {
                        self.change(path);
                    }
                }
                EventKind::Remove(_) => {
                    let waited = self.pending.remove(&path).is_some();
                    self.arrived.remove(&path);
                    let known = self.known.remove(&path);
                    if waited || known.is_some() {
                        self.save_soon(Duration::ZERO);
                    }
                    self.set_aside(known);
                }
                _ => {}
            }
        }
    }

    fn change(&mut self, path: PathBuf) {
        if !self.pending.contains_key(&path) {
            self.save_soon(Duration::ZERO);
        }
        let file = self.pending.entry(path).or_insert_with(|| Pending::new(None));
        file.changed();
    }

    /// Only a file number tells one that comes back from a new copy.
    fn set_aside(&mut self, known: Option<Recording>) {
        const MOST: usize = 1000;
        self.gone.extend(known.filter(|r| r.id.is_some()));
        self.gone.drain(..self.gone.len().saturating_sub(MOST));
    }

    /// A file keeps what is known about it under its new name.
    fn rename(&mut self, from: &Path, to: &Path) {
        // Told late, and others have the names by now.
        if from == to || self.is_current(from) {
            return;
        }
        if let Some(pending) = self.pending.remove(from) {
            self.pending.insert(to.to_path_buf(), pending);
        }
        if self.is_current(to) {
            self.save_soon(Duration::ZERO);
            return;
        }
        self.arrived.remove(to);
        if let Some(recording) = self.arrived.remove(from) {
            self.arrived.insert(to.to_path_buf(), recording);
        }
        let replaced = self.known.remove(to);
        self.set_aside(replaced);
        if let Some(recording) = self.known.remove(from) {
            self.known.insert(to.to_path_buf(), recording.clone());
            let _ = self.events.send(WorkerEvent::WatchedFileRenamed { from: from.to_path_buf(), to: to.to_path_buf(), recording });
        }
        self.save_soon(Duration::ZERO);
    }

    /// The folder couldn't be reached since the start. Files that come with it can be new.
    fn away(&mut self) {
        self.away_since = Some(self.asked.1);
    }

    /// The folder can be reached again. Its files had no chance to change until now.
    fn back(&mut self) {
        self.pending.values_mut().for_each(Pending::start_over);
    }

    /// Finds the files that are new since the last look.
    fn look(&mut self) {
        // Half a list from a drive that just went away would make old files look new.
        let Ok(files) = std::fs::read_dir(&self.folder).and_then(|dir| dir.collect::<Result<Vec<_>, _>>()) else {
            return;
        };
        let files: Vec<(PathBuf, std::fs::Metadata)> = files
            .into_iter()
            .filter(|e| is_supported_media(&e.path()))
            .filter_map(|e| Some((e.path(), e.metadata().ok().filter(|m| m.is_file())?)))
            .collect();
        if !std::mem::replace(&mut self.looked, true) {
            self.first_look(&files);
            self.save_soon(Duration::ZERO);
        }
        for (path, metadata) in &files {
            let now = Recording::listed(metadata);
            let same = |r: &Recording| r.untouched(&now);
            if !self.known.get(path).is_some_and(same) && !self.arrived.get(path).is_some_and(same) && !self.pending.contains_key(path) {
                self.pending.insert(path.clone(), Pending::new(None));
                self.save_soon(Duration::ZERO);
            }
        }
        // Files that left without Windows saying so. A pending one may be one of them.
        if self.pending.is_empty() {
            let there: HashSet<&PathBuf> = files.iter().map(|(path, _)| path).collect();
            // A drive that is about to go away can also give an empty list.
            let left = |path: &PathBuf| !there.contains(path) && self.folder.is_dir()
                && std::fs::metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
            self.arrived.retain(|path, _| !left(path));
            let left: Vec<_> = self.known.extract_if(|path, _| left(path)).collect();
            for (_, recording) in left {
                self.set_aside(Some(recording));
                self.save_soon(Duration::ZERO);
            }
        }
    }

    /// Tells the files that were there before from those that arrived while the app was
    /// closed, and those it hadn't dealt with when it closed.
    fn first_look(&mut self, files: &[(PathBuf, std::fs::Metadata)]) {
        // On a busy PC the first look can come after the app went on, and files may be saved in
        // between. Everything listed before it went on was there. After that the files' times
        // decide. An old file that something touches or finishes in these moments counts as
        // new: a needless transcript is better than a recording that is lost.
        let since = self.away_since.or((self.asked.0.elapsed() >= FIRST_LOOK).then_some(self.asked.1));
        let before = |m: &std::fs::Metadata, time: SystemTime| [m.created(), m.modified()].into_iter().flatten().all(|t| t < time);
        let mut memory = self.memory.as_deref().filter(|_| !self.first_time).and_then(|file| Memory::load(file, &self.folder));
        for (path, metadata) in files {
            let now = Recording::listed(metadata);
            let Some(memory) = &mut memory else {
                if since.is_none_or(|since| before(metadata, since)) {
                    self.known.insert(path.clone(), now);
                }
                continue;
            };
            let remembered = path.file_name().and_then(|n| n.to_str()).and_then(|n| memory.files.remove(n));
            let new = since.is_some_and(|since| !before(metadata, since));
            let (known, waiting) = remembered.map_or((None, false), |r| (r.known, r.waiting));
            if known.is_none() && !waiting && memory.before.is_some_and(|time| before(metadata, time)) {
                self.known.insert(path.clone(), now);
                continue;
            }
            if waiting || !known.as_ref().is_some_and(|k| k.untouched(&now)) {
                let arrived = (!waiting && !new).then_some(now.len);
                self.pending.insert(path.clone(), Pending { again: waiting, ..Pending::new(arrived) });
            }
            self.known.extend(known.map(|k| (path.clone(), k)));
        }
        if let Some(memory) = memory {
            // Renamed or moved while the app was closed.
            for (name, file) in memory.files {
                self.known.extend(file.known.map(|k| (self.folder.join(name), k)));
            }
            self.gone = memory.gone;
        }
        let mut unread: Vec<_> = self.known.iter().filter(|(_, r)| r.sample.is_none()).map(|(p, r)| (r.modified, p.clone())).collect();
        unread.sort();
        self.unread = unread.into_iter().rev().take(READ_OLD).rev().map(|(_, p)| p).collect();
    }

    /// Reads one of the old files. One that is changing is read when it is finished.
    fn read_old(&mut self) {
        let Some(path) = self.unread.pop().filter(|p| !self.pending.contains_key(p)) else { return };
        let Some(known) = self.known.get_mut(&path).filter(|k| k.sample.is_none()) else { return };
        if is_online_only(&path) {
            return;
        }
        if let Some(now) = Recording::of(&path).ok().filter(|now| now.untouched(known)) {
            // Not if somebody wrote while it was read: the new content would count as known.
            if std::fs::metadata(&path).is_ok_and(|m| now.untouched(&Recording::listed(&m))) {
                *known = now;
                self.save_soon(Duration::from_secs(5));
            }
        }
    }

    /// Reports the files that nobody has written to for a while.
    fn finished(&mut self) {
        self.read_old();
        let mut done = Vec::new();
        let clock = self.clock();
        for (path, file) in &mut self.pending {
            let known = self.known.get(path);
            file.look(path, known, clock);
            if file.still < quiet().max(file.pause * 2).min(LONGEST_QUIET) {
                continue;
            }
            match ready(path) {
                Ok(Some(state)) => {
                    // Changed since the look above. The next one notices.
                    if !matches!(&file.seen, Some((_, Some(seen))) if seen.untouched(&state)) {
                        continue;
                    }
                    // Reading a file that OneDrive just moved online would download it again.
                    if known.is_some_and(|k| k.untouched(&state)) && !file.written && is_online_only(path) {
                        done.push((path.clone(), None));
                        continue;
                    }
                    // A virus scanner can keep it from being read for a while.
                    let ends_early = std::fs::File::open(path).and_then(|mut content| ends_early(&mut content, state.len));
                    if file.still < INCOMPLETE && ends_early.unwrap_or(true) {
                        continue;
                    }
                    let recording = match Recording::of(path) {
                        Ok(recording) => recording,
                        Err(_) if file.still < INCOMPLETE => continue,
                        Err(_) => state.clone(),
                    };
                    // Somebody may have started writing during these checks.
                    if !recording.untouched(&state) || !matches!(ready(path), Ok(Some(now)) if now.untouched(&state)) {
                        continue;
                    }
                    done.push((path.clone(), Some(recording)));
                }
                Ok(None) => done.push((path.clone(), None)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => done.push((path.clone(), None)),
                // Somebody is writing. The time only counts once they are done.
                Err(e) if e.raw_os_error() == Some(32) => {
                    file.written = true;
                    file.start_over();
                }
                Err(_) if file.still < READ_ERROR || !self.folder.is_dir() => {}
                Err(e) => {
                    let _ = self.events.send(WorkerEvent::WatchError {
                        generation: self.generation, error: format!("{}: {e}", path.display()), lost: false,
                    });
                    done.push((path.clone(), None));
                }
            }
        }
        if !done.is_empty() {
            self.save_soon(Duration::ZERO);
        }
        for (path, found) in done {
            if let (Some(file), Some(recording)) = (self.pending.remove(&path), found) {
                self.settle(path, file, recording);
            }
        }
        if self.pending.is_empty() {
            self.displaced.clear();
        }
    }

    fn tell_arrived(&mut self) {
        if self.arrived.len() != self.told_arrived {
            self.told_arrived = self.arrived.len();
            let _ = self.events.send(WorkerEvent::WatchedFilesArrived { generation: self.generation, count: self.told_arrived });
        }
    }

    /// Decides what a finished file is: known, one from before the app started, or new.
    fn settle(&mut self, path: PathBuf, file: Pending, now: Recording) {
        // Same bytes (a touch or attribute change). Times can repeat on FAT drives or copies
        // that keep them, so content decides when it is known. An old file that was never read
        // is only new if it was seen changing.
        let touched = |known: &Recording| {
            known.len == now.len && match (known.sample, now.sample) {
                (Some(a), Some(b)) => a == b,
                _ => !file.written && known.id.zip(now.id).is_none_or(|(a, b)| a == b),
            }
        };
        if self.known.get(&path).is_some_and(touched) {
            self.known.insert(path, now);
            return;
        }
        // Renamed or swapped without Windows saying so.
        let left = |p: &PathBuf| *p != path && !std::fs::metadata(p).is_ok_and(|m| {
            let there = Recording::listed(&m);
            self.known.get(p).or(self.arrived.get(p)).is_some_and(|r| r.untouched(&there))
        });
        let moved = |files: &HashMap<PathBuf, Recording>| {
            files.iter().filter(|(p, r)| r.same_content(&now) && left(p)).map(|(p, _)| p.clone()).next()
        };
        if let Some(from) = moved(&self.known) {
            self.known.remove(&from);
            // The other one may be there now, if the two were swapped.
            if let Some(other) = self.known.insert(path.clone(), now.clone()) {
                self.known.insert(from.clone(), other);
            }
            let _ = self.events.send(WorkerEvent::WatchedFileRenamed { from, to: path, recording: now });
            return;
        }
        if let Some(from) = moved(&self.arrived) {
            self.arrived.remove(&from);
            if let Some(other) = self.arrived.insert(path, now) {
                self.arrived.insert(from, other);
            }
            return;
        }
        if let Some(back) = self.gone.iter().position(|r| r.same_file(&now)) {
            self.gone.remove(back);
            self.known.insert(path, now);
            return;
        }
        if let Some(back) = self.displaced.iter().position(|r| r.same_content(&now)) {
            self.displaced.remove(back);
            self.known.insert(path, now);
            return;
        }
        let offered = self.arrived.remove(&path).is_some_and(|r| touched(&r));
        if offered || file.arrived == Some(now.len) {
            self.arrived.insert(path, now);
            return;
        }
        let replaced = self.known.remove(&path);
        self.displaced.extend(replaced.clone());
        self.set_aside(replaced);
        self.queue(path, now, file.again);
    }
}

/// Watches with changes from `rx` instead of from Windows.
#[cfg(test)]
fn monitor(rx: Receiver<notify::Result<Event>>, mut monitor: Monitor) {
    let timer = tick(Duration::from_millis(250));
    loop {
        select! {
            recv(rx) -> change => match change {
                Err(_) => break,
                Ok(change) => monitor.event(change.unwrap()),
            },
            recv(timer) -> _ => monitor.finished(),
        }
    }
}

#[test]
fn watch_waits_for_writes_and_accepts_replaced_files() -> anyhow::Result<()> {
    use std::io::Write;
    let dir = tempfile::tempdir()?;
    let mut worker = WorkerHandle::spawn();
    let mut cfg = FolderWatchConfig {
        input_dir: dir.path().to_string_lossy().into_owned(),
        enabled: true,
        ..Default::default()
    };
    worker.configure_folder_watch(&cfg);
    let path = dir.path().join("clip.WAV");
    let mut file = std::fs::File::create(&path)?;
    file.write_all(b"first")?;
    #[cfg(windows)]
    assert!(worker
        .evt_rx
        .recv_timeout(Duration::from_millis(1500))
        .is_err());
    file.write_all(b"second")?;
    drop(file);
    for pass in 0..2 {
        if pass == 1 {
            std::fs::write(&path, b"replacement")?;
        }
        let event = worker.evt_rx.recv_timeout(Duration::from_secs(60))?;
        assert!(
            matches!(event, WorkerEvent::FolderWatchFileDetected { path: ref p, .. } if p == &path),
            "{event:?}"
        );
    }
    std::fs::write(dir.path().join("ignored.txt"), b"text")?;
    std::fs::write(&path, b"pending")?;
    cfg.input_dir = dir.path().join("missing").to_string_lossy().into_owned();
    worker.configure_folder_watch(&cfg);
    // The app leaves out what the watcher before it found at the last moment.
    let event = loop {
        match worker.evt_rx.recv_timeout(Duration::from_secs(60))? {
            WorkerEvent::FolderWatchFileDetected { generation: 1, .. } => {}
            event => break event,
        }
    };
    assert!(matches!(event, WorkerEvent::WatchError { .. }), "{event:?}");
    // It says so once and keeps looking for the folder.
    assert!(worker
        .evt_rx
        .recv_timeout(Duration::from_millis(1500))
        .is_err());
    Ok(())
}

#[cfg(test)]
fn watching(dir: &Path) -> (WorkerHandle, FolderWatchConfig) {
    let mut worker = WorkerHandle::spawn();
    // What was there before is known when this returns, however busy the PC is.
    worker.first_look = Duration::from_secs(60);
    let cfg = FolderWatchConfig { input_dir: dir.to_string_lossy().into_owned(), enabled: true, ..Default::default() };
    worker.configure_folder_watch(&cfg);
    (worker, cfg)
}

/// Changes only the time, without keeping others from using the file meanwhile.
#[cfg(test)]
fn touch(path: &Path) {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::access_mode(&mut options, 0x100); // FILE_WRITE_ATTRIBUTES
    #[cfg(not(windows))]
    options.write(true);
    options.open(path).unwrap().set_modified(SystemTime::now()).unwrap();
}

/// The names of the files found within `secs`, and any other event as it is.
#[cfg(test)]
fn found(w: &WorkerHandle, secs: u64) -> Vec<String> {
    let end = Instant::now() + Duration::from_secs(secs);
    let mut out = vec![];
    while let Ok(e) = w.evt_rx.recv_deadline(end) {
        out.push(match e {
            WorkerEvent::WatchedFileRenamed { .. } => continue,
            WorkerEvent::FolderWatchFileDetected { path, .. } => path.file_name().unwrap().to_string_lossy().into_owned(),
            e => format!("{e:?}"),
        });
    }
    out
}

#[cfg(test)]
fn next_recording(w: &WorkerHandle) -> Recording {
    loop {
        if let WorkerEvent::FolderWatchFileDetected { recording, .. } = w.evt_rx.recv_timeout(Duration::from_secs(60)).unwrap() {
            return recording;
        }
    }
}

/// The file was there before watching started. Only its read-only flag changes.
#[test]
fn an_old_file_is_not_queued_after_an_attribute_change() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old.wav");
    std::fs::write(&old, b"an old recording").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let (w, _cfg) = watching(dir.path());
    assert!(found(&w, 3).is_empty(), "control: untouched it stays out");
    let mut p = std::fs::metadata(&old).unwrap().permissions();
    p.set_readonly(true);
    std::fs::set_permissions(&old, p.clone()).unwrap();
    let got = found(&w, 5);
    #[allow(clippy::permissions_set_readonly_false)]
    p.set_readonly(false);
    std::fs::set_permissions(&old, p).unwrap();
    assert!(got.is_empty(), "queued a file that was there before: {got:?}");
}

/// A sync tool, or a tag editor that keeps the bytes, changes the time.
#[test]
fn an_old_file_is_not_queued_after_a_touch() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old.wav");
    std::fs::write(&old, b"an old recording").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let data = tempfile::tempdir().unwrap();
    let memory = data.path().join("folder-watch.json");
    let mut w = WorkerHandle::spawn();
    w.first_look = Duration::from_secs(60);
    w.watch_memory = Some(memory.clone());
    w.configure_folder_watch(&FolderWatchConfig { input_dir: dir.path().to_string_lossy().into_owned(), enabled: true, ..Default::default() });
    // The watcher has dealt with the file as it is now, and knows its content.
    let dealt_with = || {
        let now = Recording::listed(&std::fs::metadata(&old).unwrap());
        let end = Instant::now() + Duration::from_secs(60);
        while !Memory::load(&memory, dir.path()).and_then(|m| m.files.get("old.wav")?.known.clone()).is_some_and(|k| k.untouched(&now) && k.sample.is_some()) {
            assert!(Instant::now() < end, "never dealt with");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    touch(&old);
    dealt_with();
    let got = found(&w, 1);
    assert!(got.is_empty(), "queued a file that was there before: {got:?}");
    // Other content of the same length is new.
    std::fs::write(&old, b"a new recording!").unwrap();
    w.watched_job_saved(&next_recording(&w));
    dealt_with();
    touch(&old);
    dealt_with();
    assert!(found(&w, 1).is_empty());
}

/// The queue still holds a job for the first `a.wav`, which is `b.wav` now.
#[test]
fn a_waiting_job_does_not_get_the_next_recording_with_its_old_name() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.wav"), dir.path().join("b.wav"));
    let (w, _cfg) = watching(dir.path());
    std::fs::write(&a, b"first").unwrap();
    let first = next_recording(&w);
    std::fs::rename(&a, &b).unwrap();
    std::fs::write(&a, b"second!").unwrap();
    let second = next_recording(&w);
    assert!(led_to(first.find(&a), &b) && led_to(second.find(&a), &a));
    // The second one is taken away again before its turn: its job must not get the first one.
    std::fs::remove_file(&a).unwrap();
    assert!(found(&w, 1).is_empty());
    assert!(led_to(first.find(&a), &b) && second.find(&a).is_none());
}

/// Waits until `want` events have come, however busy the PC is, then `more` seconds for extra ones.
#[cfg(test)]
fn arrived(w: &WorkerHandle, want: usize, more: u64) -> Vec<String> {
    let end = Instant::now() + Duration::from_secs(60);
    let mut out = vec![];
    while out.len() < want && Instant::now() < end {
        out.extend(found(w, 1));
    }
    out.extend(found(w, more));
    out
}

#[test]
fn renaming_a_finished_file_does_not_queue_it_again() {
    let dir = tempfile::tempdir().unwrap();
    let (w, _cfg) = watching(dir.path());
    std::fs::write(dir.path().join("a.wav"), b"recording").unwrap();
    let first = next_recording(&w);
    std::fs::rename(dir.path().join("a.wav"), dir.path().join("b.wav")).unwrap();
    let again = found(&w, 3);
    assert!(again.is_empty(), "{again:?}");
    // The waiting job still finds it, also after another rename.
    std::fs::rename(dir.path().join("b.wav"), dir.path().join("c.wav")).unwrap();
    assert!(found(&w, 1).is_empty());
    assert!(led_to(first.find(&dir.path().join("a.wav")), &dir.path().join("c.wav")));
    // A new recording under the old name is its own.
    std::fs::write(dir.path().join("a.wav"), b"another").unwrap();
    assert!(led_to(next_recording(&w).find(&dir.path().join("a.wav")), &dir.path().join("a.wav")));
    assert!(led_to(first.find(&dir.path().join("a.wav")), &dir.path().join("c.wav")));
}

/// A watcher in a test that tells it the time, with the files that were there before known.
#[cfg(test)]
fn stepping(dir: &Path) -> (Monitor, Receiver<WorkerEvent>) {
    let (events, found) = unbounded();
    let mut monitor = Monitor::new(events, 1, dir.to_path_buf(), None);
    monitor.look();
    (monitor, found)
}

#[cfg(test)]
impl Monitor {
    /// Lets time pass, with a look every `step`.
    fn pass(&mut self, millis: u64, step: u64) {
        for _ in 0..millis / step {
            self.ahead += Duration::from_millis(step);
            self.finished();
        }
    }
}

/// Another block of a copy, by a tool that closes the file in between.
#[cfg(test)]
fn grow(path: &Path) {
    use std::io::Write;
    std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(&[1; 5000]).unwrap();
}

/// Some copy tools close the file between blocks. Windows may report each block or not.
#[test]
fn a_copy_that_pauses_is_queued_once() {
    for (step, reported) in [(250, true), (250, false), (50, true), (600, false)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp3");
        let (mut m, found) = stepping(dir.path());
        for block in 0..3 {
            grow(&path);
            if reported || block == 0 {
                m.change(path.clone());
            }
            m.pass(1800, step);
        }
        assert!(found.is_empty(), "queued half a copy, step {step} {reported}");
        m.pass(10_000, step);
        assert_eq!(found.len(), 1, "step {step} {reported}");
    }
}

/// On a busy PC the watcher can get its turn seconds late, and the copy as well. Two looks
/// far apart don't tell that nobody was at the file, and one look tells nothing.
#[test]
fn a_late_watcher_does_not_take_half_a_copy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.mp3");
    let (mut m, found) = stepping(dir.path());
    grow(&path);
    m.change(path.clone());
    // The next block came in while the watcher was late, and wasn't reported yet.
    grow(&path);
    m.pass(5000, 5000);
    assert!(found.is_empty(), "queued after a single look");
    // The PC slept in the middle of the copy.
    m.pass(3_600_000, 3_600_000);
    assert!(found.is_empty(), "sleep counted as quiet");
    grow(&path);
    m.pass(5000, 5000);
    m.pass(500, 250);
    assert!(found.is_empty());
    m.pass(5000, 250);
    assert_eq!(found.len(), 1);
}

/// The PC sleeps in the middle of a copy whose header says there is more to come.
#[test]
fn a_copy_that_goes_on_after_sleep_is_not_taken_for_a_damaged_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.wav");
    let (mut m, found) = stepping(dir.path());
    std::fs::write(&path, b"RIFF\xff\0\0\0WAVEfmt ").unwrap();
    m.change(path.clone());
    m.pass(5000, 250);
    m.pass(3_600_000, 3_600_000);
    m.pass(5000, 250);
    assert!(found.is_empty());
    // It really stays like that.
    m.pass(125_000, 250);
    assert_eq!(found.len(), 1);
}

/// Windows tells about removing and renaming when the watcher has already seen what came
/// after. Without file numbers it would take the files for new ones.
#[test]
fn changes_told_late_do_not_queue_a_file_again() {
    use notify::event::RemoveKind;
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.wav"), dir.path().join("b.wav"));
    let (mut m, found) = stepping(dir.path());
    let without_ids = |m: &mut Monitor| m.known.values_mut().for_each(|k| k.id = None);
    std::fs::write(&a, b"first").unwrap();
    m.look();
    m.pass(4000, 250);
    without_ids(&mut m);
    std::fs::rename(&a, &b).unwrap();
    std::fs::write(&a, b"second").unwrap();
    m.look();
    m.pass(4000, 250);
    without_ids(&mut m);
    let queued = || found.try_iter().filter(|e| matches!(e, WorkerEvent::FolderWatchFileDetected { .. })).count();
    assert_eq!(queued(), 2);
    let name = |mode, path: &PathBuf| Event::new(EventKind::Modify(ModifyKind::Name(mode))).add_path(path.clone());
    m.event(name(RenameMode::From, &a));
    m.event(name(RenameMode::To, &b));
    m.event(Event::new(EventKind::Remove(RemoveKind::File)).add_path(a.clone()));
    m.event(Event::new(EventKind::Create(notify::event::CreateKind::File)).add_path(a.clone()));
    m.pass(4000, 250);
    m.look();
    m.pass(4000, 250);
    assert_eq!(queued(), 0);
}

/// A recorder, a script or a person can rename and delete a file at any moment.
#[cfg(windows)]
#[test]
fn looking_at_a_file_keeps_nobody_from_renaming_or_deleting_it() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.wav"), dir.path().join("b.wav"));
    std::fs::write(&a, b"recording").unwrap();
    let held = open_unless_written(&a).unwrap();
    std::fs::rename(&a, &b).unwrap();
    std::fs::remove_file(&b).unwrap();
    drop(held);
    // One that is being written is still left alone.
    let _writer = std::fs::File::create(&a).unwrap();
    assert_eq!(open_unless_written(&a).unwrap_err().raw_os_error(), Some(32));
}

/// The app is closed, or ended, before a slow drive has answered for the first time.
#[test]
fn a_first_look_that_never_ends_loses_no_recording() {
    let (data, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let memory = data.path().join("folder-watch.json");
    let start = || {
        let mut m = Monitor::new(unbounded().0, 1, dir.path().to_path_buf(), Some(memory.clone()));
        m.start_memory();
        m
    };
    std::fs::write(dir.path().join("old.wav"), b"was there").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    drop(start());
    std::thread::sleep(Duration::from_millis(50));
    std::fs::write(dir.path().join("new.wav"), b"came while closed").unwrap();
    let mut m = start();
    m.look();
    m.pass(4000, 250);
    assert_eq!(m.arrived.keys().collect::<Vec<_>>(), [&dir.path().join("new.wav")]);
}

/// A virus scanner has the memory open while it is saved.
#[cfg(windows)]
#[test]
fn a_scanner_only_delays_saving_what_was_seen() {
    use std::os::windows::fs::OpenOptionsExt;
    let data = tempfile::tempdir().unwrap();
    let file = data.path().join("folder-watch.json");
    let of = |folder: &str| Memory { folder: folder.into(), ..Default::default() };
    of("one").save(&file).unwrap();
    let scanner = std::fs::OpenOptions::new().read(true).share_mode(1).open(&file).unwrap();
    std::thread::scope(|s| {
        let save = s.spawn(|| of("two").save(&file));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!save.is_finished(), "it has to wait for the scanner");
        drop(scanner);
        save.join().unwrap().unwrap();
    });
    assert!(Memory::load(&file, Path::new("two")).is_some());
    assert_eq!(std::fs::read_dir(data.path()).unwrap().count(), 1, "nothing stays beside it");
}

/// A virus scanner has the memory open when the watch is switched off.
#[cfg(windows)]
#[test]
fn a_scanner_only_delays_forgetting_the_names() {
    use std::os::windows::fs::OpenOptionsExt;
    let (data, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let memory = data.path().join("folder-watch.json");
    let mut w = WorkerHandle::spawn();
    w.watch_memory = Some(memory.clone());
    w.configure_folder_watch(&FolderWatchConfig { input_dir: dir.path().to_string_lossy().into_owned(), enabled: true, ..Default::default() });
    let scanner = loop {
        match std::fs::OpenOptions::new().read(true).share_mode(1).open(&memory) {
            Ok(file) => break file,
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    w.configure_folder_watch(&FolderWatchConfig::default());
    assert!(memory.exists(), "control: it is held");
    drop(scanner);
    until("the names are gone", || !memory.exists());
}

#[cfg(test)]
fn until(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < end, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A long pause in a copy over a slow network: the header says there is more to come.
#[test]
fn a_file_that_ends_too_early_is_waited_for() {
    let dir = tempfile::tempdir().unwrap();
    let whole = dir.path().join("whole.wav");
    crate::audio::write_wav_16k(&whole, &[0.1; 16_000]).unwrap();
    let bytes = std::fs::read(&whole).unwrap();
    std::fs::remove_file(&whole).unwrap();
    let (w, _cfg) = watching(dir.path());
    std::fs::write(dir.path().join("a.wav"), &bytes[..9000]).unwrap();
    assert!(found(&w, 5).is_empty());
    std::fs::write(dir.path().join("a.wav"), &bytes).unwrap();
    assert_eq!(arrived(&w, 1, 1), ["a.wav"]);
}

#[test]
fn headers_tell_whether_a_file_is_complete() {
    let early = |bytes: &[u8]| ends_early(&mut std::io::Cursor::new(bytes), bytes.len() as u64).unwrap();
    let boxed = |kind: &[u8], size: u32| [&size.to_be_bytes()[..], kind, &vec![7; size as usize - 8]].concat();
    let mp4 = [boxed(b"ftyp", 24), boxed(b"mdat", 300), boxed(b"moov", 90)].concat();
    let mut large = [&1u32.to_be_bytes()[..], b"mdat", &316u64.to_be_bytes(), &[7; 300]].concat();
    large.extend(boxed(b"moov", 50));
    // EBML header with 3 bytes, then a segment of 200 bytes.
    let mkv = [&[0x1A, 0x45, 0xDF, 0xA3, 0x83, 1, 2, 3, 0x18, 0x53, 0x80, 0x67, 0x40, 200][..], &[7; 200]].concat();
    for whole in [&mp4, &large, &mkv] {
        assert!(!early(whole));
        for cut in (20..whole.len()).step_by(7) {
            assert!(early(&whole[..cut]), "{cut} of {}", whole.len());
        }
    }
    // Explorer reserves the whole size first, so the rest is zeros.
    let mut reserved = mp4.clone();
    reserved[324..].fill(0);
    assert!(early(&reserved));
    // Recorders that never learn the size, and files that aren't what they are called.
    let mut live = mkv.clone();
    live[12..14].copy_from_slice(&[0x7F, 0xFF]);
    for unknown in [&b"RIFF\0\0\0\0WAVEfmt "[..], b"RIFF\xff\xff\xff\xffWAVEfmt ", b"RIFF\x24\xf0\xff\x7fWAVEfmt ", &live[..90], b"recording", b"", b"RIFF recording"] {
        assert!(!early(unknown), "{unknown:?}");
    }
    assert!(early(b"RIFF\xff\0\0\0WAVEfmt "));
}

#[test]
fn a_watched_folder_that_comes_back_works_again() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("in");
    std::fs::create_dir(&dir).unwrap();
    let (mut w, cfg) = watching(&dir);
    std::fs::remove_dir(&dir).unwrap();
    until("the watcher lets go of the deleted folder's name", || std::fs::create_dir(&dir).is_ok());
    // Changing any watch setting calls this again.
    w.configure_folder_watch(&cfg);
    std::fs::write(dir.join("a.wav"), b"recording").unwrap();
    next_recording(&w);
}

/// A network drive that is gone for a while: files that arrived meanwhile are found.
#[test]
fn files_that_arrive_while_a_folder_is_away_are_found() {
    let root = tempfile::tempdir().unwrap();
    let (dir, away) = (root.path().join("in"), root.path().join("away"));
    let (w, _cfg) = watching(&dir);
    let missing = arrived(&w, 1, 1);
    assert!(missing.len() == 1 && missing[0].contains("Can't reach"), "{missing:?}");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("done.wav"), b"queued").unwrap();
    let back = arrived(&w, 2, 1);
    assert!(back.len() == 2 && back[0].contains("WatchRestored") && back[1] == "done.wav", "{back:?}");
    std::fs::create_dir(&away).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let gone = arrived(&w, 1, 1);
    assert!(gone.len() == 1 && gone[0].contains("Can't reach"), "{gone:?}");
    std::fs::write(away.join("new.wav"), b"new").unwrap();
    std::fs::rename(&away, &dir).unwrap();
    let got = arrived(&w, 2, 1);
    assert!(got.len() == 2 && got[0].contains("WatchRestored") && got[1] == "new.wav", "{got:?}");
}

/// The names of the recordings are the user's. They go when the watch is switched off, also if
/// the watcher was about to save them, and an old folder's never replace those of the new one.
#[test]
fn switching_off_leaves_no_names_behind() {
    let (data, one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let memory = data.path().join("folder-watch.json");
    let at = |dir: &Path, enabled| FolderWatchConfig { input_dir: dir.to_string_lossy().into_owned(), enabled, ..Default::default() };
    let mut w = WorkerHandle::spawn();
    w.watch_memory = Some(memory.clone());
    for round in 0..12 {
        w.configure_folder_watch(&at(one.path(), true));
        let end = Instant::now() + Duration::from_secs(20);
        while !memory.exists() {
            assert!(Instant::now() < end, "nothing is remembered");
            std::thread::sleep(Duration::from_millis(5));
        }
        for n in 0..5 {
            std::fs::write(one.path().join(format!("{round}-{n}.wav")), b"recording").unwrap();
        }
        w.configure_folder_watch(&at(two.path(), true));
        // At once, before the new folder has answered.
        for wait in [0, 300] {
            std::thread::sleep(Duration::from_millis(wait));
            assert!(Memory::load(&memory, one.path()).is_none(), "round {round}: the old folder's names after {wait} ms");
        }
        std::fs::write(two.path().join(format!("{round}.wav")), b"recording").unwrap();
        w.configure_folder_watch(&at(two.path(), false));
        // A real virus scanner can hold it for a moment. Once gone, it stays gone.
        until("the names are gone", || !memory.exists());
        std::thread::sleep(Duration::from_millis(300));
        assert!(!memory.exists(), "round {round}: {}", std::fs::read_to_string(&memory).unwrap_or_default());
    }
}

#[test]
fn a_temporary_name_is_queued_once_under_its_final_name() {
    let dir = tempfile::tempdir().unwrap();
    let (w, _cfg) = watching(dir.path());
    std::fs::write(dir.path().join("a.mp4.part"), b"recording").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    std::fs::rename(dir.path().join("a.mp4.part"), dir.path().join("a.mp4")).unwrap();
    assert_eq!(arrived(&w, 1, 1), ["a.mp4"]);
}

/// Sync tools (OneDrive pinning, backup flags) touch attributes after a file
/// lands. That must not queue the same recording again; new content must.
#[test]
fn attribute_changes_do_not_requeue_a_watched_file() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut worker = WorkerHandle::spawn();
    let cfg = FolderWatchConfig {
        input_dir: dir.path().to_string_lossy().into_owned(),
        enabled: true,
        ..Default::default()
    };
    worker.configure_folder_watch(&cfg);
    let path = dir.path().join("call.wav");
    std::fs::write(&path, b"recording")?;
    let detected = |e: WorkerEvent| matches!(e, WorkerEvent::FolderWatchFileDetected { path: ref p, .. } if p == &path);
    assert!(detected(worker.evt_rx.recv_timeout(Duration::from_secs(60))?));
    for readonly in [true, false] {
        let mut perms = std::fs::metadata(&path)?.permissions();
        perms.set_readonly(readonly);
        std::fs::set_permissions(&path, perms)?;
    }
    // A timestamp-only touch of the same bytes.
    let file = std::fs::OpenOptions::new().write(true).open(&path)?;
    file.set_modified(std::time::SystemTime::now() + Duration::from_secs(10))?;
    drop(file);
    let again = worker.evt_rx.recv_timeout(Duration::from_millis(2500));
    assert!(again.is_err(), "queued again after an attribute or timestamp change: {again:?}");
    // A new recording of exactly the same size must still queue.
    std::fs::write(&path, b"rec0rding")?;
    assert!(detected(worker.evt_rx.recv_timeout(Duration::from_secs(60))?));
    // Same size and the same time (FAT drives, copies that keep times): content decides.
    let kept_time = std::fs::metadata(&path)?.modified()?;
    std::fs::write(&path, b"rec1rding")?;
    let file = std::fs::OpenOptions::new().write(true).open(&path)?;
    file.set_modified(kept_time)?;
    drop(file);
    assert!(detected(worker.evt_rx.recv_timeout(Duration::from_secs(60))?));
    std::fs::write(&path, b"a new recording")?;
    assert!(detected(worker.evt_rx.recv_timeout(Duration::from_secs(60))?));
    Ok(())
}

/// A burst of changes can overflow Windows' buffer. notify then only says to look again.
#[test]
fn files_missed_in_a_burst_are_found_by_a_rescan() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let old = dir.path().join("before.wav");
    std::fs::write(&old, b"already here")?;
    std::fs::File::options().write(true).open(&old)?.set_modified(std::time::SystemTime::now() - Duration::from_secs(60))?;
    std::thread::sleep(Duration::from_millis(1100));
    let (tx, rx) = unbounded();
    let (events, detected) = unbounded();
    let mut looking = Monitor::new(events, 1, dir.path().to_path_buf(), None);
    looking.look();
    let thread = std::thread::spawn(move || monitor(rx, looking));
    let missed = dir.path().join("missed.wav");
    std::fs::write(&missed, b"recording")?;
    std::fs::write(dir.path().join("notes.txt"), b"text")?;
    let mut events = Vec::new();
    for _ in 0..2 {
        tx.send(Ok(Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan)))?;
        // Found once; a second rescan must not queue it again.
        let patience = if events.is_empty() { Duration::from_secs(60) } else { quiet() + Duration::from_secs(1) };
        events.extend(detected.recv_timeout(patience));
    }
    drop(tx);
    thread.join().unwrap();
    let paths: Vec<_> = events
        .into_iter()
        .chain(detected.iter())
        .map(|e| match e {
            WorkerEvent::FolderWatchFileDetected { path, .. } => path,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(paths, [missed]);
    Ok(())
}

/// A busy PC may take its first look at the folder well after watching was switched on.
#[test]
fn a_file_saved_before_a_late_first_look_is_new() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = (dir.path().join("old.wav"), dir.path().join("new.wav"));
    std::fs::write(&old, b"was there").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let (events, _keep) = unbounded();
    let mut monitor = Monitor::new(events, 0, dir.path().to_path_buf(), None);
    std::thread::sleep(FIRST_LOOK + Duration::from_millis(50));
    std::fs::write(&new, b"just saved").unwrap();
    monitor.look();
    assert_eq!(monitor.pending.keys().collect::<Vec<_>>(), [&new]);
}
