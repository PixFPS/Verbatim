//! Which files belong to a project, and so go when it is deleted. What the user put beside
//! it stays.
//!
//! An app built on this one may have been used on a project before, or on another PC. So the
//! files such apps write follow one rule that every app knows: `<project>.<app>-<what>.json`,
//! in small letters, like `call.notes-summary.json`. `<project>` is
//! the name of the project without `.verbatim.json`, or whole as in `call.json.notes-summary.json`.
//! `<track>` may stand for it, and `.old-<date>` may come before the ending.
use super::{backup_path, name_parts, Lock, Project};
use crate::safe_file;
use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// What the app makes for each track, besides the audio.
const TRACK_FILES: [&str; 5] = ["words.json", "corrections.json", "overlap.json", "spans.json", "diarize_cache.json"];

/// Only recycle a whole folder when its name and contents match a worker job.
/// For imported projects, shared folders and unexpected files, keep siblings.
pub fn deletion_target(project_file: &Path, projects_root: &Path) -> Result<PathBuf> {
    deletion_target_with(project_file, projects_root, crate::spec::spec().extra_sidecar_suffixes)
}

pub(super) fn deletion_target_with(project_file: &Path, projects_root: &Path, extra: &[&str]) -> Result<PathBuf> {
    let file = std::path::absolute(project_file)?;
    anyhow::ensure!(file.symlink_metadata()?.is_file(), "Expected a project file");
    // Without what it says, nobody knows which audio and voiceprints are its own, and they would stay.
    safe_file::insist(|| fs::File::open(&file)).context("Another program is using the project")?;
    let folder = file.parent().context("The project file has no folder")?;
    if !made_for(folder, &file) || !folder.symlink_metadata()?.is_dir()
        || folder.canonicalize()?.parent() != Some(projects_root.canonicalize()?.as_path())
    {
        return Ok(file);
    }
    let Some(mine) = Belongings::of(&file, extra).filter(|mine| !mine.tracks.is_empty()) else { return Ok(file) };
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() || !entry.file_name().to_str().is_some_and(|name| mine.has(name) || mine.has_audio(name)) {
            return Ok(file);
        }
    }
    Ok(folder.to_path_buf())
}

/// Whether the app made this folder for this project: `<date>_<title>_<id>`.
fn made_for(folder: &Path, file: &Path) -> bool {
    let name = |p: &Path| p.file_name().and_then(|n| n.to_str()).map(str::to_string);
    let (Some(folder), Some(file)) = (name(folder), name(file)) else { return false };
    let Some(stem) = file.strip_suffix(".verbatim.json") else { return false };
    let Some((timestamp, rest)) = folder.split_once('_') else { return false };
    let Some((title, id)) = rest.rsplit_once('_') else { return false };
    (title == stem || title == name_parts(&file).0)
        && id.len() == 8
        && id.bytes().all(|b| b.is_ascii_alphanumeric())
        && chrono::NaiveDateTime::parse_from_str(timestamp, "%Y%m%d-%H%M%S").is_ok()
}

/// Everything of this project that goes when `target` from [`deletion_target`] does: a whole
/// folder has it all. Otherwise each file by itself, the project file first.
pub fn owned_files(project_file: &Path, target: &Path) -> Vec<PathBuf> {
    let mut files = vec![target.to_path_buf()];
    if target.is_dir() {
        return files;
    }
    let Some(mine) = Belongings::of(project_file, crate::spec::spec().extra_sidecar_suffixes) else { return files };
    let folder = target.parent().unwrap_or(Path::new(""));
    // The audio is only a copy where the app put it itself. Anywhere else it may be the only one.
    let own_folder = made_for(folder, target);
    let shared = other_project(project_file).is_some();
    let goes = |file: &Path| {
        let Some(name) = file.file_name().and_then(|n| n.to_str()) else { return false };
        if is_leftover(name) {
            // It can hold the whole transcript, and doesn't say of which project here.
            return safe_file::is_cut_off(file);
        }
        mine.is_about_project(name) || !shared && (mine.is_about_track(name) || own_folder && (mine.has(name) || mine.has_audio(name)))
    };
    let mut more: Vec<PathBuf> = fs::read_dir(folder).into_iter().flatten().flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|file| goes(file))
        .filter(|p| p.file_name() != target.file_name())
        .collect();
    more.sort();
    files.extend(more);
    files
}

