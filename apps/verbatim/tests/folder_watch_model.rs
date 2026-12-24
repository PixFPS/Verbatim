//! Random days of a watched folder, in the whole app: files come, change names, are swapped,
//! overwritten, deleted and moved, the folder goes away, and the app is closed and opened.
//! Every recording must be transcribed once, and its text must belong to it.
mod common;
#[path = "common/watched.rs"]
mod watched;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use verbatim::storage::{JobStatus, TranscriptionJobRecord};
use verbatim::worker::recording::{Recording, WITHOUT_IDS};
use verbatim::worker::watch::{LATE_MS, QUIET_MS};
use watched::*;

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }
}

/// Scanners hold a file for a moment. Windows also doesn't rename a folder while a file in it
/// is read, and on a busy PC FFprobe alone takes seconds to start.
#[track_caller]
fn again<T>(mut act: impl FnMut() -> std::io::Result<T>) -> T {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        match act() {
            Ok(done) => return done,
            Err(error) => assert!(std::time::Instant::now() < end, "still not possible: {error}"),
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

struct Day {
    rng: Rng,
    folder: PathBuf,
    /// Another folder on the same drive.
    aside: PathBuf,
    /// The folder's name while it is away.
    away: PathBuf,
    is_away: bool,
    /// Which recording is at which name in the watched folder, and in the other one.
    inside: HashMap<String, i16>,
    outside: HashMap<String, i16>,
    made: i16,
    /// They got their place in the folder while the app couldn't see it, so it asks.
    asked: HashSet<i16>,
    samples: HashMap<(u64, u64), i16>,
    log: Vec<String>,
    /// Without file numbers, one that comes back can't be told from a new copy.
    ids: bool,
}

impl Day {
    fn here(&self, name: &str) -> PathBuf {
        if self.is_away { &self.away } else { &self.folder }.join(name)
    }

    fn number(&self, job: &TranscriptionJobRecord) -> i16 {
        let recording = job.recording.as_ref().unwrap();
        self.samples[&(recording.len, recording.sample.unwrap())]
    }

    fn any(&mut self) -> Option<String> {
        let mut names: Vec<_> = self.inside.keys().cloned().collect();
        names.sort();
        (!names.is_empty()).then(|| names[self.rng.below(names.len())].clone())
    }

    fn create(&mut self, name: String) {
        self.made += 1;
        let n = self.made;
        // Many have the same length.
        let bytes = wav_bytes(1 + self.rng.below(2), n);
        let path = self.here(&name);
        again(|| std::fs::write(&path, &bytes));
        let recording = again(|| Recording::of(&path));
        self.samples.insert((recording.len, recording.sample.unwrap()), n);
        self.log.push(format!("{n} is {name}"));
        // In place of one that the app asks about, the question can be about this one.
        if self.inside.insert(name, n).is_some_and(|before| self.asked.contains(&before)) {
            self.asked.insert(n);
        }
    }

    fn change(&mut self) {
        let free = format!("{}.wav", ["a", "b", "c", "d", "e", "f"][self.rng.below(6)]);
        let Some(name) = self.any() else { return self.create(free) };
        let path = self.here(&name);
        match self.rng.below(12) {
            // A new one, or one over another.
            0..=3 => self.create(free),
            4 | 5 if free != name => {
                let to = self.here(&free);
                again(|| std::fs::rename(&path, &to));
                let n = self.inside.remove(&name).unwrap();
                self.log.push(format!("{n}: {name} to {free}"));
                self.inside.insert(free, n);
            }
            6 => {
                let other = self.any().unwrap();
                if other != name {
                    let between = ["x.tmp", "x.wav"][self.rng.below(2)];
                    let (to, between) = (self.here(&other), self.here(between));
                    again(|| std::fs::rename(&path, &between));
                    again(|| std::fs::rename(&to, &path));
                    again(|| std::fs::rename(&between, &to));
                    let (a, b) = (self.inside[&name], self.inside[&other]);
                    self.log.push(format!("swap {a} and {b}: {name}, {other}"));
                    self.inside.insert(name, b);
                    self.inside.insert(other, a);
                }
            }
            7 => {
                again(|| std::fs::remove_file(&path));
                self.log.push(format!("delete {name}"));
                self.inside.remove(&name);
            }
            8 if self.ids => {
                let n = self.inside.remove(&name).unwrap();
                let to = format!("{n}.wav");
                let target = self.aside.join(&to);
                again(|| std::fs::rename(&path, &target));
                self.log.push(format!("{n}: {name} moved out"));
                self.outside.insert(to, n);
            }
            9 => {
                let Some(from) = self.outside.keys().min().cloned() else { return };
                let (source, target) = (self.aside.join(&from), self.here(&free));
                again(|| std::fs::rename(&source, &target));
                let n = self.outside.remove(&from).unwrap();
                self.log.push(format!("{n}: back as {free}"));
                self.inside.insert(free, n);
            }
            10 => {
                again(|| std::fs::File::options().write(true).open(&path)?.set_modified(std::time::SystemTime::now()));
                self.log.push(format!("touch {name}"));
            }
            _ => {
                let mut flags = std::fs::metadata(&path).unwrap().permissions();
                for on in [true, false] {
                    flags.set_readonly(on);
                    again(|| std::fs::set_permissions(&path, flags.clone()));
                }
                self.log.push(format!("read-only and back {name}"));
            }
        }
    }

    /// Waits until the watcher knows about every recording, except those it asked about.
    /// Windows tells about the last changes a moment later, on a busy PC much later.
    fn until_noticed(&self, w: &mut common::Window) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let unseen = |(name, n): &(&String, &i16)| !self.asked.contains(n) && !is_noticed(&self.here(name));
        while let Some((name, n)) = self.inside.iter().find(unseen) {
            assert!(std::time::Instant::now() < end, "{n} at {name} was never noticed: {}\n{:?}", self.log.join("\n"), memory());
            wait(w, 0.05);
        }
    }

    fn away_or_back(&mut self) {
        let (from, to) = if self.is_away { (&self.away, &self.folder) } else { (&self.folder, &self.away) };
        again(|| std::fs::rename(from, to));
        self.is_away = !self.is_away;
        self.log.push(format!("folder away: {}", self.is_away));
    }
}

/// Answers the question about arrivals, if it is there.
fn answer(w: &mut common::Window, transcribe: bool) {
    // A finished job can open Review at any moment, which doesn't show the question.
    loop {
        w.click("Projects");
        let asked = w.texts().iter().any(|t| t.ends_with("while Verbatim was closed"));
        if !asked || w.click_if_shown(if transcribe { "Transcribe" } else { "Dismiss" }) {
            return;
        }
    }
}

/// Presses Retry on what a restart interrupted, and on what failed while the folder was away.
fn retry(w: &mut common::Window) {
    let jobs = w.app.headless_jobs().to_vec();
    let ended = |j: &TranscriptionJobRecord| match j.status {
        JobStatus::Canceled => true,
        JobStatus::Failed => j.recording.as_ref().unwrap().find(Path::new(&j.source_path)).is_some(),
        _ => false,
    };
    for job in jobs.iter().filter(|j| ended(j)) {
        let same = |j: &&TranscriptionJobRecord| j.id != job.id && j.recording == job.recording;
        if !jobs.iter().filter(same).any(|j| !ended(j) || j.created_at > job.created_at) {
            w.app.headless_retry(&job.id);
        }
    }
}

fn day(seed: u64) {
    let (api, root) = (api(), tempfile::tempdir().unwrap());
    let at = |n: &str| root.path().join(n);
    for name in ["watched", "aside"] {
        std::fs::create_dir(at(name)).unwrap();
    }
    let (_g, _data) = setup(&api, &at("watched"));
    let quiet = QUIET_MS.load(Ordering::SeqCst) as f32 / 1000.0;
    // Every other day the user turns down what arrived while the app was closed.
    let transcribe = seed % 2 == 0;
    let ids = seed % 4 < 2;
    WITHOUT_IDS.store(!ids, Ordering::SeqCst);
    // On some days the watcher often gets its turn late.
    LATE_MS.store(if seed % 3 == 0 { 500 } else { 0 }, Ordering::SeqCst);
    let mut day = Day {
        rng: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
        folder: at("watched"), aside: at("aside"), away: at("away"), is_away: false,
        inside: HashMap::new(), outside: HashMap::new(), made: 0, asked: HashSet::new(), samples: HashMap::new(), log: vec![], ids,
    };
    let mut w = open();
    // Most jobs wait for a while, so much can happen to their files.
    api.hold.store(true, Ordering::SeqCst);
    for _ in 0..45 {
        let back = day.is_away && day.rng.below(4) == 0;
        match if back { 2 } else { day.rng.below(20) } {
            0 | 1 => {
                if !day.is_away {
                    day.until_noticed(&mut w);
                }
                day.log.push("close".into());
                let queued: HashSet<_> = w.app.headless_jobs().iter().map(|j| day.number(j)).collect();
                close(w);
                let before = if day.is_away { HashMap::new() } else { day.inside.clone() };
                for _ in 0..day.rng.below(4) {
                    day.change();
                }
                let moved = day.inside.iter().filter(|(name, n)| before.get(*name) != Some(n)).map(|(_, n)| *n);
                day.asked.extend(moved.filter(|n| !queued.contains(n)));
                w = open();
                day.log.push("open".into());
                if day.rng.below(2) == 0 {
                    retry(&mut w);
                }
            }
            2 => day.away_or_back(),
            3 | 4 => {
                // Long enough to be found.
                wait(&mut w, quiet * 10.0);
                answer(&mut w, transcribe);
            }
            5 => {
                // The jobs so far get their turn.
                api.hold.store(false, Ordering::SeqCst);
                wait(&mut w, quiet * 3.0);
                api.hold.store(true, Ordering::SeqCst);
            }
            _ => day.change(),
        }
        let pause = [0.0, quiet, quiet * 3.0, quiet * 5.0][day.rng.below(4)];
        wait(&mut w, pause);
    }
    api.hold.store(false, Ordering::SeqCst);
    if day.is_away {
        day.away_or_back();
    }
    let wanted: Vec<_> = day.inside.values().copied().filter(|n| transcribe || !day.asked.contains(n)).collect();
    // A change that Windows didn't report is found by the next look at the folder, and a file
    // that changed again and again is waited for longer. Then some more time for extra jobs.
    let (mut rounds, mut more) = (0, 2);
    while more > 0 && rounds < 80 {
        wait(&mut w, quiet * 10.0);
        answer(&mut w, transcribe);
        retry(&mut w);
        rounds += 1;
        let jobs = w.app.headless_jobs();
        let ended = jobs.iter().all(|j| !matches!(j.status, JobStatus::Queued | JobStatus::Running));
        let done = |n: &i16| jobs.iter().any(|j| j.status == JobStatus::Completed && day.number(j) == *n);
        if ended && wanted.iter().all(done) {
            more -= 1;
        }
    }

    let mut times: HashMap<i16, usize> = HashMap::new();
    let story = || format!("seed {seed}\n{}\njobs: {:?}", day.log.join("\n"),
        jobs().iter().map(|j| {
            let n = j.recording.as_ref().and_then(|r| day.samples.get(&(r.len, r.sample?)));
            (n, Path::new(&j.source_path).file_name().map(|n| n.to_owned()), j.status, j.error.clone())
        }).collect::<Vec<_>>());
    for job in jobs().iter().filter(|j| j.status == JobStatus::Completed) {
        let n = day.number(job);
        assert_eq!(text(job), format!("recording {n}"), "{}", story());
        *times.entry(n).or_default() += 1;
    }
    for (n, times) in &times {
        assert_eq!(*times, 1, "recording {n} was transcribed more than once: {}", story());
    }
    for n in &wanted {
        assert!(times.contains_key(n), "recording {n} was never transcribed: {}", story());
    }
    println!("seed {seed}: {} recordings, {} transcribed, {} jobs", day.made, times.len(), jobs().len());
    close(w);
}

#[test]
fn every_recording_is_transcribed_once_with_its_own_text() {
    QUIET_MS.store(150, Ordering::SeqCst);
    let seeds = std::env::var("SEEDS").unwrap_or("1..4".into());
    let (from, to) = seeds.split_once("..").unwrap();
    for seed in from.parse().unwrap()..to.parse().unwrap() {
        day(seed);
    }
}
