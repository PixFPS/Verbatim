//! Closing the app never loses an edit or a recording without asking. Windows shutdown and
//! sign-out go the same way: see [`watch_shutdown`].
use super::{components, opening::How, recovery::HeldId, VerbatimApp};
use crate::spec::app_name;
use crate::theme::{self, muted, INK};
use anyhow::Context as _;
use egui::{Context, RichText, Vec2, ViewportCommand};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Why the app or the project should not be closed yet. Displays as a few sentences for the
/// user.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Unsaved {
    /// The open project, and why it couldn't be saved.
    Project { title: String, why: String },
    /// Nothing was edited, but the file is gone and only the app still has the project.
    Gone { title: String },
    /// Nothing is lost: someone else changed the same thing, so there are two files now. The
    /// user has to choose before leaving. The names are of the user's own version and of the
    /// other.
    TwoVersions { mine: String, other: String },
    /// A stopped recording that couldn't be written to disk, and how many more there are.
    Recording { id: HeldId, title: String, why: String, more: usize },
    /// The recording still running is not reaching the disk.
    Running { why: String },
    /// Not yet: its folder takes a while to answer. The rest goes on by itself once it is.
    Slow { title: String },
    /// Something of the extension's, in its own words.
    Extension(String),
}

impl std::fmt::Display for Unsaved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Project { title, why } => write!(f, "Your latest changes to “{title}” are not saved. {}", sentence(why)),
            Self::Slow { title } => write!(f, "“{title}” is still being saved. Its folder is taking long to answer."),
            Self::Gone { title } => write!(f, "The file of “{title}” was moved or deleted. Only {} still has the project.", app_name()),
            Self::TwoVersions { mine, other } => write!(
                f,
                "“{other}” was changed somewhere else while you had it open, in the same place as your changes. \
                 Nothing is lost. Your version is saved as “{mine}” in the same folder."
            ),
            Self::Recording { title, why, .. } => write!(f, "The recording “{title}” is only in memory. {}", sentence(why)),
            Self::Running { why } => write!(f, "The running recording is only in memory. {why}"),
            Self::Extension(why) => f.write_str(why),
        }
    }
}

impl Unsaved {
    /// For the one line of the update bar: the reason without any names.
    pub(super) fn short(&self) -> String {
        // The last part of an error says what is wrong, the ones before what was tried.
        let cause = |why: &str| sentence(why.rsplit(": ").next().unwrap_or(why));
        match self {
            Self::Project { why, .. } => format!("your changes aren't saved. {}", cause(why)),
            Self::Slow { .. } => "the project is still being saved.".into(),
            Self::Gone { .. } => "the file of the open project is gone.".into(),
            Self::TwoVersions { .. } => "the open project was changed in two places. Close it to choose one.".into(),
            Self::Recording { why, .. } => format!("a recording is only in memory. {}", cause(why)),
            Self::Running { why } => format!("the running recording isn't saved. {}", cause(why)),
            Self::Extension(why) => why.clone(),
        }
    }
}

/// An error as the last sentence of a message: with a full stop, without Windows' number.
fn sentence(why: &str) -> String {
    let mut why = why.trim().to_string();
    if let Some(at) = why.rfind(" (os error ").filter(|_| why.ends_with(')')) {
        why.truncate(at);
    }
    if !why.ends_with(['.', '!', '?']) {
        why.push('.');
    }
    why
}

#[test]
fn errors_read_like_sentences() {
    assert_eq!(sentence("The file is read-only"), "The file is read-only.");
    assert_eq!(sentence("It can't be saved: There is not enough space on the disk. (os error 112)"), "It can't be saved: There is not enough space on the disk.");
}

