//! Saves in the background, shortly after the last change, so that nobody waits for the disk
//! while typing. A crash or a power cut loses a second or two of typing at most. What has to
//! be on disk before going on, as when closing, waits for it: see [`WorkbenchState::saved_soon`].
use super::{WorkbenchState, FILE_GONE, SAVE_FAILED};
use crate::project::{LineId, Project, Saved, TranscriptRow};
use std::path::PathBuf;
use crate::ui::later::patience_here;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// This long after the last key.
const PAUSE: Duration = Duration::from_millis(400);
/// This long after the first one, for someone who doesn't pause.
const LONGEST: Duration = Duration::from_millis(1000);
/// After a save that failed.
const RETRY: Duration = Duration::from_secs(3);

#[cfg(test)]
thread_local! {
    /// For a test of what the window shows before the next save, also if the PC takes longer
    /// than that to draw it.
    pub(crate) static SAVES_BY_ITSELF: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

fn after(time: Instant, wait: Duration) -> Instant {
    #[cfg(test)]
    if !SAVES_BY_ITSELF.get() {
        return time + Duration::from_secs(24 * 60 * 60);
    }
    time + wait
}

#[derive(Default)]
pub(super) struct Saver {
    due: Option<Instant>,
    /// When the first change was made that isn't saved yet.
    since: Option<Instant>,
    running: Option<Receiver<Done>>,
    /// The lines of the last save, so that the next only has to copy what changed.
    rows: Vec<TranscriptRow>,
    /// What was being typed in a line at the last save.
    typed: Option<(LineId, String)>,
    /// How often in a row someone else's changes were put together with this copy's without a
    /// save, because this copy had changed by then, or the file had once more.
    in_vain: u32,
    /// Since when the window waits until all is on disk, and whether that still has to start.
    through: Option<(Instant, bool)>,
    /// The last save did.
    failed: bool,
}

/// How long the window waits for a save that something else has to come after. A disk in this PC
/// is done by then. After that it goes on being drawn, and says that it is saving.
const NOTICED: Duration = Duration::from_millis(200);

/// After that often the window waits, or nothing would be saved while either one is busy.
const MOST_IN_VAIN: u32 = 3;

struct Done {
    /// The project's file. This copy may have got another one since.
    path: Option<PathBuf>,
    project: Project,
    result: anyhow::Result<Did>,
}

/// What is in the file, to see whether there is anything to save.
type Revision = Option<Arc<(PathBuf, Vec<u8>)>>;

enum Did {
    Saved(Revision),
    /// Someone else changed the file, so nothing is written yet.
    ChangedElsewhere,
    /// Both are together in the project now. The other one is this copy as it was before.
    TookIn(Saved, Box<Project>),
}

/// Makes `old` the same as `new`, and copies only what is different.
fn catch_up(old: &mut Vec<TranscriptRow>, new: &[TranscriptRow]) {
    if old.len() == new.len() {
        old.iter_mut().zip(new).filter(|(old, new)| old != new).for_each(|(old, new)| old.clone_from(new));
        return;
    }
    let shorter = old.len().min(new.len());
    let head = (0..shorter).take_while(|&i| old[i] == new[i]).count();
    let tail = (0..shorter - head).take_while(|&i| old[old.len() - 1 - i] == new[new.len() - 1 - i]).count();
    old.splice(head..old.len() - tail, new[head..new.len() - tail].iter().cloned());
}

impl WorkbenchState {
    /// Something changed that should be on disk soon.
    pub(super) fn save_soon(&mut self) {
        self.saver.failed = false;
        let now = Instant::now();
        let since = *self.saver.since.get_or_insert(now);
        self.saver.due = Some(after(now, PAUSE).min(after(since, LONGEST)));
    }

    /// Someone asked for it. The window goes on while it is written.
    pub fn save_at_once(&mut self) {
        let now = Instant::now();
        self.saver.since.get_or_insert(now);
        self.saver.due = Some(now);
    }

    /// After an edit: in the background while someone works in Review, or else right away.
    pub(super) fn save_edit(&mut self) {
        if self.in_review || self.saver.through.is_some() {
            self.save_soon();
        } else {
            self.save_now();
        }
    }

    /// The open line and the text typed for it, if that is another one than it has.
    /// A cleared line is only deleted once that is confirmed.
    pub(super) fn typed_line(&self) -> Option<(LineId, String)> {
        let (row, text) = self.editing_row.as_ref()?;
        let old = &self.project.as_ref()?.rows.get(*row)?.text;
        let text = text.trim();
        (!text.is_empty() && text != old.trim()).then_some(())?;
        Some((self.line_at(*row)?, text.into()))
    }

    /// A change isn't on disk yet.
    pub(in crate::ui) fn save_pending(&self) -> bool {
        self.saver.due.is_some() || self.saver.running.is_some() || self.typed_line() != self.saver.typed
    }

    /// Runs in every frame, also while the window is minimized.
    pub fn save_when_due(&mut self, ctx: &egui::Context) {
        if self.project.as_ref().is_none_or(|p| p.path.is_none()) {
            self.saver = Saver::default();
            return;
        }
        if self.saver.through.is_some() {
            if self.saved_soon(false).is_none() {
                return ctx.request_repaint_after(crate::ui::later::SOON);
            }
        }
        self.number_lines();
        self.notice_typing();
        let done = match self.saver.running.as_ref().map(Receiver::try_recv) {
            Some(Err(TryRecvError::Empty)) => return,
            Some(done) => Some(done.ok()),
            None => None,
        };
        if done.is_some_and(|done| self.finish(done)) {
            if self.saver.in_vain >= MOST_IN_VAIN {
                self.save_with_editor_open();
            } else {
                self.take_in(Some(ctx.clone()));
                return;
            }
        }
        let Some(due) = self.saver.due else { return };
        match due.checked_duration_since(Instant::now()) {
            Some(wait) if !wait.is_zero() => ctx.request_repaint_after(wait),
            _ => self.start(Some(ctx.clone())),
        }
    }

    fn notice_typing(&mut self) {
        let typed = self.typed_line();
        if typed != self.saver.typed {
            self.saver.typed = typed;
            self.save_soon();
        }
    }

    /// Everything is on disk after this, also what is typed in a line that stays open. Unless
    /// that takes longer than anyone waits for: then it is `false`, and goes on by itself.
    pub fn save_typed(&mut self) -> bool {
        self.saved_soon(false).unwrap_or(false)
    }

    /// The same if nothing is known to have changed: someone else may have saved, or the file
    /// may be gone.
    pub(in crate::ui) fn save_now(&mut self) -> bool {
        self.saved_soon(true).unwrap_or(false)
    }

    /// Whether everything is on disk, or that it couldn't be saved. `None` while that takes a
    /// while: ask again in a later frame. `look` is for what [`save_now`](Self::save_now) says.
    ///
    /// The window waits for it, but altogether not longer than anyone notices.
    pub(in crate::ui) fn saved_soon(&mut self, look: bool) -> Option<bool> {
        if self.project.as_ref().is_none_or(|p| p.path.is_none()) {
            return Some(true);
        }
        self.number_lines();
        self.notice_typing();
        let (since, first) = *self.saver.through.get_or_insert((Instant::now(), look));
        let mut first = first;
        let until = since + patience_here(NOTICED);
        loop {
            if let Some(running) = &self.saver.running {
                let done = match running.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    Ok(done) => Some(done),
                    Err(RecvTimeoutError::Disconnected) => None,
                    Err(RecvTimeoutError::Timeout) => return None,
                };
                if self.finish(done) {
                    if self.saver.in_vain >= MOST_IN_VAIN {
                        self.save_with_editor_open();
                        self.saver.failed = !self.save_ok;
                    } else {
                        self.take_in(None);
                    }
                }
            } else if first || self.saver.due.is_some() && !self.saver.failed {
                first = false;
                self.saver.through = Some((since, false));
                self.saver.failed = false;
                self.start(None);
            } else {
                self.saver.through = None;
                return Some(self.save_ok);
            }
        }
    }

    /// The project goes on in a copy, or not at all. Whatever still tries to write its file may
    /// go on trying.
    pub(in crate::ui) fn stop_waiting_for_the_disk(&mut self) {
        self.saver = Saver::default();
    }

    /// Until no save is running. The project's file is this copy's own again then.
    pub fn finish_saving(&mut self) {
        if self.wait() {
            // The next save puts both together.
            self.save_soon();
        }
    }

    /// A save on this thread did what was still to do.
    pub(super) fn all_saved(&mut self) {
        (self.saver.due, self.saver.since, self.saver.typed, self.saver.in_vain) = (None, None, None, 0);
    }

    pub(super) fn try_again_later(&mut self) {
        self.saver.due = Some(after(Instant::now(), RETRY));
    }

    /// For another project.
    pub(super) fn forget_saving(&mut self) {
        self.wait();
        self.saver = Saver::default();
    }

    /// Whether someone else changed the file.
    fn wait(&mut self) -> bool {
        let done = self.saver.running.as_ref().map(|running| running.recv().ok());
        done.is_some_and(|done| self.finish(done))
    }

    /// Whether someone else changed the file.
    fn finish(&mut self, done: Option<Done>) -> bool {
        self.saver.running = None;
        self.saver.failed = false;
        let failed = |wb: &mut Self, why: String| {
            wb.save_status = why;
            (wb.save_ok, wb.saver.failed) = (false, true);
            wb.saver.due = Some(after(Instant::now(), RETRY));
        };
        let Some(Done { path, project, result }) = done else {
            failed(self, format!("{SAVE_FAILED}it stopped unexpectedly"));
            return false;
        };
        if let Ok(Did::TookIn(did, before)) = result {
            self.took_in(did, &before, project);
            return false;
        }
        self.saver.rows = project.rows;
        let Some(proj) = self.project.as_mut().filter(|p| p.path == path) else { return false };
        match result {
            // Done above.
            Ok(Did::TookIn(..)) => {}
            Ok(Did::Saved(revision)) => {
                proj.known = project.known;
                self.saved_revision = revision;
                self.save_status = "Saved locally".into();
                self.save_ok = true;
                self.saver.in_vain = 0;
            }
            Ok(Did::ChangedElsewhere) => return true,
            Err(e) if e.is::<Gone>() => {
                self.save_status = FILE_GONE.into();
                (self.save_ok, self.saver.failed) = (false, true);
            }
            Err(e) => failed(self, format!("{SAVE_FAILED}{}", speech_core::errors::explain(&e))),
        }
        false
    }

    /// After the two versions of the project changed places on the disk. False if another
    /// project is open by now.
    pub(in crate::ui) fn take_swapped(&mut self, before: &Project, mut swapped: Project) -> bool {
        let Some(proj) = self.project.as_mut().filter(|p| p.path == before.path) else { return false };
        let replaced = swapped.replaced.take();
        if proj.is_as(before) {
            *proj = swapped;
            if let Some((rows, names)) = replaced {
                self.follow_lines(rows, &names);
                self.took_over = Some(Saved::Merged);
            }
        } else {
            // Someone went on with it. The next save puts in what else came from the disk.
            if swapped.is_as(before) {
                proj.known = swapped.known;
            }
            (proj.path, proj.other_version) = (swapped.path, swapped.other_version);
        }
        true
    }

    /// The same as [`save_with_editor_open`](Self::save_with_editor_open) in the background, as
    /// it takes a moment for a long project. The next save writes the result.
    fn take_in(&mut self, ctx: Option<egui::Context>) {
        // What is typed belongs to the line as it is now.
        if let Some((line, text)) = self.typed_line() {
            // It is saved right after this, together with the rest.
            let in_review = std::mem::replace(&mut self.in_review, true);
            self.commit_edit();
            self.in_review = in_review;
            self.editing_row = self.row_of(line).map(|row| (row, text));
            self.saver.typed = None;
        }
        let Some(proj) = &mut self.project else { return };
        let mut rows = std::mem::take(&mut self.saver.rows);
        catch_up(&mut rows, &proj.rows);
        let project = proj.snapshot(rows);
        self.run(project, ctx, |project| {
            let before = Box::new(project.clone());
            Ok(Did::TookIn(project.take_in_changes()?, before))
        });
    }

    fn took_in(&mut self, did: Saved, before: &Project, mut together: Project) {
        let Some(proj) = self.project.as_mut().filter(|p| p.path == before.path) else { return };
        let same = proj.is_as(before);
        if same || did == Saved::TwoVersions {
            let open = self.editing_row.clone().and_then(|(row, text)| Some((self.line_at(row)?, text)));
            let replaced = together.replaced.take();
            if let Some(proj) = self.project.as_mut() {
                if same {
                    *proj = together;
                } else {
                    // Only the file is another one.
                    (proj.path, proj.known, proj.other_version) = (together.path, together.known, together.other_version);
                }
            }
            if let Some((rows, names)) = replaced {
                self.follow_lines(rows, &names);
                self.took_over = Some(did);
                if let Some((line, text)) = open {
                    self.editing_row = self.row_of(line).map(|row| (row, text));
                }
            }
            // Written at once, before the file changes again.
            self.saver.due = Some(after(Instant::now(), Duration::ZERO));
        } else {
            // It is done again with what changed. So nobody needs what it kept, either.
            if let Some(kept) = together.kept_version.filter(|kept| proj.kept_version.as_ref() != Some(kept)) {
                let _ = std::thread::Builder::new().spawn(move || std::fs::remove_file(kept));
            }
            self.save_soon();
        }
        self.saver.in_vain += 1;
    }

    /// Puts someone else's changes together with this copy's. What is being typed goes along,
    /// and its line stays open.
    fn save_with_editor_open(&mut self) {
        let open = self.editing_row.clone().and_then(|(row, text)| Some((self.line_at(row)?, text)));
        self.save_project();
        if let Some((line, text)) = open {
            self.editing_row = self.row_of(line).map(|row| (row, text));
        }
    }

    fn start(&mut self, ctx: Option<egui::Context>) {
        let typed = self.saver.typed.as_ref().and_then(|(line, text)| Some((self.row_of(*line)?, text.clone())));
        let Some(proj) = &mut self.project else { return };
        let mut rows = std::mem::take(&mut self.saver.rows);
        catch_up(&mut rows, &proj.rows);
        if let Some((row, text)) = typed {
            // As it will be when it is confirmed.
            rows[row].text = text;
            rows[row].words.clear();
        }
        let project = proj.snapshot(rows);
        let saved = self.saved_revision.clone();
        self.run(project, ctx, move |project| save(project, saved));
    }

    fn run(&mut self, mut project: Project, ctx: Option<egui::Context>, act: impl FnOnce(&mut Project) -> anyhow::Result<Did> + Send + 'static) {
        (self.saver.due, self.saver.since) = (None, None);
        let (send, receive) = channel();
        let save = move || {
            let path = project.path.clone();
            let result = act(&mut project);
            let _ = send.send(Done { path, project, result });
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        };
        match std::thread::Builder::new().name("save".into()).spawn(save) {
            Ok(_) => self.saver.running = Some(receive),
            Err(_) => { self.save_project(); }
        }
    }
}

