//! What a crash, a kill or a power cut leaves behind: the folder a transcription was filling,
//! with a copy of the audio, and half-written saves. Removed at the next start, and only
//! what is surely the app's own, not in use, and there a second time.
use super::recording::Recording;
use crate::safe_file;
use crate::storage::{JobStatus, TranscriptionJobRecord};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// In the folder of a transcription while it runs. Locked as long, and the system lets go of
/// it however the app ends.
const MARK: &str = "transcribing.lock";
/// Folders of versions without the mark can't tell whether they are in use.
const UNMARKED_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// The file the audio is a copy of.
#[derive(Serialize, Deserialize)]
struct Copied {
    source: PathBuf,
    recording: Recording,
}

impl Copied {
    fn still_there(&self) -> bool {
        self.source.is_absolute() && self.recording.is_at(&self.source)
    }
}

/// Marks a folder as being filled, until this is dropped.
pub(super) struct Mark {
    path: PathBuf,
    file: Option<File>,
}

impl Mark {
    pub fn new(folder: &Path, source: &Path) -> io::Result<Self> {
        let path = folder.join(MARK);
        let mut file = OpenOptions::new().create_new(true).read(true).write(true).open(&path)?;
        // Another copy of the app that starts right now may be looking at it.
        let started = Instant::now();
        while let Err(e) = file.try_lock() {
            match e {
                TryLockError::WouldBlock if started.elapsed() < Duration::from_secs(3) => std::thread::sleep(Duration::from_millis(5)),
                e => return Err(e.into()),
            }
        }
        let copied = Copied { source: std::path::absolute(source)?, recording: Recording::of(source)? };
        file.write_all(&serde_json::to_vec(&copied)?)?;
        file.sync_all()?;
        Ok(Self { path, file: Some(file) })
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        self.file = None;
        let _ = fs::remove_file(&self.path);
    }
}

/// Runs at every start. `jobs` are the ones in Projects.
pub(crate) fn clean_up(projects: &Path, jobs: &[TranscriptionJobRecord], now: DateTime<Utc>) {
    let mut folders: BTreeSet<PathBuf> = jobs.iter()
        .filter_map(|j| Path::new(j.project_path.as_ref()?).parent().map(Path::to_path_buf))
        .collect();
    for entry in fs::read_dir(projects).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            let folder = entry.path();
            match remove_unfinished(&folder, jobs, now) {
                Ok(true) => tracing::info!("Removed what an interrupted transcription left"),
                Ok(false) => { folders.insert(folder); }
                Err(e) => tracing::warn!("Kept what an interrupted transcription left: {e}"),
            }
        }
    }
    for folder in folders {
        safe_file::clean(&folder, safe_file::ABANDONED, safe_file::is_name_beside_ours);
    }
}

/// `<date>_<title>_<id>`, as a transcription names its folder.
fn name_of_job(folder: &Path) -> Option<(DateTime<Utc>, String)> {
    let (date, rest) = folder.file_name()?.to_str()?.split_once('_')?;
    let (title, id) = rest.rsplit_once('_')?;
    let ours = id.len() == 8 && id.bytes().all(|b| b.is_ascii_alphanumeric());
    let date = NaiveDateTime::parse_from_str(date, "%Y%m%d-%H%M%S").ok()?;
    ours.then(|| (date.and_utc(), title.to_string()))
}

/// Audio and the notes about it, as a transcription makes them before there is a project.
fn is_made_from_audio(name: &str) -> bool {
    let Some((track, kind)) = name.split_once('.') else { return false };
    let number = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    name == "diarize_cache.json"
        || (matches!(track, "audio" | "mic") || track.strip_prefix("track_").is_some_and(number))
            && matches!(kind, "wav" | "part.wav" | "words.json" | "corrections.json" | "overlap.json" | "spans.json" | "diarize_cache.json")
}

fn age(file: &fs::Metadata, now: DateTime<Utc>) -> Option<Duration> {
    (now - DateTime::<Utc>::from(file.modified().ok()?)).to_std().ok()
}

/// Whether the file is there and nothing was written to it since.
fn is_from_before(file: &Path, time: DateTime<Utc>) -> bool {
    fs::metadata(file).is_ok_and(|m| m.is_file() && m.modified().is_ok_and(|at| DateTime::<Utc>::from(at) <= time))
}