#[derive(Default)]
pub(super) struct Closing {
    /// Why the app or project stayed open, while its dialog shows, and what waits for it.
    asking: Option<(Unsaved, Then)>,
    /// The user chose to lose it.
    anyway: bool,
    /// The state of the project that the user saved a copy of or chose to lose.
    settled: Option<(PathBuf, Vec<u8>)>,
    /// A copy is being written. The dialog stays until it is there.
    copying: bool,
    /// The project as it was when a save that took long was over, and whether that went well.
    /// So what comes after it doesn't start another one.
    done: Option<(Option<(PathBuf, Vec<u8>)>, bool)>,
    /// Files of the project are being written that it goes on with. Until then it is locked.
    pub(super) writing: bool,
    /// Voices that were regrouped, until the project as it is now is on disk.
    pub(super) regrouped: Option<super::Regrouped>,
}

impl Closing {
    /// The next look at whether `project` is saved needs no disk, unless it changes until then.
    pub(super) fn saved_as_it_is(&mut self, project: Option<&crate::project::Project>) {
        self.done = project.and_then(|p| p.revision().ok()).map(|now| (Some(now), true));
    }

    pub(super) fn ask(&mut self, unsaved: Unsaved, then: Then) {
        self.asking = Some((unsaved, then));
    }
}

/// What the user was doing.
#[derive(Clone, PartialEq)]
pub(super) enum Then {
    Nothing,
    CloseApp,
    CloseProject,
    Open(PathBuf, How),
    /// Regroups the voices, into this many.
    Regroup(usize),
    /// Takes over voices that were regrouped.
    ShowRegrouped,
    /// Makes the user's own of two versions the project, and then the rest.
    UseMine(Box<Then>),
}

impl VerbatimApp {
    /// Is it safe to close, and if not, why? Saves everything it can first. Call it right
    /// before closing: a healthy running recording is stopped and kept for the next start.
    pub(super) fn safe_to_close(&mut self) -> Result<(), Unsaved> {
        if let Some(ext) = &mut self.extension {
            ext.save_before_closing().map_err(Unsaved::Extension)?;
        }
        self.project_is_saved()?;
        self.recovery.store_in_memory()?;
        if self.recorder.active {
            // Stopping is final, so while the disk has trouble the recording goes on.
            if let Some(why) = self.recorder.disk_warning() {
                return Err(Unsaved::Running { why: why.into() });
            }
            self.stop_recording_for_closing();
            self.recovery.store_in_memory()?;
        }
        Ok(())
    }

    /// The part of [`safe_to_close`](Self::safe_to_close) that matters before closing the
    /// project or opening another.
    pub(super) fn project_is_saved(&mut self) -> Result<(), Unsaved> {
        let now = |app: &Self| app.workbench.project.as_ref().and_then(|p| p.revision().ok());
        let done = self.closing.done.take().filter(|(at, _)| at.is_some() && *at == now(self) && self.workbench.editing_row.is_none());
        let saved = match done {
            Some((_, saved)) => saved,
            None => match self.workbench.saved_before_leaving() {
                Some(saved) => saved,
                // There is a copy of it, or nobody wants it.
                None if self.closing.settled.is_some() && self.closing.settled == now(self) => {
                    self.workbench.stop_waiting_for_the_disk();
                    false
                }
                None => {
                    let title = self.workbench.project.as_ref().map(|p| p.title.clone()).unwrap_or_default();
                    return Err(Unsaved::Slow { title });
                }
            },
        };
        let Some(project) = &self.workbench.project else { return Ok(()) };
        let now = project.revision().ok();
        if !saved && (now.is_none() || self.closing.settled != now) {
            let (title, why) = (project.title.clone(), self.workbench.save_status.clone());
            return Err(if why == super::workbench::FILE_GONE { Unsaved::Gone { title } } else { Unsaved::Project { title, why } });
        }
        self.two_versions().map_or(Ok(()), Err)
    }

    /// Does `then` once the open project is on disk, or asks if it can't be saved. That is in
    /// this same frame unless its folder is slow.
    pub(super) fn when_saved(&mut self, ctx: &Context, then: Then) {
        match self.project_is_saved() {
            Err(Unsaved::TwoVersions { .. }) if matches!(then, Then::UseMine(_)) => {}
            // These don't leave the project, so its own page says it.
            Err(Unsaved::Project { .. } | Unsaved::Gone { .. } | Unsaved::TwoVersions { .. }) if matches!(then, Then::Regroup(_) | Then::ShowRegrouped) => {}
            Err(unsaved) => return self.closing.ask(unsaved, then),
            Ok(()) => {}
        }
        match then {
            Then::Regroup(count) => self.regroup(count),
            Then::ShowRegrouped => self.take_regrouped(),
            Then::UseMine(then) => self.use_mine(ctx, *then),
            other => self.go_on(ctx, other),
        }
    }

