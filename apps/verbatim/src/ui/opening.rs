//! Opening a project, which can be on a drive that takes long to answer, and everything else
//! that the window goes on after without waiting for it.
use super::later::{Later, Stopped, SOON};
use super::{closing, damaged::Damaged, ActiveTab, VerbatimApp};
use crate::project::{same_file, Project};
use egui::Context;
use speech_core::errors::explain;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Work on another thread and what comes after it.
pub(super) struct Behind {
    /// True once it is done.
    go_on: Box<dyn FnMut(&mut VerbatimApp) -> bool>,
    /// It writes or deletes files, so the app doesn't close in the middle of it.
    writes: bool,
}
type Next = Box<dyn FnOnce(&mut VerbatimApp)>;

/// The project that opens as soon as it is read. Only the last one asked for does.
pub(super) struct Opening {
    number: u64,
    pub(super) path: PathBuf,
    /// What was asked to be shown in it.
    next: Vec<Next>,
    /// Not begun: the open project has to be on disk first.
    waits: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum How {
    /// Someone asked for it, so it is shown.
    Now,
    /// The one from the last time. The window is there before a slow drive has answered.
    AtStart,
    /// The copy beside a damaged file.
    Backup,
}

enum Read {
    /// And whether it is the file that was open already.
    Project(Box<Project>, bool),
    Missing,
    Failed(String, Option<Damaged>),
}

fn read(path: &Path, how: How, open: Option<PathBuf>) -> Read {
    if how == How::AtStart && !path.exists() {
        return Read::Missing;
    }
    let project = match how {
        How::Now => Project::open_or_import(path),
        How::AtStart => Project::load(path),
        How::Backup => Project::open_backup(path),
    };
    match project {
        Ok(project) => Read::Project(Box::new(project), open.is_some_and(|open| same_file(&open, path))),
        Err(e) => match how {
            How::Now => Read::Failed(format!("Could not open project: {}", explain(&e)), Damaged::check(path)),
            How::AtStart => Read::Failed(format!("Could not open project: {e:#}"), Damaged::check(path)),
            How::Backup => Read::Failed(format!("Could not open the backup: {e:#}"), None),
        },
    }
}

impl VerbatimApp {
    /// Does `work` on another thread and `then` in the window. That is in this same frame if a
    /// moment is enough, as with a disk in this PC.
    pub(super) fn behind<T: Send + 'static>(&mut self, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut Self, Result<T, Stopped>) + 'static) {
        self.after(false, Later::start(work), then);
    }

