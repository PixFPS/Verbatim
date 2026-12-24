//! What happens when the Recycle Bin can't take something: nothing, until the user confirms
//! a second time that it goes for good.
use super::{components, VerbatimApp};
use crate::audio::recording_file::RecordingFile;
use crate::project::same_file;
use crate::storage::JobStatus;
use crate::theme::{self, muted, INK};
use crate::worker::WorkerCommand;
use egui::{Context, RichText, Vec2};
use std::path::{Path, PathBuf};

const FILES_CHANGED: &str = "Project files changed. Check the folder and try again.";

pub(super) struct DeleteForGood {
    pub(super) title: String,
    pub(super) doomed: Doomed,
}

pub(super) enum Doomed {
    /// The project file, and everything that goes with it.
    Project { file: Option<PathBuf>, paths: Vec<PathBuf>, job_id: Option<String> },
    /// The folder of an unfinished recording.
    Recording(PathBuf),
    WordPack(PathBuf),
}

impl VerbatimApp {
    /// After a delete that failed: offers to delete for good if that is the only way.
    /// Otherwise says what went wrong.
    pub(super) fn delete_failed(&mut self, error: &anyhow::Error, title: &str, doomed: Doomed) {
        if crate::recycle::cant_recycle(error) {
            self.delete_for_good = Some(DeleteForGood { title: title.into(), doomed });
        }
        self.status_line = format!("Couldn't delete “{title}”: {error:#}.");
    }

    pub(super) fn show_delete_for_good(&mut self, ctx: &Context) {
        let Some(pending) = &self.delete_for_good else { return };
        let title = pending.title.clone();
        let deleting = self.deleting;
        let (mut confirmed, mut canceled) = (false, false);
        let closed = components::modal_shell(ctx, "Delete Permanently", &format!("Permanently delete “{title}”?"), None, 460.0, |ui| {
            ui.label(RichText::new("Windows can't move it to the Recycle Bin, so nothing was deleted yet.").color(INK));
            ui.add_space(4.0);
            ui.label(muted("If you delete it permanently, you can't get it back."));
            components::modal_footer(ui, |ui| {
                if deleting {
                    ui.disable();
                }
                if ui.add(theme::danger_button("Delete Permanently").min_size(Vec2::new(150.0, 36.0))).clicked() {
                    confirmed = true;
                }
                if ui.add(theme::secondary_button("Cancel").min_size(Vec2::new(86.0, 36.0))).clicked() {
                    canceled = true;
                }
            });
        });
        if deleting || !confirmed && !canceled && !closed {
            return;
        }
        if !confirmed {
            self.delete_for_good = None;
            self.status_line = format!("Kept “{title}”.");
            return;
        }
        let say = |result: anyhow::Result<()>, title: &str| match result {
            Ok(()) => format!("Permanently deleted “{title}”."),
            Err(e) => format!("Couldn't delete all of “{title}”: {e:#}"),
        };
        // The dialog stays until its files are gone.
        if let Doomed::Project { file, paths, job_id } = &pending.doomed {
            let (file, paths, job_id) = (file.clone(), paths.clone(), job_id.clone());
            let last = file.clone();
            self.delete_files(file, paths, job_id, move |paths| delete_all(paths, last.as_deref()), move |app, result| {
                app.delete_for_good = None;
                if let Some(result) = result {
                    app.status_line = say(result, &title);
                }
            });
            return;
        }
        let Some(pending) = self.delete_for_good.take() else { return };
        let result = match pending.doomed {
            Doomed::Project { .. } => return,
            Doomed::Recording(dir) => {
                let result = RecordingFile::claim(&dir).and_then(RecordingFile::delete);
                self.recovery.look();
                result
            }
            Doomed::WordPack(path) => std::fs::remove_file(&path).map_err(Into::into).map(|()| {
                self.settings.word_packs.retain(|id| path.file_stem().is_none_or(|s| s != id.as_str()));
                let _ = self.storage.save_settings(&self.settings);
            }),
        };
        self.status_line = say(result, &title);
    }

    /// What decides which files go with a project, to look for them on another thread.
    pub(super) fn listing(&self) -> Listing {
        Listing {
            jobs: self.jobs.iter().map(|j| Job { id: j.id.clone(), source: j.source_path.clone(), project: j.project_path.as_ref().map(PathBuf::from) }).collect(),
            root: crate::models::projects_dir(),
            recordings: self.recovery.root(),
        }
    }

