//! Keeps the pages in line with the files they show. Another copy of the app, on this PC or on
//! another one with the same folder, may change them, and so may this one on another page.
//! Every page that shows a file asks here whether to read it again.
//!
//! A project can be on a drive that takes seconds to answer, or doesn't. So the pages never touch
//! its files while they draw: [`Reading`] looks and reads behind the window, [`Same`] compares two
//! paths there, and what follows a click goes through [`Later`]. [`super::rules`] lists what breaks
//! this rule.
use crate::own_file::{self, Found, SAVES};
use crate::ui::later::Later;
use anyhow::anyhow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime};

/// How often a page on the screen looks.
pub const EVERY: Duration = Duration::from_secs(1);

/// Differs after every save. `None` when there is no such file.
pub type Stamp = Option<(u64, SystemTime)>;

/// An error if nobody can tell right now.
pub fn stamp(file: &Path) -> std::io::Result<Stamp> {
    match fs::metadata(file) {
        Ok(meta) => Ok(Some((meta.len(), meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)))),
        Err(_) if own_file::is_missing(file) => Ok(None),
        Err(e) => Err(e),
    }
}

/// When to look again after a look that took this long. On a slow drive less often.
pub fn next(took: Duration, at_least: Duration) -> Instant {
    Instant::now() + (took * 20).clamp(at_least, Duration::from_secs(10).max(at_least))
}

/// One or a few small files in the app's own folder on this PC, looked at while drawing. For all
/// others there is [`Reading`].
#[derive(Default)]
pub struct Follow {
    seen: Option<Vec<(PathBuf, Stamp)>>,
    next: Option<Instant>,
    /// How often this copy had saved something by then. Its own saves show at once.
    saves: u64,
    /// One of the files couldn't be read, see [`Follow::again`].
    again: bool,
}

impl Follow {
    /// Whether these are other files than last time or something changed in them. Then the page
    /// reads them again.
    pub fn changed(&mut self, files: &[PathBuf]) -> bool {
        let same = self.seen.as_ref().is_some_and(|seen| seen.iter().map(|s| &s.0).eq(files));
        let saves = SAVES.load(Ordering::Relaxed);
        if same && saves == self.saves && self.next.is_some_and(|next| Instant::now() < next) {
            return false;
        }
        self.saves = saves;
        let began = Instant::now();
        // Out of reach for a moment is not a change.
        let before = |i: usize| if same { self.seen.as_ref().and_then(|seen| seen[i].1) } else { None };
        let now: Vec<_> = files.iter().enumerate().map(|(i, f)| (f.clone(), stamp(f).unwrap_or_else(|_| before(i)))).collect();
        self.next = Some(next(began.elapsed(), Duration::ZERO));
        let changed = std::mem::take(&mut self.again) || self.seen.as_ref() != Some(&now);
        self.seen = Some(now);
        changed
    }
    /// The page couldn't read a file just now ([`own_file::Found::Busy`]). It keeps what it
    /// shows, and [`changed`](Self::changed) says yes again in a second.
    pub fn again(&mut self) {
        self.again = true;
        self.next = Some(Instant::now() + EVERY);
    }
}

/// A file that a page shows. It is looked at and read behind the window, however long its drive
/// takes, and the page gets it once when it is there.
pub struct Reading<T> {
    file: Option<PathBuf>,
    /// How the file was when it was last read.
    seen: Option<Stamp>,
    next: Option<Instant>,
    /// How often this copy had saved something by then. Its own saves show at once.
    saves: u64,
    /// It couldn't be read, so it is read again even if nothing changes.
    again: bool,
    running: Option<Later<Looked<T>>>,
}

struct Looked<T> {
    stamp: Stamp,
    /// `None` if it is as it was, or out of reach for a moment.
    read: Option<Found<T>>,
    took: Duration,
}

impl<T> Default for Reading<T> {
    fn default() -> Self {
        Self { file: None, seen: None, next: None, saves: 0, again: false, running: None }
    }
}