/// Lists what goes with a project and has `delete` take it, while nobody can save anything more
/// beside it. What was being saved comes first and is in the list. What comes later finds no
/// project any more.
pub fn delete_with(project_file: &Path, list: impl FnOnce() -> Result<Vec<PathBuf>>, delete: impl FnOnce(&[PathBuf]) -> Result<()>) -> Result<()> {
    anyhow::ensure!(project_file.is_file(), "The project was moved or deleted");
    let lock = Lock::take(project_file)?;
    let going = list()?;
    // The lock is a file in there. Without the folder nothing more can be saved either.
    let whole_folder = going.iter().any(|path| project_file.parent() == Some(path) || path.is_dir() && project_file.starts_with(path));
    let _lock = (!whole_folder).then_some(lock);
    delete(&going)
}

/// What stays when a project is deleted, for the user to know.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Staying {
    /// Names of files that seem to be part of the project or lie in its own folder.
    pub files: Vec<String>,
    /// Another project beside it, which may need the audio.
    pub other_project: Option<String>,
}

/// What stays when `going` from [`owned_files`] goes.
pub fn staying_files(project_file: &Path, going: &[PathBuf]) -> Staying {
    let Some(folder) = project_file.parent().filter(|folder| !going.iter().any(|g| g == folder)) else { return Staying::default() };
    let own_folder = made_for(folder, project_file);
    let tracks = Belongings::of(project_file, &[]);
    let mut files: Vec<String> = fs::read_dir(folder).into_iter().flatten().flatten()
        .filter(|e| !going.iter().any(|g| g.file_name() == Some(&e.file_name())))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| own_folder || tracks.as_ref().is_some_and(|t| t.has_audio(name)))
        .filter(|name| !is_leftover(name))
        .collect();
    files.sort();
    let other_project = other_project(project_file).filter(|_| !files.is_empty());
    Staying { files, other_project }
}

/// The name of another project in the same folder, also another version of this one.
fn other_project(project_file: &Path) -> Option<String> {
    let this = project_file.file_name()?;
    let mut others: Vec<PathBuf> = fs::read_dir(project_file.parent()?).ok()?.flatten().map(|e| e.path())
        .filter(|p| p.file_name() != Some(this) && p.is_file()).collect();
    others.sort();
    let is_project = |p: &PathBuf| {
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        let sidecar = name.strip_suffix(".json").and_then(|n| n.rsplit_once('.')).is_some_and(|(_, what)| what.contains('-') || what.ends_with("_cache"))
            || TRACK_FILES.iter().any(|kind| name.ends_with(&format!(".{kind}")));
        name.ends_with(".verbatim.json") || name.ends_with(".vdesk")
            || name.ends_with(".json") && !sidecar && Project::load(p).is_ok()
    };
    others.iter().find(|p| is_project(p))?.file_name().map(|n| n.to_string_lossy().into_owned())
}

struct Belongings<'a> {
    file: String,
    backup: String,
    stem: String,
    /// The name of the first version of the project.
    first: String,
    /// Tracks the app made, by the names it gives them.
    tracks: Vec<String>,
    extra: &'a [&'a str],
}

impl<'a> Belongings<'a> {
    fn of(file: &Path, extra: &'a [&'a str]) -> Option<Self> {
        let backup = backup_path(file);
        let name = file.file_name()?.to_str()?.to_string();
        // A damaged project still owns its audio.
        let read_backup = || Project::parse_project(file, &fs::read_to_string(&backup).ok()?).ok();
        let sources = Project::load(file).ok().or_else(read_backup).map(|p| p.audio_sources).unwrap_or_default();
        let made_here = |(source, path): &(String, PathBuf)| {
            (matches!(source.as_str(), "audio" | "mic") || source.strip_prefix("track_").is_some_and(|n| n.parse::<usize>().is_ok()))
                && path.file_name().is_some_and(|n| *n == *format!("{source}.wav"))
        };
        Some(Self {
            backup: backup.file_name()?.to_string_lossy().into_owned(),
            stem: stem_of(&name).into(),
            first: name_parts(&name).0.into(),
            tracks: sources.into_iter().filter(made_here).map(|(source, _)| source).collect(),
            file: name,
            extra,
        })
    }

    fn has_audio(&self, name: &str) -> bool {
        // The second one is what is left when writing the first was cut off.
        name.strip_suffix(".wav").map(|n| n.strip_suffix(".part").unwrap_or(n)).is_some_and(|source| self.tracks.iter().any(|t| t == source))
    }

    /// Everything but the audio, in a folder of its own.
    fn has(&self, name: &str) -> bool {
        self.is_about_project(name) || self.is_about_track(name) || self.is_sidecar(name, &self.first) || is_leftover(name)
    }

    fn is_about_project(&self, name: &str) -> bool {
        name == self.file || name == self.backup || self.is_sidecar(name, &self.stem) || self.is_sidecar(name, &self.file) || is_old_leftover(name, &self.stem)
    }

    fn is_about_track(&self, name: &str) -> bool {
        name == "diarize_cache.json" && self.tracks.iter().any(|t| t == "audio")
            || self.tracks.iter().any(|track| {
                let kind = name.strip_prefix(track.as_str()).and_then(|rest| rest.strip_prefix('.'));
                kind.is_some_and(|kind| TRACK_FILES.contains(&kind)) || self.is_sidecar(name, track)
            })
    }

    /// Written by an app built on this one for `owner`, a project or one of its tracks.
    fn is_sidecar(&self, name: &str, owner: &str) -> bool {
        let Some(suffix) = name.strip_prefix(owner) else { return false };
        self.extra.contains(&suffix) && !suffix.is_empty() || is_sidecar_ending(suffix)
    }
}