/// The project file was moved or deleted, and there is nothing new to write.
#[derive(Debug)]
struct Gone;

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(FILE_GONE)
    }
}

impl std::error::Error for Gone {}

fn save(project: &mut Project, saved: Revision) -> anyhow::Result<Did> {
    let revision = project.revision().ok().map(Arc::new);
    let elsewhere = if revision.is_some() && revision == saved {
        anyhow::ensure!(project.path.as_ref().is_some_and(|p| p.exists()), Gone);
        project.changed_elsewhere()
    } else {
        !project.save_if_unchanged()?
    };
    Ok(if elsewhere { Did::ChangedElsewhere } else { Did::Saved(revision) })
}

#[cfg(test)]
impl WorkbenchState {
    /// As if nobody had typed for a while.
    pub(super) fn saver_is_due(&mut self) {
        self.saver.due = Some(Instant::now());
    }

    pub(super) fn in_vain(&self) -> u32 {
        self.saver.in_vain
    }

    pub(super) fn saver_state(&self) -> String {
        format!("{} in vain, running {}, due {:?}", self.saver.in_vain, self.is_saving(), self.saver.due.map(|due| due.saturating_duration_since(Instant::now())))
    }

    pub(super) fn is_saving(&self) -> bool {
        self.saver.running.is_some()
    }
}
