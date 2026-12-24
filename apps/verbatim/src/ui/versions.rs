//! What someone else saves in the open project shows up by itself, and if both changed the
//! same thing, the user chooses which version to go on with.
use super::VerbatimApp;
use crate::project::{Known, Saved};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

type Stamp = (PathBuf, Option<SystemTime>, u64);
/// When it was looked at, and what is in it if that was read.
type Look = (Stamp, Instant, Option<Arc<Vec<u8>>>);

/// Looks at the file of the open project every few seconds. On a thread of its own, as a
/// network drive can take long to answer.
#[derive(Default)]
pub(super) struct Watch {
    next: Option<Instant>,
    looking: Option<Receiver<Look>>,
    /// The file as it was when nothing in it was new, and since when it looks like that.
    /// Two saves of the same length at the same moment look alike, so it is read again
    /// until it has looked the same for a while.
    seen: Option<(Stamp, Instant, bool)>,
}

/// Longer than the clock of any drive takes for one step.
const TICK: Duration = Duration::from_secs(3);

impl Watch {
    /// Whether someone else changed the file.
    fn poll(&mut self, path: &std::path::Path, known: &Known) -> bool {
        if let Some(looking) = &self.looking {
            match looking.try_recv() {
                Ok((stamp, looked, changed_from)) => {
                    self.looking = None;
                    if let Some(from) = changed_from {
                        // This copy may have saved since.
                        if stamp.0 == path && Arc::ptr_eq(&from, &known.file()) {
                            return true;
                        }
                    } else {
                        let since = self.seen.take().filter(|(old, ..)| *old == stamp).map_or(looked, |(_, since, _)| since);
                        self.seen = Some((stamp, since, looked - since > TICK));
                    }
                }
                Err(TryRecvError::Disconnected) => self.looking = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let now = Instant::now();
        if self.looking.is_some() || self.next.is_some_and(|next| now < next) {
            return false;
        }
        self.next = Some(now + Duration::from_secs(2));
        let (send, receive) = channel();
        let (path, seen, known) = (path.to_path_buf(), self.seen.clone(), known.file());
        std::thread::spawn(move || {
            let Ok(meta) = std::fs::metadata(&path) else { return };
            let (stamp, looked) = ((path, meta.modified().ok(), meta.len()), Instant::now());
            if !seen.is_some_and(|(old, _, settled)| settled && old == stamp) {
                if let Ok(file) = std::fs::read(&stamp.0) {
                    let changed = file != *known;
                    let _ = send.send((stamp, looked, changed.then_some(known)));
                }
            }
        });
        self.looking = Some(receive);
        false
    }
}

impl VerbatimApp {
    /// Runs in every frame.
    pub(super) fn follow_changes_elsewhere(&mut self) {
        // While a line is being typed it waits, and a save looks at the file itself.
        let saving = self.workbench.editing_row.is_some() || self.workbench.save_pending();
        if let Some(project) = self.workbench.project.as_ref().filter(|p| p.other_version.is_none()) {
            if let (Some(path), Some(known)) = (&project.path, &project.known) {
                if !saving && self.file_watch.poll(path, known) {
                    self.workbench.save_now();
                }
            }
        }
        // Until the user has chosen, the app opens their own version again.
        let mine = self.workbench.project.as_ref().filter(|p| p.other_version.is_some()).and_then(|p| p.path.clone());
        if mine.is_some() && mine != self.settings.last_project_path.as_ref().map(PathBuf::from) {
            self.remember_project_path(mine);
        }
        if let Some(did) = self.workbench.took_over.take() {
            self.status_line = match did {
                Saved::Loaded => "This project was changed somewhere else. You see the latest version now.",
                _ => "This project was changed somewhere else too. It has both your changes and the others now.",
            }.into();
            if let Some(kept) = self.workbench.project.as_mut().and_then(|p| p.kept_version.take()) {
                let name = kept.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.status_line = format!("This project was also changed somewhere else. Your state before that is kept as “{name}”.");
            }
            self.extension_project_opened();
        }
    }
}