/// The stem of a project's file name, which the files beside it start with.
fn stem_of(name: &str) -> &str {
    name.strip_suffix(".verbatim.json").unwrap_or_else(|| name.rsplit_once('.').map_or(name, |(stem, _)| stem))
}

/// What apps built on this one keep beside a project, each with the rest of its name, and whether
/// the whole file name of the project comes before that.
fn sidecars(project_file: &Path) -> Result<Vec<(PathBuf, bool, String)>> {
    let extra = crate::spec::spec().extra_sidecar_suffixes;
    let file = project_file.file_name().unwrap_or_default().to_string_lossy();
    let stem = stem_of(&file);
    let mut all = vec![];
    let folder = project_file.parent().context("The project file has no folder")?;
    if !folder.is_dir() {
        return Ok(all);
    }
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let ending = |owner: &str| name.strip_prefix(owner).filter(|s| extra.contains(s) && !s.is_empty() || is_sidecar_ending(s)).map(str::to_string);
        let found = ending(&file).map(|s| (true, s)).or_else(|| ending(stem).map(|s| (false, s)));
        if let Some((whole, suffix)) = found.filter(|_| entry.file_type().is_ok_and(|t| t.is_file())) {
            all.push((entry.path(), whole, suffix));
        }
    }
    all.sort();
    Ok(all)
}

/// Copies everything apps keep beside the project `from` to `to`, for a project that goes on in
/// another file: its reviews, reports and corrected dates. Something else of `to` stays under a
/// name with the date. With `only_these`, also what `from` has nothing instead of.
pub fn bring_along(from: &Path, to: &Path, only_these: bool) -> Result<()> {
    if from == to {
        return Ok(());
    }
    let to_file = to.file_name().unwrap_or_default().to_string_lossy();
    let place = |whole: bool, suffix: &str| to.with_file_name(format!("{}{suffix}", if whole { &to_file } else { stem_of(&to_file) }));
    let mine: Vec<(PathBuf, PathBuf)> = sidecars(from)?.into_iter().map(|(path, whole, suffix)| (path, place(whole, &suffix))).collect();
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    for (there, whole, suffix) in sidecars(to)?.into_iter().filter(|(_, _, suffix)| !suffix.starts_with(".old-")) {
        let new = mine.iter().find(|(_, dest)| *dest == there).map(|(path, _)| safe_file::insist(|| fs::read(path))).transpose()?;
        let old = safe_file::insist(|| fs::read(&there))?;
        if new.as_ref() == Some(&old) || new.is_none() && !only_these {
            continue;
        }
        let names = std::iter::once(String::new()).chain((2..).map(|n| format!("-{n}")));
        let free = names.map(|n| place(whole, &format!(".old-{stamp}{n}{suffix}"))).find(|p| !p.exists()).context("No free name")?;
        safe_file::write(&free, &old)?;
        if new.is_none() {
            safe_file::insist(|| fs::remove_file(&there))?;
        }
    }
    for (path, dest) in mine {
        let name = || format!("“{}” couldn't be brought along", path.file_name().unwrap_or_default().to_string_lossy());
        let bytes = safe_file::insist(|| fs::read(&path)).with_context(name)?;
        if fs::read(&dest).ok().as_ref() != Some(&bytes) {
            safe_file::write(&dest, &bytes).with_context(name)?;
        }
    }
    Ok(())
}

/// Removes what is beside `from` and just as well beside `to`, once `from` is gone.
pub(super) fn drop_brought(from: &Path, to: &Path) {
    let to_file = to.file_name().unwrap_or_default().to_string_lossy().into_owned();
    for (path, whole, suffix) in sidecars(from).unwrap_or_default() {
        let dest = to.with_file_name(format!("{}{suffix}", if whole { &to_file } else { stem_of(&to_file) }));
        if fs::read(&path).ok().zip(fs::read(dest).ok()).is_some_and(|(a, b)| a == b) {
            let _ = fs::remove_file(path);
        }
    }
}