    /// What waited for a slow folder goes on. Runs in every frame.
    fn go_on_once_saved(&mut self, ctx: &Context) {
        let Some((Unsaved::Slow { .. }, _)) = &self.closing.asking else { return };
        let Some(saved) = self.workbench.saved_soon(false) else { return ctx.request_repaint_after(super::later::SOON) };
        if self.closing.copying {
            return;
        }
        self.closing.done = Some((self.workbench.project.as_ref().and_then(|p| p.revision().ok()), saved));
        if let Some((_, then)) = self.closing.asking.take() {
            self.go_on(ctx, then);
        }
    }

    /// Writes files that the open project goes on with. It is locked until then.
    pub(super) fn write_and_wait<T: Send + 'static>(&mut self, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut Self, Result<T, super::later::Stopped>) + 'static) {
        self.closing.writing = true;
        self.write_behind(work, |app, done| {
            app.closing.writing = false;
            then(app, done);
        });
    }

    /// For "Use My Version": the project's file gets what this copy has.
    fn use_mine(&mut self, ctx: &Context, then: Then) {
        self.closing.asking = None;
        let Some(mut project) = self.workbench.project.as_mut().map(|p| p.snapshot(p.rows.clone())) else { return };
        let before = project.clone();
        let ctx = ctx.clone();
        let swap = move || {
            let kept = project.swap_versions();
            (before, project, kept)
        };
        self.write_and_wait(swap, move |app, done| {
            let result = done.map_err(anyhow::Error::from).and_then(|(before, swapped, kept)| {
                if app.workbench.take_swapped(&before, swapped) { kept.map(Some) } else { Ok(None) }
            });
            match result {
                Ok(None) => {}
                Ok(Some(kept)) => {
                    let name = kept.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    app.remember_project_path(app.workbench.project.as_ref().and_then(|p| p.path.clone()));
                    // What was saved is under another path now.
                    app.workbench.save_now();
                    app.go_on(&ctx, then);
                    app.status_line = format!("Your version is the project now. The other one is “{name}”.");
                }
                Err(e) => app.status_line = format!("Could not use your version: {}", speech_core::errors::explain(&e)),
            }
        });
    }

    fn two_versions(&self) -> Option<Unsaved> {
        let project = self.workbench.project.as_ref()?;
        let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Some(Unsaved::TwoVersions { mine: name(project.path.as_ref()?), other: name(project.other_version.as_ref()?) })
    }

    /// Unless all of it is on disk, the recording goes to the list of those in memory.
    fn stop_recording_for_closing(&mut self) {
        let samples = self.recorder.finish();
        let file = self.recorder.take_file();
        if samples.len() >= crate::audio::recording_file::MIN_SAMPLES && !file.as_ref().is_some_and(|f| f.complete) {
            self.recovery.keep_in_memory(self.recorder.title(), samples, file);
        }
    }

    /// Runs in every frame, and also while the window is minimized and nothing is drawn.
    pub(super) fn check_closing(&mut self, ctx: &Context) {
        self.go_on_once_saved(ctx);
        let work = self.recorder.active || self.recovery.has_unsaved() || self.workbench.has_unsaved()
            || self.extension.as_ref().is_some_and(|ext| ext.unsaved());
        WORK_TO_SAVE.store(work && !self.closing.anyway, Ordering::Relaxed);
        if self.closing.anyway || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        // What was started is still done, and the files of a deleted project aren't looked for.
        self.finish_behind(std::time::Duration::from_secs(60));
        // Asked for again, while it still waits for the first time.
        if matches!(self.closing.asking, Some((Unsaved::Slow { .. }, _))) {
            self.closing.asking = None;
        }
        self.closing.asking = self.safe_to_close().err().map(|unsaved| (unsaved, Then::CloseApp));
        if self.closing.asking.is_some() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            ctx.request_repaint();
        }
    }

    pub(super) fn show_closing_dialog(&mut self, ctx: &Context) {
        if self.closing.asking.is_none() && self.closing.writing {
            return self.show_writing(ctx);
        }
        if self.closing.asking.is_none() {
            self.closing.asking = self.two_versions().map(|two| (two, Then::Nothing));
        }
        let Some((unsaved, then)) = self.closing.asking.clone() else { return };
        let slow = matches!(unsaved, Unsaved::Slow { .. });
        let title = match &unsaved {
            Unsaved::Slow { .. } => "Saving…",
            Unsaved::Recording { .. } | Unsaved::Running { .. } => "Recording Not Saved",
            Unsaved::Gone { .. } => "Project File Is Gone",
            Unsaved::TwoVersions { .. } => "Changed in Two Places",
            _ => "Changes Not Saved",
        };
        let two_versions = matches!(unsaved, Unsaved::TwoVersions { .. });
        let more = if let Unsaved::Recording { more, .. } = unsaved { more } else { 0 };
        let copying = self.closing.copying;
        enum Choice { TryAgain, Copy, CloseAnyway, Cancel, Mine, Other }
        let mut choice = None;
        let dismissed = components::modal_shell(ctx, "Closing", title, None, 520.0, |ui| {
            ui.label(RichText::new(unsaved.to_string()).color(INK));
            ui.add_space(4.0);
            if two_versions {
                ui.label(muted("Which one should be the project? The other stays in the folder as a file you can open."));
            } else if slow {
                ui.label(muted(match then {
                    Then::CloseApp => format!("{} closes as soon as it is saved. You can also save a copy somewhere else.", app_name()),
                    _ => "This goes on as soon as it is saved. You can also save a copy somewhere else.".into(),
                }));
            } else {
                ui.label(muted(match then {
                    Then::CloseApp if more > 0 => format!("If you close {} now, this and {} are lost.", app_name(), components::count(more, "more recording")),
                    Then::CloseApp => format!("If you close {} now, this is lost.", app_name()),
                    _ => "If you close the project now, this is lost.".into(),
                }));
            }
            components::modal_footer(ui, |ui| {
                if copying {
                    ui.disable();
                }
                if two_versions {
                    if ui.add(theme::primary_button("Use My Version").min_size(Vec2::new(136.0, 36.0))).clicked() {
                        choice = Some(Choice::Mine);
                    }
                    if ui.add(theme::secondary_button("Use the Other Version").min_size(Vec2::new(176.0, 36.0))).clicked() {
                        choice = Some(Choice::Other);
                    }
                    return;
                }
                if slow {
                    if ui.add(theme::primary_button("Save a Copy").min_size(Vec2::new(110.0, 36.0))).clicked() {
                        choice = Some(Choice::Copy);
                    }
                    if ui.add(theme::secondary_button("Cancel").min_size(Vec2::new(86.0, 36.0))).on_hover_text("Keeps the project open. It is saved meanwhile.").clicked() {
                        choice = Some(Choice::Cancel);
                    }
                    return;
                }
                if ui.add(theme::primary_button("Try Again").min_size(Vec2::new(96.0, 36.0))).clicked() {
                    choice = Some(Choice::TryAgain);
                }
                if !matches!(unsaved, Unsaved::Extension(_))
                    && ui.add(theme::secondary_button("Save a Copy").min_size(Vec2::new(110.0, 36.0))).clicked()
                {
                    choice = Some(Choice::Copy);
                }
                if ui.add(theme::secondary_button("Cancel").min_size(Vec2::new(86.0, 36.0))).clicked() {
                    choice = Some(Choice::Cancel);
                }
                if ui.add(theme::danger_button("Close Anyway").min_size(Vec2::new(116.0, 36.0))).clicked() {
                    choice = Some(Choice::CloseAnyway);
                }
            });
        });
        match choice {
            Some(Choice::Mine) => {
                self.closing.asking = None;
                self.when_saved(ctx, Then::UseMine(Box::new(then)));
            }
            Some(Choice::Other) => {
                let Some(project) = &mut self.workbench.project else { return };
                let (mine, other) = (project.path.clone().unwrap_or_default(), project.other_version.take());
                if matches!(then, Then::Nothing) {
                    self.closing.asking = None;
                    if let Some(other) = other.filter(|other| self.open_project_path(other.clone())) {
                        let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                        let open = format!("“{}” is open. Your version is “{}”.", name(&other), name(&mine));
                        self.when_open(|app| app.status_line = open);
                    }
                } else {
                    self.remember_project_path(other);
                    self.go_on(ctx, then);
                }
            }
            // Goes through the same checks, which ask again if they have to.
            Some(Choice::TryAgain) => {
                self.closing.asking = None;
                self.go_on(ctx, then);
            }
            Some(Choice::Copy) => {
                let Some(dest) = ask_where(&unsaved, self.workbench.project.as_ref().is_some_and(|p| p.is_vdesk_format)) else { return };
                let ctx = ctx.clone();
                self.save_copy(&unsaved, dest, move |app, saved| match saved {
                    Ok(()) => app.go_on(&ctx, then),
                    Err(e) => app.status_line = format!("Could not save a copy: {e:#}"),
                });
            }
            Some(Choice::CloseAnyway) => {
                if then == Then::CloseApp {
                    self.closing.anyway = true;
                } else {
                    self.closing.settled = self.workbench.project.as_ref().and_then(|p| p.revision().ok());
                }
                self.go_on(ctx, then);
            }
            Some(Choice::Cancel) => self.stay(),
            None if dismissed && slow && !copying => self.stay(),
            None if dismissed && !copying => {
                // They go on in the file of their own version.
                if let Some(project) = self.workbench.project.as_mut().filter(|_| two_versions) {
                    project.other_version = None;
                }
                self.closing.asking = None;
            }
            None => {}
        }
    }

    /// Nothing of what waited for the project happens.
    fn stay(&mut self) {
        self.closing.asking = None;
        if self.closing.regrouped.take().is_some() {
            self.status_line = "Kept the voice groups as they were.".into();
        }
        self.opening = None;
    }

    /// The project is locked while files are written that it goes on with.
    fn show_writing(&mut self, ctx: &Context) {
        let Some(title) = self.workbench.project.as_ref().map(|p| p.title.clone()) else { return };
        let copying = self.closing.copying;
        let (mut copy, mut unlock) = (false, false);
        let slow = Unsaved::Slow { title };
        let dismissed = components::modal_shell(ctx, "Closing", "Saving…", None, 520.0, |ui| {
            ui.label(RichText::new(slow.to_string()).color(INK));
            ui.add_space(4.0);
            ui.label(muted("This goes on as soon as it is saved. You can also save a copy somewhere else."));
            components::modal_footer(ui, |ui| {
                if copying {
                    ui.disable();
                }
                copy = ui.add(theme::primary_button("Save a Copy").min_size(Vec2::new(110.0, 36.0))).clicked();
                unlock = ui.add(theme::secondary_button("Don't Wait").min_size(Vec2::new(96.0, 36.0))).on_hover_text("Goes on with the project while it is saved.").clicked();
            });
        });
        if copy {
            if let Some(dest) = ask_where(&slow, self.workbench.project.as_ref().is_some_and(|p| p.is_vdesk_format)) {
                self.save_copy(&slow, dest, |app, saved| {
                    app.closing.writing &= saved.is_err();
                    app.status_line = match saved {
                        Ok(()) => "Saved a copy.".into(),
                        Err(e) => format!("Could not save a copy: {e:#}"),
                    };
                });
            }
        }
        if unlock || dismissed && !copying {
            self.closing.writing = false;
        }
    }

    /// The project that opens with the app.
    pub(super) fn remember_project_path(&mut self, path: Option<PathBuf>) {
        self.settings.last_project_path = path.map(|p| p.to_string_lossy().into_owned());
        let _ = self.storage.save_settings(&self.settings);
    }

    pub(super) fn go_on(&mut self, ctx: &Context, then: Then) {
        self.closing.asking = None;
        match then {
            Then::Nothing => {}
            Then::CloseApp => ctx.send_viewport_cmd(ViewportCommand::Close),
            Then::CloseProject => {
                if self.close_project() {
                    self.status_line = "Closed the project.".into();
                }
            }
            Then::Open(path, how) => {
                self.open(path, how);
            }
            Then::Regroup(_) | Then::ShowRegrouped | Then::UseMine(_) => self.when_saved(ctx, then),
        }
    }

    /// Writes on another thread, as the copy can be large and go to a slow drive. A recording
    /// stays in memory until its own copy is whole.
    pub(super) fn save_copy(&mut self, unsaved: &Unsaved, dest: PathBuf, then: impl FnOnce(&mut Self, anyhow::Result<()>) + 'static) {
        self.closing.copying = true;
        let then = |app: &mut Self, result| {
            app.closing.copying = false;
            then(app, result);
        };
        match unsaved {
            Unsaved::Project { .. } | Unsaved::Gone { .. } | Unsaved::Slow { .. } => {
                let Some(project) = self.workbench.project.clone() else { return then(self, Err(anyhow::anyhow!("The project is closed."))) };
                let write = move || {
                    project.save_to(&dest)?;
                    if let Some(path) = &project.path {
                        crate::project::bring_along(path, &dest, true).context("The project is saved")?;
                    }
                    project.revision()
                };
                self.write_behind(write, move |app, saved| {
                    let saved = saved.map_err(Into::into).and_then(|saved| saved);
                    let saved = saved.map(|revision| { app.closing.settled = Some(revision); });
                    then(app, saved);
                });
            }
            Unsaved::Running { .. } => {
                if !self.recorder.active {
                    return then(self, Err(anyhow::anyhow!("The recording has stopped.")));
                }
                let samples = self.recorder.finish();
                let file = self.recorder.take_file();
                if samples.is_empty() {
                    return then(self, Err(anyhow::anyhow!("Nothing was recorded.")));
                }
                let title = self.recorder.title().to_owned();
                if file.as_ref().is_some_and(|f| f.complete) {
                    // What is all on disk is offered at the next start as well.
                    let write = move || (write_whole(&dest, &samples), file);
                    return self.write_behind(write, move |app, done| {
                        let written = done.map_err(Into::into).and_then(|(written, file)| { drop(file); written });
                        app.recovery.look();
                        then(app, written);
                    });
                }
                let id = self.recovery.keep_in_memory(&title, samples, file);
                self.copy_from_memory(id, dest, then);
            }
            Unsaved::Recording { id, .. } => self.copy_from_memory(*id, dest, then),
            Unsaved::Extension(_) | Unsaved::TwoVersions { .. } => then(self, Err(anyhow::anyhow!("This can't be saved as a copy."))),
        }
    }

    fn copy_from_memory(&mut self, id: HeldId, dest: PathBuf, then: impl FnOnce(&mut Self, anyhow::Result<()>) + 'static) {
        let samples = match self.recovery.only_in_memory(id) {
            Ok(samples) => samples,
            Err(e) => return then(self, Err(e)),
        };
        self.write_behind(move || write_whole(&dest, &samples), move |app, written| {
            let written = written.map_err(Into::into).and_then(|written| written);
            if written.is_ok() {
                app.recovery.forget_exported(id);
            }
            then(app, written);
        });
    }
}

