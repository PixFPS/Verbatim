//! Where projects are, and with them voiceprints of the people in them.
//!
//! Every app with the same list of voices notes that for itself, in a file of its own beside the
//! list. So someone who is forgotten in one app is forgotten in the projects of all of them, also
//! of one that isn't running. The notes are only read for that.
pub(super) use crate::search::key;
use crate::own_file::{self, Found};
use crate::project::Lock;
use crate::ui::follow::EVERY;
use crate::ui::later::Later;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{fs, path::{Path, PathBuf}, time::Instant};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Places {
    /// Folders with projects right in them, or one folder below.
    pub projects: Vec<PathBuf>,
    /// Folders with projects anywhere inside.
    pub whole: Vec<PathBuf>,
}

impl Places {
    fn tidy(&mut self) {
        for list in [&mut self.projects, &mut self.whole] {
            list.sort_by_key(|p| key(p));
            list.dedup_by_key(|p| key(p));
        }
    }
}

/// What this app knows of its places by now.
#[derive(Debug, Clone, Default)]
pub(super) struct Known {
    /// The folder with the list of voices.
    pub(super) dir: PathBuf,
    /// The name of this app for a file.
    app: String,
    pub(super) now: Places,
    /// Nothing is missing in `now`.
    pub(super) complete: bool,
}

impl Known {
    pub(super) fn note(&self) -> PathBuf {
        folder(&self.dir).join(format!("{}.json", self.app))
    }
}

pub(super) fn folder(dir: &Path) -> PathBuf {
    dir.join("voice-places")
}

/// The notes of all apps.
pub(super) fn notes(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    match fs::read_dir(folder) {
        Err(_) if own_file::is_missing(folder) => Ok(vec![]),
        all => Ok(all?.collect::<std::io::Result<Vec<_>>>()?.into_iter().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect()),
    }
}

/// Keeps this app's note.
pub(super) struct Keeper {
    pub(super) known: Known,
    /// The note as this copy last read or wrote it.
    noted: Option<Places>,
    /// What the note was last written for.
    told: Option<(Places, Option<Vec<PathBuf>>)>,
    #[expect(clippy::type_complexity)]
    running: Option<(Later<Result<Places>>, (Places, Option<Vec<PathBuf>>))>,
    next: Instant,
}

impl Keeper {
    pub(super) fn new(dir: PathBuf, app: String) -> Self {
        Self { known: Known { dir, app, ..Default::default() }, noted: None, told: None, running: None, next: Instant::now() }
    }

    /// Whether to say again where projects are. Not in every frame, as it asks for a small file.
    pub(super) fn is_due(&self) -> bool {
        Instant::now() >= self.next
    }

    /// `now`: where projects are as far as the app knows. `None` for a list that can't be read
    /// right now, whose folders then stay as they were.
    pub(super) fn tell(&mut self, mut projects: Vec<PathBuf>, more: Option<Places>) {
        let whole = more.map(|more| {
            projects.extend(more.projects);
            more.whole
        });
        self.next = Instant::now() + EVERY;
        self.take_noted();
        let mut now = Places { projects, whole: vec![] };
        now.tidy();
        let told = (now.clone(), whole.clone());
        if self.running.is_none() && self.told.as_ref() != Some(&told) {
            let (file, mut now, readable) = (self.known.note(), now.clone(), whole.is_some());
            now.whole = whole.clone().unwrap_or_default();
            self.running = Some((Later::start(move || write(&file, now, readable)), told.clone()));
            self.take_noted();
        }
        // Where a project was opened from is known for as long as the folder is there.
        if let Some(noted) = &self.noted {
            now.projects.extend(noted.projects.iter().cloned());
        }
        let complete = self.noted.is_some() && whole.is_some();
        now.whole = whole.unwrap_or_else(|| self.noted.iter().flat_map(|n| n.whole.clone()).collect());
        now.tidy();
        (self.known.now, self.known.complete) = (now, complete);
    }

    fn take_noted(&mut self) {
        let Some(done) = self.running.as_mut().and_then(|r| r.0.poll()) else { return };
        let told = self.running.take().map(|r| r.1);
        // If it didn't work, it is tried again soon.
        if let Ok(Ok(noted)) = done {
            (self.noted, self.told) = (Some(noted), told);
            self.next = Instant::now();
        }
    }

    /// Folders may be gone.
    pub(super) fn look_again(&mut self) {
        (self.told, self.running, self.next) = (None, None, Instant::now());
    }
}

/// Puts `now` together with what is noted, without folders that are gone. An unplugged drive isn't.
fn write(file: &Path, mut now: Places, whole_is_known: bool) -> Result<Places> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let _held = Lock::take(file)?;
    let was = match own_file::look::<Places>(file) {
        Found::Damaged(_) => None,
        other => other.known()?,
    };
    if let Some(was) = &was {
        now.projects.extend(was.projects.iter().cloned());
        if !whole_is_known {
            now.whole.extend(was.whole.iter().cloned());
        }
    }
    now.projects.retain(|p| !own_file::is_missing(p));
    now.tidy();
    if was.as_ref() != Some(&now) {
        own_file::save_ours(file, &now)?;
    }
    Ok(now)
}