impl<T: Send + 'static> Reading<T> {
    /// What `read` made of the file, each time it is another one than last time or something
    /// changed in it. After [`Found::Busy`] it is read again in a second; what is shown stays.
    pub fn poll(&mut self, file: &Path, ctx: &egui::Context, read: impl FnOnce(&Path) -> Found<T> + Send + 'static) -> Option<Found<T>> {
        if self.file.as_deref() != Some(file) {
            *self = Self { file: Some(file.into()), ..Self::default() };
        }
        if self.running.is_none() {
            let saves = SAVES.load(Ordering::Relaxed);
            let asked = self.next.is_none() || saves != self.saves;
            if !asked && self.next.is_some_and(|next| Instant::now() < next) {
                return None;
            }
            self.saves = saves;
            let (file, seen, again, ctx) = (file.to_path_buf(), self.seen, self.again, ctx.clone());
            let look = move || {
                let began = Instant::now();
                let stamp = stamp(&file);
                let changed = again || match &stamp {
                    Ok(now) => seen != Some(*now),
                    // Out of reach for a moment is not a change.
                    Err(_) => seen.is_none(),
                };
                let read = changed.then(|| read(&file));
                if read.is_some() {
                    ctx.request_repaint();
                }
                Looked { stamp: stamp.ok().or(seen).flatten(), read, took: began.elapsed() }
            };
            // Someone waits for the first one and for what was just saved.
            self.running = Some(if asked { Later::start(look) } else { Later::look(look) });
        }
        let done = self.running.as_mut()?.poll()?;
        self.running = None;
        let Ok(Looked { stamp, read, took }) = done else {
            self.next = Some(next(Duration::ZERO, EVERY));
            return Some(Found::Damaged(anyhow!("Reading it stopped unexpectedly")));
        };
        self.seen = Some(stamp);
        self.next = Some(next(took, Duration::ZERO));
        self.again = matches!(read, Some(Found::Busy(_)));
        if self.again {
            self.next = Some(next(took, EVERY));
        }
        read
    }

    /// Nothing is known about the file yet, because its drive is still answering.
    pub fn is_first(&self) -> bool {
        self.seen.is_none() && self.running.is_some()
    }

    /// This page has just saved the file itself. What was being read is older than that.
    pub fn saved_here(&mut self) {
        (self.running, self.next) = (None, None);
    }
}

/// Whether two paths lead to the same file. Asked once behind the window for every two.
#[derive(Default)]
pub struct Same {
    asked: Option<(PathBuf, PathBuf)>,
    running: Option<Later<bool>>,
    answer: bool,
}

impl Same {
    /// `None` until it is known.
    pub fn ask(&mut self, a: &Path, b: &Path, ctx: &egui::Context) -> Option<bool> {
        if a == b {
            return Some(true);
        }
        if self.asked.as_ref().is_none_or(|(old_a, old_b)| old_a != a || old_b != b) {
            let (a, b, ctx) = (a.to_path_buf(), b.to_path_buf(), ctx.clone());
            self.asked = Some((a.clone(), b.clone()));
            self.running = Some(Later::start(move || {
                let same = crate::project::same_file(&a, &b);
                ctx.request_repaint();
                same
            }));
        }
        if let Some(running) = &mut self.running {
            self.answer = running.poll()?.unwrap_or(false);
            self.running = None;
        }
        Some(self.answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::later::wait_only;

    fn text(file: &Path) -> Found<String> {
        own_file::sort(file, fs::read_to_string(file).map_err(Into::into))
    }

    #[test]
    fn a_file_is_read_when_it_changes_and_never_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let (file, ctx) = (dir.path().join("a.txt"), egui::Context::default());
        fs::write(&file, "one").unwrap();
        let mut it = Reading::default();
        assert!(matches!(it.poll(&file, &ctx, text), Some(Found::Here(t)) if t == "one"));
        it.next = None;
        assert!(it.poll(&file, &ctx, |_| panic!("nothing changed")).is_none());
        fs::write(&file, "three").unwrap();
        it.next = None;
        assert!(matches!(it.poll(&file, &ctx, text), Some(Found::Here(t)) if t == "three"));

        // A drive that doesn't answer.
        wait_only(Some(Duration::ZERO));
        fs::write(&file, "seven").unwrap();
        fs::write(&file, "seventy").unwrap();
        it.next = None;
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let slow = move |file: &Path| { let _ = wait.recv(); text(file) };
        assert!(it.poll(&file, &ctx, slow).is_none() && !it.is_first());
        for _ in 0..3 {
            assert!(it.poll(&file, &ctx, |_| panic!("asked again before the first answer")).is_none());
        }
        go.send(()).unwrap();
        let read = loop {
            if let Some(read) = it.poll(&file, &ctx, text) { break read }
            std::thread::yield_now();
        };
        assert!(matches!(read, Found::Here(t) if t == "seventy"));

        // Another file is another matter, and says that nothing is known yet.
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let slow = move |file: &Path| { let _ = wait.recv(); text(file) };
        let other = dir.path().join("b.txt");
        assert!(it.poll(&other, &ctx, slow).is_none() && it.is_first());
        // Saved here meanwhile: what was being read is too old.
        fs::write(&other, "ours").unwrap();
        it.saved_here();
        drop(go);
        wait_only(None);
        assert!(matches!(it.poll(&other, &ctx, text), Some(Found::Here(t)) if t == "ours"));
    }

    #[test]
    fn two_paths_are_compared_once() {
        let dir = tempfile::tempdir().unwrap();
        let (file, ctx, mut same) = (dir.path().join("a.txt"), egui::Context::default(), Same::default());
        fs::write(&file, "").unwrap();
        let other = dir.path().join("A.TXT");
        assert_eq!(same.ask(&file, &other, &ctx), Some(true));
        assert_eq!(same.ask(&file, &dir.path().join("b.txt"), &ctx), Some(false));
        assert_eq!(same.ask(&file, &file, &ctx), Some(true));
        wait_only(Some(Duration::ZERO));
        let first = same.ask(&file, &other, &ctx);
        let known = first.or_else(|| loop {
            if let Some(same) = same.ask(&file, &other, &ctx) { break Some(same) }
        });
        wait_only(None);
        assert_eq!(known, Some(true));
    }
}