fn write_whole(dest: &Path, samples: &[f32]) -> anyhow::Result<()> {
    crate::audio::write_wav_16k(dest, samples)?;
    is_whole(dest, samples.len())
}

/// Nothing is given up for a copy before it is there with every sample.
fn is_whole(wav: &Path, samples: usize) -> anyhow::Result<()> {
    let length = hound::WavReader::open(wav).context("The copy can't be read")?.duration();
    let bytes = std::fs::metadata(wav)?.len();
    anyhow::ensure!(length as usize == samples && bytes >= samples as u64 * 2, "The copy is not complete.");
    Ok(())
}

fn ask_where(unsaved: &Unsaved, vdesk: bool) -> Option<PathBuf> {
    let (title, kind, ext) = match unsaved {
        Unsaved::Project { title, .. } | Unsaved::Gone { title } | Unsaved::Slow { title } => (title.as_str(), "Project", if vdesk { "vdesk" } else { "verbatim.json" }),
        Unsaved::Recording { title, .. } => (title.as_str(), "Audio", "wav"),
        _ => ("Recording", "Audio", "wav"),
    };
    crate::file_dialog()
        .set_title("Save a Copy")
        .set_file_name(format!("{}.{ext}", crate::worker::file_stem_for(title)))
        .add_filter(kind, &[ext.rsplit('.').next().unwrap_or(ext)])
        .save_file()
}