/// `.<app>-<what>.json`, see the top of this file.
fn is_sidecar_ending(suffix: &str) -> bool {
    let Some(what) = suffix.strip_prefix('.').and_then(|s| s.strip_suffix(".json")) else { return false };
    let what = match what.strip_prefix("old-").and_then(|rest| rest.split_once('.')) {
        Some((date, what)) if date.bytes().all(|b| b.is_ascii_digit() || b == b'-') => what,
        Some(_) => return false,
        None => what,
    };
    let parts: Vec<&str> = what.split('-').collect();
    parts.len() > 1 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
        // `call.version-2.json` and an import are projects.
        && !matches!(parts[0], "version" | "import")
}

/// A save that was cut off or is under way, or the lock of a project.
fn is_leftover(name: &str) -> bool {
    safe_file::is_name_or_lock(name) || safe_file::is_name_beside_ours(name)
}

/// What a save of an older version that was cut off left: `call.verbatim.<id>.tmp`.
fn is_old_leftover(name: &str, stem: &str) -> bool {
    let id = name.strip_suffix(".tmp").and_then(|n| n.strip_prefix(stem)?.strip_prefix(".verbatim."));
    id.is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(dir: &Path, name: &str) -> (PathBuf, PathBuf) {
        let own = dir.join(name);
        fs::create_dir_all(&own).unwrap();
        let project = own.join("call.verbatim.json");
        let mut owner = Project::new_empty("call".into());
        for track in ["mic", "audio"] {
            owner.audio_sources.insert(track.into(), own.join(format!("{track}.wav")));
            for kind in TRACK_FILES {
                let name = if (track, kind) == ("audio", "diarize_cache.json") { kind.into() } else { format!("{track}.{kind}") };
                fs::write(own.join(name), "{}").unwrap();
            }
            fs::write(own.join(format!("{track}.wav")), "x").unwrap();
        }
        owner.save_to(&project).unwrap();
        for name in ["call.other-notes.json", "call.old-20261221-010203.other-notes.json", "mic.other-pitch.json", "call.verbatim.previous"] {
            fs::write(own.join(name), "{}").unwrap();
        }
        (own, project)
    }

    fn deleted(project: &Path, root: &Path) -> Vec<PathBuf> {
        owned_files(project, &deletion_target(project, root).unwrap())
    }

    fn left_after(own: &Path, going: &[PathBuf]) -> Vec<String> {
        let mut left: Vec<_> = fs::read_dir(own).unwrap().flatten().filter(|e| !going.contains(&e.path()))
            .map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        left
    }

    #[test]
    fn files_of_every_app_go_and_the_users_own_stay() {
        let dir = tempfile::tempdir().unwrap();
        let (own, project) = job(dir.path(), "20261221-010203_call_Abc12345");
        assert_eq!(deletion_target(&project, dir.path()).unwrap(), own, "no app has to be asked about its files");
        let users = ["Call.My-Notes.json", "call.notes.json", "call.srt", "photo-1.json"];
        for name in users {
            fs::write(own.join(name), "mine").unwrap();
        }
        let going = deleted(&project, dir.path());
        assert_eq!(left_after(&own, &going), users);
        assert_eq!(staying_files(&project, &going), Staying { files: users.map(String::from).to_vec(), other_project: None });
    }

    #[test]
    fn audio_that_another_project_may_need_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (own, project) = job(dir.path(), "20261221-010203_call_Abc12345");
        let other = own.join("call.version-2.verbatim.json");
        fs::copy(&project, &other).unwrap();
        let going = deleted(&project, dir.path());
        let left = left_after(&own, &going);
        assert!(left.contains(&"mic.wav".to_string()) && left.contains(&"mic.words.json".to_string()), "{left:?}");
        assert!(!left.iter().any(|name| name.starts_with("call.") && name != "call.version-2.verbatim.json"), "{left:?}");
        assert_eq!(staying_files(&project, &going).other_project.as_deref(), Some("call.version-2.verbatim.json"));
    }

    /// Each of these can hold the whole transcript.
    #[test]
    fn what_a_cut_off_save_left_goes_in_any_folder_but_no_save_under_way() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["20261221-010203_call_Abc12345", "My calls"] {
            let (own, project) = job(dir.path(), folder);
            let left = [format!("save-{}.tmp", uuid::Uuid::new_v4().simple()), ".tmpAb12Cd".into()].map(|name| own.join(name));
            left.iter().for_each(|f| fs::write(f, "{}").unwrap());
            let under_way = safe_file::NewFile::beside(&project).unwrap();
            // In a folder with something of the user's each file goes by itself.
            fs::write(own.join("photo.jpg"), "x").unwrap();
            let going = deleted(&project, dir.path());
            assert!(left.iter().all(|f| going.contains(f)), "{going:?}");
            let stays = left_after(&own, &going);
            assert_eq!(stays.iter().filter(|n| n.starts_with("save-")).count(), 1, "{stays:?}");
            assert!(!staying_files(&project, &going).files.iter().any(|n| n.starts_with("save-")));
            drop(under_way);
        }
    }

    #[test]
    fn a_project_is_deleted_while_nobody_can_save_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        for (folder, whole) in [("20261221-010203_call_Abc12345", true), ("My calls", false)] {
            let (own, project) = job(dir.path(), folder);
            let list = || Ok(owned_files(&project, &deletion_target(&project, dir.path())?));
            delete_with(&project, list, |going| {
                assert_eq!(going == [own.clone()], whole, "{going:?}");
                assert!(!going.iter().any(|f| f.to_string_lossy().contains("save-")), "not the lock itself: {going:?}");
                going.iter().rev().try_for_each(|f| if f.is_dir() { fs::remove_dir_all(f) } else { fs::remove_file(f) })?;
                Ok(())
            }).unwrap();
            assert!(!project.exists());
            assert!(delete_with(&project, || Ok(vec![]), |_| Ok(())).is_err(), "and the folder isn't made anew");
            assert_eq!(own.exists(), !whole);
        }
    }

    /// Someone copied the project somewhere, and its audio may be the only one.
    #[test]
    fn in_any_other_folder_the_audio_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (own, project) = job(dir.path(), "My calls");
        fs::write(own.join("holiday.jpg"), "x").unwrap();
        let going = deleted(&project, dir.path());
        assert_eq!(left_after(&own, &going), ["audio.wav", "holiday.jpg", "mic.wav"]);
        assert_eq!(staying_files(&project, &going).files, ["audio.wav", "mic.wav"], "the picture has nothing to do with it");
    }

    #[test]
    fn only_names_that_follow_the_rule_are_an_apps() {
        for name in [".notes-summary.json", ".a1-b-c.json", ".old-20261221-010203.notes-summary.json"] {
            assert!(is_sidecar_ending(name), "{name}");
        }
        for name in ["", ".json", ".notes.json", ".Notes-Summary.json", ".notes-.json", ".notes-summary.txt", ".version-2.json",
            ".version-2.verbatim.json", ".old-notes.notes-summary.json", " copy-2.json", ".my notes-1.json"] {
            assert!(!is_sidecar_ending(name), "{name}");
        }
    }

    #[test]
    fn what_is_beside_a_project_goes_on_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let text = |name: &str| fs::read_to_string(at(name)).ok();
        for (name, content) in [("call.other-notes.json", "a"), ("call.verbatim.json.other-tags.json", "b"), ("call.old-20261221-010203.other-notes.json", "c"), ("call.srt", "users"), ("callback.other-notes.json", "another")] {
            fs::write(at(name), content).unwrap();
        }
        let (from, to) = (at("call.verbatim.json"), at("call.version-2.verbatim.json"));
        bring_along(&from, &to, false).unwrap();
        assert_eq!(text("call.version-2.other-notes.json").as_deref(), Some("a"));
        assert_eq!(text("call.version-2.verbatim.json.other-tags.json").as_deref(), Some("b"));
        assert_eq!(text("call.version-2.old-20261221-010203.other-notes.json").as_deref(), Some("c"));
        assert_eq!((text("call.version-2.srt"), text("call.other-notes.json").as_deref()), (None, Some("a")));

        // Into the place of another project, whose own files stay under another name.
        for (name, content) in [("else.other-notes.json", "x"), ("else.other-more.json", "y")] {
            fs::write(at(name), content).unwrap();
        }
        bring_along(&from, &at("else.verbatim.json"), true).unwrap();
        assert_eq!((text("else.other-notes.json").as_deref(), text("else.other-more.json")), (Some("a"), None));
        let mut kept: Vec<String> = fs::read_dir(dir.path()).unwrap().flatten().filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with("else.old-") && !name.contains("010203")
        }).map(|e| fs::read_to_string(e.path()).unwrap()).collect();
        kept.sort();
        assert_eq!(kept, ["x", "y"]);
    }
}