    /// Runs `delete` on a project's files, or only a job's recording, and then closes and
    /// forgets what is gone. All of that looks at disks and can take a while, so `then` gets the
    /// result later: `None` if the files changed since the user was asked. Until then
    /// `self.deleting` keeps anything from being saved beside them.
    pub(super) fn delete_files(
        &mut self,
        file: Option<PathBuf>,
        paths: Vec<PathBuf>,
        job_id: Option<String>,
        delete: impl FnOnce(&[PathBuf]) -> anyhow::Result<()> + Send + 'static,
        then: impl FnOnce(&mut Self, Option<anyhow::Result<()>>) + 'static,
    ) {
        self.workbench.finish_saving();
        self.deleting = true;
        let listing = self.listing();
        let open = self.workbench.project.as_ref().and_then(|p| p.path.clone());
        let look = move || {
            // The app's own clean-up may have taken something meanwhile. Anything new was never
            // asked about.
            let still = {
                let (listing, file, job_id) = (listing.clone(), file.clone(), job_id.clone());
                move || listing.files_to_delete(file.as_deref(), job_id.as_deref()).ok()
                    .filter(|now| now.iter().all(|path| paths.contains(path)) && (!now.is_empty() || paths.is_empty()))
            };
            still()?;
            // Asked before the files are gone, when two spellings of a path can still be compared.
            let is_open = file.as_deref().zip(open.as_deref()).is_some_and(|(f, open)| same_file(open, f));
            let rows = listing.rows_of(file.as_deref(), job_id.as_deref());
            Some((file, still, is_open, rows))
        };
        self.behind(look, |app, found| match found {
            Ok(Some((file, still, is_open, rows))) => app.delete_now(file, still, is_open, rows, delete, then),
            _ => {
                app.deleting = false;
                app.status_line = FILES_CHANGED.into();
                then(app, None);
            }
        });
    }

    fn delete_now(
        &mut self,
        file: Option<PathBuf>,
        still: impl FnOnce() -> Option<Vec<PathBuf>> + Send + 'static,
        is_open: bool,
        rows: Vec<String>,
        delete: impl FnOnce(&[PathBuf]) -> anyhow::Result<()> + Send + 'static,
        then: impl FnOnce(&mut Self, Option<anyhow::Result<()>>) + 'static,
    ) {
        // Release the audio first, but keep the editor and undo history if Windows refuses.
        if is_open {
            self.player.stop();
        }
        if file.is_none() {
            // A recording waiting for Retry is held open.
            let sources: Vec<String> = self.jobs.iter().filter(|j| rows.contains(&j.id)).map(|j| j.source_path.clone()).collect();
            sources.iter().for_each(|s| self.recovery.let_go(s));
        }
        for job in self.jobs.iter().filter(|j| rows.contains(&j.id) && j.status == JobStatus::Queued) {
            let _ = self.worker.cmd_tx.send(WorkerCommand::CancelJob(job.id.clone()));
        }
        let a_project = file.is_some();
        let take = move || {
            // The project goes last, so that after a failure there is still something to try again.
            let last_first = |paths: &[PathBuf]| delete(&paths.iter().rev().cloned().collect::<Vec<_>>());
            let now = || still().ok_or_else(|| anyhow::anyhow!(FILES_CHANGED));
            let result = match &file {
                Some(file) => crate::project::delete_with(file, now, last_first),
                None => now().and_then(|paths| last_first(&paths)),
            };
            let gone = file.map_or(result.is_ok(), |f| !f.exists());
            (result, gone)
        };
        self.write_behind(take, move |app, taken| {
            app.deleting = false;
            let (result, gone) = taken.unwrap_or_else(|stopped| (Err(stopped.into()), false));
            if gone {
                if is_open {
                    app.forget_project();
                }
                for id in &rows {
                    let _ = app.storage.delete_job(id);
                }
                app.jobs.retain(|j| !rows.contains(&j.id));
                if a_project {
                    if let Some(search) = &mut app.search {
                        search.project_deleted();
                    }
                    app.known_voices.project_deleted();
                }
                if let Some(ext) = app.extension.as_mut().filter(|_| a_project) {
                    ext.project_deleted();
                }
            }
            app.recovery.look();
            then(app, Some(result));
        });
    }
}

#[derive(Clone)]
struct Job {
    id: String,
    source: String,
    project: Option<PathBuf>,
}

/// The jobs and folders of the app as they were when this was made.
#[derive(Clone)]
pub(super) struct Listing {
    jobs: Vec<Job>,
    root: PathBuf,
    recordings: PathBuf,
}

impl Listing {
    fn is_mine(j: &Job, project_file: Option<&Path>, job_id: Option<&str>) -> bool {
        job_id == Some(j.id.as_str()) || project_file.zip(j.project.as_deref()).is_some_and(|(f, p)| same_file(p, f))
    }

    /// The jobs that this project, or this job, is about.
    fn rows_of(&self, project_file: Option<&Path>, job_id: Option<&str>) -> Vec<String> {
        self.jobs.iter().filter(|j| Self::is_mine(j, project_file, job_id)).map(|j| j.id.clone()).collect()
    }