/// Something would be lost, or has to be stopped first, if Windows ended the app right now.
static WORK_TO_SAVE: AtomicBool = AtomicBool::new(false);

/// Windows ends an app at shutdown without closing its window. While there is something to
/// save, this holds the shutdown and closes the window instead, so [`VerbatimApp::check_closing`]
/// saves it or asks. Once the app is gone, or the user insists, the shutdown goes on.
#[cfg(windows)]
pub(super) fn watch_shutdown(frame: &eframe::Frame) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(RawWindowHandle::Win32(win)) = frame.window_handle().map(|h| h.as_raw()) {
        shutdown::watch(win.hwnd.get() as _);
    }
}

#[cfg(not(windows))]
pub(super) fn watch_shutdown(_frame: &eframe::Frame) {}

#[cfg(windows)]
mod shutdown {
    use super::*;
    use std::sync::atomic::AtomicIsize;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::Shutdown::{ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, PostMessageW, SetWindowLongPtrW, GWLP_WNDPROC, WM_CLOSE, WM_QUERYENDSESSION, WNDPROC,
    };

    /// The window's own procedure.
    static NEXT: AtomicIsize = AtomicIsize::new(0);

    pub fn watch(hwnd: HWND) {
        NEXT.store(unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, procedure as *const () as isize) }, Ordering::Relaxed);
    }

    unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_QUERYENDSESSION {
            if WORK_TO_SAVE.load(Ordering::Relaxed) {
                let reason: Vec<u16> = "Saving your work\0".encode_utf16().collect();
                ShutdownBlockReasonCreate(hwnd, reason.as_ptr());
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
                return 0;
            }
            // Left from a shutdown the user took back.
            ShutdownBlockReasonDestroy(hwnd);
        }
        let next: WNDPROC = std::mem::transmute(NEXT.load(Ordering::Relaxed));
        CallWindowProcW(next, hwnd, msg, w, l)
    }

    /// A message-only window stands in for the app's, so nothing shows on screen.
    #[test]
    fn a_shutdown_waits_only_while_there_is_work_to_save() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, PeekMessageW, SendMessageW, HWND_MESSAGE, MSG, PM_REMOVE,
        };
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        unsafe {
            let hwnd = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
            assert!(!hwnd.is_null());
            watch(hwnd);
            let closed = || {
                let mut msg: MSG = std::mem::zeroed();
                PeekMessageW(&mut msg, hwnd, WM_CLOSE, WM_CLOSE, PM_REMOVE) != 0
            };
            WORK_TO_SAVE.store(true, Ordering::Relaxed);
            assert_eq!(SendMessageW(hwnd, WM_QUERYENDSESSION, 0, 0), 0, "asks Windows to wait");
            assert!(closed(), "and closes the window the normal way");
            WORK_TO_SAVE.store(false, Ordering::Relaxed);
            assert_eq!(SendMessageW(hwnd, WM_QUERYENDSESSION, 0, 0), 1);
            assert!(!closed());
            DestroyWindow(hwnd);
        }
    }
}