    /// The same for work that writes or deletes files. The app only closes after it.
    pub(super) fn write_behind<T: Send + 'static>(&mut self, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut Self, Result<T, Stopped>) + 'static) {
        self.after(true, Later::start(work), then);
    }

    /// Files are being written or deleted.
    pub(super) fn is_writing(&self) -> bool {
        self.behind.iter().any(|b| b.writes)
    }

    fn after<T: Send + 'static>(&mut self, writes: bool, mut later: Later<T>, then: impl FnOnce(&mut Self, Result<T, Stopped>) + 'static) {
        if let Some(done) = later.poll() {
            return then(self, done);
        }
        let mut then = Some(then);
        let go_on = Box::new(move |app: &mut Self| {
            let Some(done) = later.poll() else { return false };
            if let Some(then) = then.take() {
                then(app, done);
            }
            true
        });
        self.behind.push(Behind { go_on, writes });
    }

    /// Runs in every frame, also while the window is minimized.
    pub(super) fn poll_behind(&mut self, ctx: Option<&Context>) {
        for mut task in std::mem::take(&mut self.behind) {
            if !(task.go_on)(self) {
                self.behind.push(task);
            }
        }
        if let (Some(ctx), false) = (ctx, self.behind.is_empty()) {
            ctx.request_repaint_after(SOON);
        }
    }

    /// Before the app closes: files that are being written are whole. A drive that is gone gets
    /// `at_most` this long.
    pub(super) fn finish_behind(&mut self, at_most: Duration) {
        let start = std::time::Instant::now();
        while self.is_writing() && start.elapsed() < at_most {
            self.poll_behind(None);
            if self.is_writing() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// Returns false if the project didn't open. One on a slow drive is shown later.
    pub(super) fn open_project_path(&mut self, path: PathBuf) -> bool {
        self.open(path, How::Now)
    }

    pub(super) fn open(&mut self, path: PathBuf, how: How) -> bool {
        // What was asked to be shown in it, before the open project was on disk.
        let next = self.opening.take_if(|o| o.waits && o.path == path).map(|o| o.next).unwrap_or_default();
        self.openings += 1;
        let number = self.openings;
        if how != How::AtStart {
            if let Err(unsaved) = self.project_is_saved() {
                let slow = matches!(unsaved, closing::Unsaved::Slow { .. });
                self.closing.ask(unsaved, closing::Then::Open(path.clone(), how));
                self.opening = slow.then_some(Opening { number, path, next, waits: true });
                return slow;
            }
        }
        // Until the other one is read, only what someone changes meanwhile has to be saved.
        self.closing.saved_as_it_is(self.workbench.project.as_ref());
        self.opening = Some(Opening { number, path: path.clone(), next, waits: false });
        let (open, file) = (self.open_path(), self.open_file());
        let (opened, late) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
        let work = {
            let path = path.clone();
            move || read(&path, how, open)
        };
        // Before there is a window, nobody waits for one. A disk in this PC is always done by then.
        let later = if how == How::AtStart { Later::patient(Duration::from_secs(1), work) } else { Later::start(work) };
        self.after(false, later, {
            let (opened, late) = (opened.clone(), late.clone());
            move |app, read| {
                let file = late.get().then_some(file);
                opened.set(app.show_read(number, how, file, read));
            }
        });
        late.set(true);
        if self.opening.as_ref().is_some_and(|o| o.number == number) {
            if how != How::AtStart {
                self.status_line = format!("Opening {}…", path.file_name().unwrap_or_default().to_string_lossy());
            }
            return true;
        }
        opened.get()
    }

    /// Once the project asked for last is shown, or now if it is.
    pub(super) fn when_open(&mut self, next: impl FnOnce(&mut Self) + 'static) {
        match &mut self.opening {
            Some(opening) => opening.next.push(Box::new(next)),
            None => next(self),
        }
    }

    fn open_path(&self) -> Option<PathBuf> {
        self.workbench.project.as_ref()?.path.clone()
    }

    /// The file as the open project knows it, which is another one after a save.
    fn open_file(&self) -> Option<Arc<Vec<u8>>> {
        Some(self.workbench.project.as_ref()?.known.as_ref()?.file())
    }

    /// `before` is the file of the open project when this began, if that was in an earlier frame.
    fn show_read(&mut self, number: u64, how: How, before: Option<Option<Arc<Vec<u8>>>>, read: Result<Read, Stopped>) -> bool {
        let Some(opening) = self.opening.take_if(|o| o.number == number) else { return false };
        if !matches!(read, Ok(Read::Project(..))) {
            self.closing.saved_as_it_is(None);
        }
        match read {
            Ok(Read::Project(project, same)) => {
                if let Some(before) = before.filter(|_| how != How::AtStart) {
                    // Someone can have gone on typing.
                    if let Err(unsaved) = self.project_is_saved() {
                        let slow = matches!(unsaved, closing::Unsaved::Slow { .. });
                        self.closing.ask(unsaved, closing::Then::Open(opening.path.clone(), how));
                        self.opening = slow.then_some(Opening { waits: true, ..opening });
                        return slow;
                    }
                    let now = self.open_file();
                    if same && before.zip(now).is_some_and(|(before, now)| !Arc::ptr_eq(&before, &now)) {
                        // What was read is older than that.
                        let opened = self.open(opening.path, how);
                        if opened {
                            opening.next.into_iter().for_each(|next| self.when_open(next));
                        }
                        return opened;
                    }
                }
                if how == How::AtStart {
                    // What else there is to say at the start comes first.
                    if self.status_line == "Ready" {
                        self.status_line = format!("Project  /  {}", opening.path.display());
                    }
                    self.workbench.load_project(*project, &mut self.player);
                    self.extension_project_opened();
                } else {
                    self.show_opened(*project);
                }
                opening.next.into_iter().for_each(|next| next(self));
                true
            }
            Ok(Read::Missing) => false,
            Ok(Read::Failed(why, damaged)) => {
                if how != How::AtStart || self.status_line == "Ready" {
                    self.status_line = why;
                }
                if how != How::Backup {
                    self.damaged = damaged;
                }
                false
            }
            Err(stopped) => {
                self.status_line = format!("Could not open project: {stopped}.");
                false
            }
        }
    }

    /// Shows a project in Review, and `next` in it. One that is already open isn't loaded again.
    pub(super) fn open_in_review(&mut self, path: PathBuf, next: impl FnOnce(&mut Self) + 'static) {
        let load = |app: &mut Self, path: PathBuf, next: Next| {
            if app.open_project_path(path) {
                app.when_open(next);
            }
        };
        let Some(open) = self.open_path() else { return load(self, path, Box::new(next)) };
        let asked = path.clone();
        self.behind(move || same_file(&open, &path), move |app, same| {
            if same == Ok(true) {
                app.tab = ActiveTab::Review;
                next(app);
            } else {
                load(app, asked, Box::new(next));
            }
        });
    }
}