    /// The folder holding the recording a job was made from, if this app saved it there for
    /// that job and no other project or job needs it.
    pub(super) fn recording_of(&self, project_file: Option<&Path>, job_id: Option<&str>) -> Option<PathBuf> {
        let mine = |j: &&Job| Self::is_mine(j, project_file, job_id);
        let dirs = self.jobs.iter().filter(mine).filter_map(|j| {
            let dir = crate::project::recording_folder(&j.source, &self.root)?;
            let shared = self.jobs.iter().any(|other| other.source == j.source && !mine(&other));
            (!shared).then_some(dir)
        });
        dirs.last()
    }

    /// Everything that goes when the user deletes a project, or a job without one.
    pub(super) fn files_to_delete(&self, file: Option<&Path>, job_id: Option<&str>) -> anyhow::Result<Vec<PathBuf>> {
        let mut paths = match file {
            Some(file) => crate::project::owned_files(file, &crate::project::deletion_target(file, &self.root)?),
            None => Vec::new(),
        };
        let job = self.jobs.iter().find(|j| job_id == Some(j.id.as_str()));
        // Its transcript is elsewhere now, and this only takes the row off the list.
        if file.is_none() && job.is_some_and(|j| j.project.is_some()) {
            return Ok(paths);
        }
        paths.extend(self.recording_of(file, job_id));
        if file.is_none() {
            if let Some(job) = job.filter(|_| !paths.is_empty()) {
                paths.extend(crate::audio::recording_file::folders_of_job(&self.recordings, &job.source));
            }
        }
        Ok(paths)
    }
}

/// Deletes for good, the project file last, so that a failure leaves something to try again.
fn delete_all(paths: &[PathBuf], project_file: Option<&Path>) -> anyhow::Result<()> {
    let last = |p: &Path| project_file.is_some_and(|f| same_file(p, f));
    for path in paths {
        if path.is_dir() {
            let mut files: Vec<PathBuf> = std::fs::read_dir(path)?.flatten().map(|e| e.path()).collect();
            files.sort_by_key(|f| last(f));
            files.iter().try_for_each(std::fs::remove_file)?;
            std::fs::remove_dir(path)?;
        } else if !last(path) {
            std::fs::remove_file(path)?;
        }
    }
    match project_file {
        Some(file) if file.exists() => Ok(std::fs::remove_file(file)?),
        _ => Ok(()),
    }
}

#[test]
fn a_permanent_delete_takes_the_project_file_last() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("project");
    std::fs::create_dir(&folder).unwrap();
    let (file, audio) = (folder.join("a.verbatim.json"), folder.join("track_1.wav"));
    for f in [&file, &audio] {
        std::fs::write(f, "x").unwrap();
    }
    let paths = [folder.clone()];
    let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&audio).unwrap();
    assert!(delete_all(&paths, Some(&file)).is_err());
    assert!(file.exists());
    drop(held);
    delete_all(&paths, Some(&file)).unwrap();
    assert!(!folder.exists());
}

/// Says which files stay beside a deleted project.
pub(super) fn what_stays(stays: &crate::project::Staying) -> String {
    let stays = crate::project::Staying {
        files: stays.files.iter().map(|name| components::short_name(name)).collect(),
        other_project: stays.other_project.as_deref().map(components::short_name),
    };
    let names = match stays.files.as_slice() {
        [] => return "Other files in its folder stay where they are.".into(),
        [one] => return match &stays.other_project {
            Some(other) if other != one => format!("{one} stays, as {other} may need it."),
            _ => format!("{one} stays in the folder."),
        },
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b} and {c}"),
        [a, b, more @ ..] => format!("{a}, {b} and {}", components::count(more.len(), "more file")),
    };
    match &stays.other_project {
        Some(other) => format!("{names} stay in the folder, as {other} may need them."),
        None => format!("{names} stay in the folder."),
    }
}

#[test]
fn the_dialog_names_what_stays() {
    let say = |files: &[&str], other: Option<&str>| what_stays(&crate::project::Staying {
        files: files.iter().map(|f| f.to_string()).collect(),
        other_project: other.map(Into::into),
    });
    assert_eq!(say(&[], None), "Other files in its folder stay where they are.");
    assert_eq!(say(&["call.srt"], None), "call.srt stays in the folder.");
    let long = format!("{}.version-2.verbatim.json", "é".repeat(200));
    assert_eq!(say(&[&long], None), format!("{}….version-2.verbatim.json stays in the folder.", "é".repeat(35)));
    assert_eq!(say(&["a.wav", "b.wav", "c", "d"], None), "a.wav, b.wav and 2 more files stay in the folder.");
    assert_eq!(say(&["a.wav", "b.wav"], Some("x.vdesk")), "a.wav and b.wav stay in the folder, as x.vdesk may need them.");
}