/// Whether the folder was one and is gone. Anything unusual in it keeps it.
fn remove_unfinished(folder: &Path, jobs: &[TranscriptionJobRecord], now: DateTime<Utc>) -> io::Result<bool> {
    let Some((started, title)) = name_of_job(folder) else { return Ok(false) };
    let (mut files, mut mark, mut youngest) = (Vec::new(), None, Duration::MAX);
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|_| entry.file_type().is_ok_and(|t| t.is_file())) else { return Ok(false) };
        if name == MARK {
            mark = Some(entry.path());
        } else if is_made_from_audio(name) || safe_file::is_name_beside_ours(name) {
            let Some(age) = age(&entry.metadata()?, now) else { return Ok(false) };
            youngest = youngest.min(age);
            files.push(entry.path());
        } else {
            // The project itself, or something the app didn't make.
            return Ok(false);
        }
    }
    if let Some(mark) = &mark {
        let mut file = OpenOptions::new().read(true).write(true).open(mark)?;
        if file.try_lock().is_err() {
            return Ok(false);
        }
        let mut text = Vec::new();
        file.read_to_end(&mut text)?;
        if !serde_json::from_slice::<Copied>(&text).is_ok_and(|copied| copied.still_there()) {
            return Ok(false);
        }
    } else {
        let mut from = jobs.iter().filter(|j| super::file_stem_for(&j.title) == title && j.created_at <= started + chrono::Duration::seconds(1)).peekable();
        let known = from.peek().is_some()
            && from.all(|j| j.status != JobStatus::Completed && is_from_before(Path::new(&j.source_path), started));
        if !known || files.is_empty() || youngest < UNMARKED_AGE {
            return Ok(false);
        }
    }
    // The mark last: if this is interrupted as well, the next start still knows the folder.
    for file in files.iter().chain(&mark) {
        fs::remove_file(file)?;
    }
    fs::remove_dir(folder)?;
    Ok(true)
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::AppSettings;
    use anyhow::Result;

    const FOLDER: &str = "20260101-120000_Call_0f4a1c52";

    fn wav(path: &Path) -> Result<()> {
        crate::audio::write_wav_16k(path, &[0.1; 16_000])
    }

    /// A folder with a copy of `source`, as a kill leaves it.
    fn killed(projects: &Path, source: &Path) -> Result<PathBuf> {
        let folder = projects.join(FOLDER);
        wav(&folder.join("audio.wav"))?;
        fs::write(folder.join("audio.words.json"), "[]")?;
        let mut mark = Mark::new(&folder, source)?;
        // The system closes the file, and nobody removes it.
        mark.file = None;
        std::mem::forget(mark);
        Ok(folder)
    }

    #[test]
    fn a_marked_folder_goes_only_while_its_source_is_there_and_nobody_uses_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (projects, source) = (dir.path().join("projects"), dir.path().join("call.wav"));
        let clean = || clean_up(&projects, &[], Utc::now());
        wav(&source)?;

        let folder = killed(&projects, &source)?;
        clean();
        assert!(!folder.exists() && source.exists());

        // The only audio left.
        let folder = killed(&projects, &source)?;
        fs::rename(&source, dir.path().join("moved.wav"))?;
        clean();
        assert!(folder.join("audio.wav").exists(), "the source is gone");
        // Another recording under the same name.
        crate::audio::write_wav_16k(&source, &[0.2; 16_000])?;
        clean();
        assert!(folder.join("audio.wav").exists(), "that is another file");
        fs::rename(dir.path().join("moved.wav"), &source)?;

        for other in ["Call.verbatim.json", "notes.txt", "talk.wav"] {
            fs::write(folder.join(other), "{}")?;
            clean();
            assert!(folder.join("audio.wav").exists() && folder.join(other).exists(), "{other}");
            fs::remove_file(folder.join(other))?;
        }
        let named = projects.join("My talks");
        fs::rename(&folder, &named)?;
        clean();
        assert!(named.join("audio.wav").exists(), "the user's own folder");
        fs::remove_dir_all(named)?;

        // Another copy of the app is at it.
        let folder = projects.join(FOLDER);
        wav(&folder.join("audio.wav"))?;
        let mark = Mark::new(&folder, &source)?;
        clean();
        assert!(folder.join("audio.wav").exists() && folder.join(MARK).exists(), "it is in use");
        drop(mark);
        assert!(!folder.join(MARK).exists());
        Ok(())
    }

    #[test]
    fn an_unmarked_folder_of_an_older_version_goes_when_it_is_old_and_its_job_is_known() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (projects, source) = (dir.path().join("projects"), dir.path().join("call.wav"));
        let audio = projects.join(FOLDER).join("audio.wav");
        wav(&source)?;
        wav(&audio)?;
        let mut job = TranscriptionJobRecord::new("Call".into(), source.to_string_lossy().into(), &AppSettings::default());
        job.status = JobStatus::Canceled;
        job.created_at = "2026-01-01T11:59:00Z".parse()?;
        let later = Utc::now() + chrono::Duration::days(8);
        let keeps = |why: &str, job: &TranscriptionJobRecord, now| {
            clean_up(&projects, std::slice::from_ref(job), now);
            assert!(audio.exists(), "{why}");
        };
        keeps("it may be running", &job, Utc::now());
        keeps("another job", &TranscriptionJobRecord { title: "Talk".into(), ..job.clone() }, later);
        keeps("a later job", &TranscriptionJobRecord { created_at: "2026-01-01T12:10:00Z".parse()?, ..job.clone() }, later);
        keeps("no source", &TranscriptionJobRecord { source_path: "gone.wav".into(), ..job.clone() }, later);
        keeps("the source was written since", &job, later);
        File::options().write(true).open(&source)?.set_modified("2026-01-01T11:58:00Z".parse::<DateTime<Utc>>()?.into())?;
        clean_up(&projects, &[], later);
        assert!(audio.exists(), "no job");
        clean_up(&projects, &[job], later);
        assert!(!projects.join(FOLDER).exists() && source.exists());
        Ok(())
    }

    #[test]
    fn half_written_saves_go_when_nobody_can_be_writing_them() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("My talks");
        fs::create_dir_all(&folder)?;
        let name = |id: uuid::Uuid| folder.join(format!("save-{}.tmp", id.simple()));
        let (half, lock, other) = (name(uuid::Uuid::new_v4()), name(uuid::Uuid::from_u128(7)), folder.join("save-game.tmp"));
        for file in [&half, &lock, &other] {
            fs::write(file, "{")?;
        }
        clean_up(dir.path(), &[], Utc::now());
        assert!(half.exists(), "a save may be under way");
        for file in [&half, &lock, &other] {
            File::options().write(true).open(file)?.set_modified(std::time::SystemTime::now() - 2 * safe_file::ABANDONED)?;
        }
        clean_up(dir.path(), &[], Utc::now());
        assert!(!half.exists() && lock.exists() && other.exists());
        Ok(())
    }
}
