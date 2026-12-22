pub mod export;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub use speech_core::types::{TranscriptRow, WordTiming};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub title: String,
    pub expected_speakers: usize,
    pub names: Vec<String>,
    pub rows: Vec<TranscriptRow>,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub duration_secs: Option<f64>,
    #[serde(default)]
    pub audio_sources: HashMap<String, PathBuf>,
    #[serde(skip)]
    pub path: Option<PathBuf>,
    #[serde(skip)]
    pub is_vdesk_format: bool,
}

#[derive(Debug, Clone)]
pub enum EditAction {
    UpdateRows(Vec<(usize, TranscriptRow)>),
    ReplaceAllRows(Vec<TranscriptRow>),
    ReplaceProject {
        rows: Vec<TranscriptRow>,
        names: Vec<String>,
        active: usize,
        assign: usize,
        filter: Option<usize>,
    },
}

pub(crate) fn valid_source_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\', ':', '\0'])
        && !name.ends_with(['.', ' '])
}

impl Project {
    pub fn numbered_tracks(&self) -> Vec<usize> {
        let mut tracks: Vec<_> = self.audio_sources.keys()
            .filter_map(|s| s.strip_prefix("track_")?.parse::<usize>().ok())
            .collect();
        tracks.sort_unstable();
        tracks
    }

    pub fn new_empty(title: String) -> Self {
        Self {
            title,
            expected_speakers: 1,
            names: vec![String::new()],
            rows: Vec::new(),
            model_name: None,
            language: None,
            duration_secs: None,
            audio_sources: HashMap::new(),
            path: None,
            is_vdesk_format: false,
        }
    }

    pub fn speaker_label(&self, idx: usize) -> String {
        self.names
            .get(idx)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("Voice {:02}", idx + 1))
    }

    pub fn named_speaker_count(&self) -> usize {
        self.names.iter().filter(|n| !n.trim().is_empty()).count()
    }

    pub fn review_count(&self) -> usize {
        self.rows.iter().filter(|r| r.needs_review).count()
    }

    // Project metadata must not trigger reads from arbitrary paths or network shares.
    pub fn resolve_audio_path(&self, source: &str) -> Option<PathBuf> {
        // A bare file name has an empty parent, which canonicalize rejects.
        let dir = std::path::absolute(self.path.as_ref()?).ok()?.parent()?.canonicalize().ok()?;
        let sibling = |name: &str| {
            if !valid_source_name(name) {
                return None;
            }
            let candidate = dir.join(name);
            let meta = candidate.symlink_metadata().ok()?;
            (meta.is_file() && candidate.canonicalize().ok()?.parent()? == dir)
                .then_some(candidate)
        };
        if !valid_source_name(source) {
            return None;
        }
        self.audio_sources.get(source)
            .and_then(|p| p.file_name()?.to_str())
            .and_then(sibling)
            .or_else(|| sibling(&format!("{source}.wav")))
            .or_else(|| sibling(source))
    }

    /// Import transcript arrays into a separate project for safe autosaving.
    pub fn open_or_import(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)?;
        // Notepad and Excel may save UTF-8 with a byte order mark, which JSON parsers reject.
        let content = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
        if !content.trim_start().starts_with('[') {
            return Self::parse_project(path, content);
        }
        #[derive(Deserialize)]
        struct ExportRow {
            start: f64,
            end: f64,
            speaker: String,
            text: String,
            check: bool,
            source: String,
        }
        let rows: Vec<ExportRow> = serde_json::from_str(content)
            .context("Expected a Verbatim transcript export")?;
        anyhow::ensure!(!rows.is_empty(), "This transcript is empty");
        let title = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let mut project = Self::new_empty(title);
        project.names.clear();
        let mut ids = HashMap::new();
        for row in rows {
            anyhow::ensure!(row.start >= 0.0 && row.end >= row.start, "Invalid transcript timing");
            let speaker = *ids.entry(row.speaker.clone()).or_insert_with(|| {
                project.names.push(row.speaker);
                project.names.len() - 1
            });
            // Same limit as opening a project, so an import always reopens.
            anyhow::ensure!(speaker < 1000, "This transcript has more than 1000 voices");
            project.rows.push(TranscriptRow {
                start: row.start, end: row.end, speaker, text: row.text,
                source: row.source, needs_review: row.check, words: Vec::new(),
            });
        }
        project.expected_speakers = project.names.len();
        project.duration_secs = Some(project.rows.iter().map(|r| r.end).fold(0.0, f64::max));
        // Autosave must never replace the export or an existing edited project.
        let dest = path.with_extension(format!("import-{}.verbatim.json", uuid::Uuid::new_v4().simple()));
        project.save_to(&dest)?;
        project.path = Some(dest);
        Ok(project)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let content =
            fs::read_to_string(path).with_context(|| format!("Failed to read {}", path.display()))?;
        Self::parse_project(path, content.strip_prefix('\u{FEFF}').unwrap_or(&content))
    }

    fn parse_project(path: &Path, content: &str) -> Result<Self> {
        let mut project = Self::parse_project_raw(path, content)?;
        // Every voice a line uses gets a speakers-list entry, so it can be renamed and filtered.
        let used = project.rows.iter().map(|r| r.speaker.saturating_add(1)).max().unwrap_or(1);
        // A damaged number must not grow the list to millions of voices.
        anyhow::ensure!(used <= 1000, "Invalid speaker number in {}", path.display());
        if project.names.len() < used {
            project.names.resize(used, String::new());
        }
        project.expected_speakers = project.expected_speakers.max(project.names.len());
        Ok(project)
    }

    fn parse_project_raw(path: &Path, content: &str) -> Result<Self> {
        let val: Value = serde_json::from_str(content)
            .with_context(|| format!("Invalid project JSON in {}", path.display()))?;

        // Check if VoiceDesk compact format: rows are arrays [start, end, text, speaker, source, check]
        let is_vdesk = val
            .get("rows")
            .and_then(|r| r.as_array())
            .and_then(|arr| arr.first())
            .map(|first| first.is_array())
            .unwrap_or(false)
            || path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("vdesk"))
                .unwrap_or(false);

        if is_vdesk {
            let title = val
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("Untitled")
                .to_string();
            let expected = val
                .get("expected")
                .or_else(|| val.get("expected_speakers"))
                .and_then(|v| v.as_u64())
                .unwrap_or(1) as usize;
            let names: Vec<String> = val
                .get("names")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .map(|x| x.as_str().unwrap_or("").to_string())
                        .collect()
                })
                .unwrap_or_else(|| vec![String::new()]);
            let items = val.get("rows").and_then(Value::as_array)
                .context("VoiceDesk project is missing its transcript rows")?;
            let mut rows = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let context = || format!("Invalid VoiceDesk transcript row {}", index + 1);
                let row = if item.is_array() {
                    let (start, end, text, speaker, source, needs_review):
                        (f64, f64, String, usize, String, bool) =
                        serde_json::from_value(item.clone()).with_context(context)?;
                    TranscriptRow {
                        start, end, text, speaker, source, needs_review, words: Vec::new(),
                    }
                } else {
                    serde_json::from_value(item.clone()).with_context(context)?
                };
                rows.push(row);
            }
            let duration = rows.iter().map(|r| r.end).fold(0.0_f64, f64::max);
            let mut audio_sources = HashMap::new();
            if let Some(dir) = path.parent() {
                for src in ["discord", "audio", "mix", "mic"] {
                    let candidate = dir.join(format!("{src}.wav"));
                    if candidate.exists() {
                        audio_sources.insert(src.to_string(), candidate);
                    }
                }
            }
            Ok(Self {
                title,
                expected_speakers: expected.max(names.len()),
                names,
                rows,
                model_name: val
                    .get("model_name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                language: val
                    .get("language")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                duration_secs: if duration > 0.0 { Some(duration) } else { None },
                audio_sources,
                path: Some(path.to_path_buf()),
                is_vdesk_format: true,
            })
        } else {
            let mut project: Project = serde_json::from_value(val)?;
            project.path = Some(path.to_path_buf());
            project.is_vdesk_format = false;
            if project.names.is_empty() {
                project.names.push(String::new());
            }
            Ok(project)
        }
    }

    // The background worker must never replace a different project or edits
    // made since the user requested a new speaker count.
    pub fn revision(&self) -> Result<(PathBuf, Vec<u8>)> {
        Ok((self.path.clone().context("Project has no file path")?, serde_json::to_vec(self)?))
    }

    /// Atomic save (writes to `.tmp`, backs up `.previous`, then renames).
    pub fn save(&self) -> Result<()> {
        let path = self
            .path
            .as_ref()
            .context("Project has no file path assigned")?;
        self.save_to(path)
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        let json = if self.is_vdesk_format {
            let compact_rows: Vec<Value> = self
                .rows
                .iter()
                .map(|r| {
                    serde_json::json!([
                        (r.start * 1000.0).round() / 1000.0,
                        (r.end * 1000.0).round() / 1000.0,
                        r.text,
                        r.speaker,
                        r.source,
                        r.needs_review
                    ])
                })
                .collect();
            let mut obj = serde_json::json!({
                "title": self.title,
                "expected": self.expected_speakers,
                "names": self.names,
                "rows": compact_rows,
            });
            for (key, value) in [("model_name", &self.model_name), ("language", &self.language)] {
                if let Some(value) = value {
                    obj[key] = value.as_str().into();
                }
            }
            serde_json::to_string(&obj)?
        } else {
            serde_json::to_string_pretty(self)?
        };

        if path.exists() {
            let old = fs::read(path)?;
            // Map ordering and pretty printing can differ across launches.
            if old == json.as_bytes() || serde_json::from_slice::<Value>(&old).ok()
                == Some(serde_json::from_str::<Value>(&json)?) {
                return Ok(());
            }
        }
        // Never overwrite another project's temporary file or rotate the backup
        // before the new contents have been written successfully.
        let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let mut file = fs::File::create_new(&tmp)?;
        let result = (|| -> Result<()> {
            use std::io::Write;
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
            drop(file);
            if path.exists() {
                fs::copy(path, path.with_extension("previous"))?;
            }
            fs::rename(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result?;
        Ok(())
    }

    /// VoiceDesk's smart sample selection: spreads previews across the recording,
    /// preferring clean ~6-second isolated phrases that are not flagged for review.
    pub fn suggest_samples(&self, speaker_idx: usize) -> Vec<usize> {
        let mut indices: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.speaker == speaker_idx)
            .map(|(k, _)| k)
            .collect();

        indices.sort_by(|&a, &b| {
            let score = |k: usize| -> f64 {
                let r = &self.rows[k];
                let dur = (r.end - r.start).max(0.0);
                let review_penalty = if r.needs_review { 3.0 } else { 0.0 };
                review_penalty + (dur.min(8.0) - 6.0).abs() + 0.25 * (dur - 8.0).max(0.0)
            };
            score(a)
                .partial_cmp(&score(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let mut picks = Vec::new();
        for &k in &indices {
            if picks
                .iter()
                .all(|&l: &usize| (self.rows[k].start - self.rows[l].start).abs() > 35.0)
            {
                picks.push(k);
                if picks.len() == 8 {
                    break;
                }
            }
        }
        for k in indices {
            if !picks.contains(&k) {
                picks.push(k);
            }
        }
        picks
    }

    pub fn add_speaker(&mut self, name: String) -> usize {
        self.names.push(name);
        self.expected_speakers = self.expected_speakers.max(self.names.len());
        self.names.len() - 1
    }
}

pub fn format_timestamp(secs: f64) -> String {
    let total = secs.max(0.0) as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

pub fn format_srt_timestamp(secs: f64) -> String {
    let ms_total = (secs.max(0.0) * 1000.0).round() as u64;
    let h = ms_total / 3_600_000;
    let m = (ms_total % 3_600_000) / 60_000;
    let s = (ms_total % 60_000) / 1000;
    let ms = ms_total % 1000;
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

pub fn format_vtt_timestamp(secs: f64) -> String {
    let ms_total = (secs.max(0.0) * 1000.0).round() as u64;
    let h = ms_total / 3_600_000;
    let m = (ms_total % 3_600_000) / 60_000;
    let s = (ms_total % 60_000) / 1000;
    let ms = ms_total % 1000;
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

#[test]
fn source_names_are_plain_filenames() {
    assert!(valid_source_name("track 1.wav"));
    for name in ["..", "../track", r"..\track", r"\\host\share", "C:track", "track:stream"] {
        assert!(!valid_source_name(name));
    }
}

/// Only recycle a whole folder when its name and contents match a worker job.
/// For imported projects, shared folders and unexpected files, keep siblings.
pub fn deletion_target(project_file: &Path, projects_root: &Path) -> Result<PathBuf> {
    let file = std::path::absolute(project_file)?;
    anyhow::ensure!(file.symlink_metadata()?.is_file(), "Expected a project file");
    let folder = file.parent().context("The project file has no folder")?;
    let Some(stem) = file.file_name().and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".verbatim.json")) else { return Ok(file) };
    let Some((timestamp, rest)) = folder.file_name().and_then(|n| n.to_str())
        .and_then(|n| n.split_once('_')) else { return Ok(file) };
    let Some((title, id)) = rest.rsplit_once('_') else { return Ok(file) };
    if title != stem || id.len() != 8 || !id.bytes().all(|b| b.is_ascii_alphanumeric())
        || chrono::NaiveDateTime::parse_from_str(timestamp, "%Y%m%d-%H%M%S").is_err()
        || !folder.symlink_metadata()?.is_dir()
        || folder.canonicalize()?.parent() != Some(projects_root.canonicalize()?.as_path())
    {
        return Ok(file);
    }

    let Ok(owner) = Project::load(&file) else { return Ok(file) };
    if owner.audio_sources.is_empty() {
        return Ok(file);
    }
    let backup = file.with_extension("previous");
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Ok(file);
        }
        let path = entry.path();
        if path == file || path == backup {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return Ok(file) };
        if name == "diarize_cache.json" && owner.audio_sources.contains_key("audio") {
            continue;
        }
        let Some((source, kind)) = name.split_once('.') else { return Ok(file) };
        let known_track = matches!(source, "audio" | "mic")
            || source.strip_prefix("track_").is_some_and(|n| n.parse::<usize>().is_ok());
        let declared = owner.audio_sources.get(source).and_then(|p| p.file_name())
            .is_some_and(|n| n == std::ffi::OsStr::new(&format!("{source}.wav")));
        if !known_track || !declared || !matches!(kind, "wav" | "words.json" | "overlap.json" | "diarize_cache.json") {
            return Ok(file);
        }
    }
    Ok(folder.to_path_buf())
}

/// Moves a file or folder to the Recycle Bin so a mistaken delete can be undone.
#[cfg(windows)]
pub fn move_to_recycle_bin(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE,
        SHFILEOPSTRUCTW,
    };
    anyhow::ensure!(path.exists(), "{} no longer exists", path.display());
    // The shell API needs a plain absolute path ending in two NULs.
    let mut from: Vec<u16> = std::path::absolute(path)?.as_os_str().encode_wide().collect();
    from.extend([0, 0]);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    anyhow::ensure!(
        rc == 0 && op.fAnyOperationsAborted == 0 && !path.exists(),
        "Windows couldn't move {} to the Recycle Bin (error {rc})",
        path.display()
    );
    Ok(())
}

#[test]
fn deletion_removes_only_verbatim_project_folders() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("projects");
    let own = root.join("20261221-010203_team_call_Abc12345");
    fs::create_dir_all(&own)?;
    let project = own.join("team_call.verbatim.json");
    let other = own.join("export.import-123.verbatim.json");
    let mut owner = Project::new_empty("team call".into());
    for source in ["mic", "track_1"] {
        owner.audio_sources.insert(source.into(), own.join(format!("{source}.wav")));
    }
    owner.save_to(&project)?;
    fs::write(project.with_extension("previous"), "{}")?;
    for name in ["track_1.wav", "track_1.overlap.json", "track_1.words.json",
                 "track_1.diarize_cache.json", "mic.wav", "mic.words.json"] {
        fs::write(own.join(name), [])?;
    }
    assert_eq!(deletion_target(&project, &root)?, own);
    fs::write(&other, "{}")?;
    assert_eq!(deletion_target(&other, &root)?, other);
    assert_eq!(deletion_target(&project, &root)?, project);
    fs::remove_file(other)?;
    for item in ["personal.wav", "track_2.wav", "notes.txt", "draft.vdesk", "export.json"] {
        fs::write(own.join(item), [])?;
        assert_eq!(deletion_target(&project, &root)?, project);
        fs::remove_file(own.join(item))?;
    }
    fs::create_dir(own.join("nested"))?;
    assert_eq!(deletion_target(&project, &root)?, project);
    assert!(deletion_target(&own, &root).is_err());
    assert!(deletion_target(&own.join("missing.json"), &root).is_err());
    for parent in [root.clone(), root.join("manual"), dir.path().join("20261221-010203_team_call_Abc12345")] {
        fs::create_dir_all(&parent)?;
        let file = parent.join("team_call.verbatim.json");
        fs::write(&file, "{}")?;
        assert_eq!(deletion_target(&file, &root)?, file);
    }
    Ok(())
}

#[test]
fn unchanged_save_preserves_previous_revision() -> Result<()> {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let path = dir.join("test.json");
    let mut project = Project::new_empty("before".into());
    project.save_to(&path)?;
    project.title = "after".into();
    project.save_to(&path)?;
    let compact = serde_json::to_string(&project)?;
    fs::write(&path, &compact)?;
    Project::load(&path)?.save()?;
    assert_eq!(fs::read_to_string(&path)?, compact);
    assert_eq!(Project::load(&path.with_extension("previous"))?.title, "before");
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn import_keeps_export_and_edits_separate() -> Result<()> {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&dir)?;
    let path = dir.join("export.json");
    let data = r#"[{"start":0,"end":1,"speaker":"A","text":"hello","check":true,"source":"mic"}]"#;
    fs::write(&path, data)?;
    let mut project = Project::open_or_import(&path)?;
    assert!(project.rows[0].needs_review);
    assert_eq!(project.speaker_label(0), "A");
    project.rows[0].text = "edited".into();
    project.save()?;
    assert_eq!(Project::load(project.path.as_ref().unwrap())?.rows[0].text, "edited");
    assert_eq!(fs::read_to_string(&path)?, data);
    let output = dir.join("roundtrip.json");
    export::export_project(&project, &output, &export::ExportOptions {
        format: export::ExportFormat::Json,
        ..Default::default()
    })?;
    let reopened = Project::open_or_import(&output)?;
    assert_eq!(reopened.rows[0].text, "edited");
    assert_eq!(reopened.rows[0].source, "mic");
    assert!(reopened.rows[0].needs_review);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn damaged_voicedesk_rows_are_not_silently_discarded() {
    let path = Path::new("test.vdesk");
    for content in [r#"{}"#, r#"{"rows":[[0,1,"ok",0,"mic",false],[1,2]]}"#,
                    r#"{"rows":[{"text":"incomplete"}]}"#] {
        assert!(Project::parse_project(path, content).is_err());
    }
    let valid = r#"{"rows":[[0,1,"ok",0,"mic",false]]}"#;
    assert_eq!(Project::parse_project(path, valid).unwrap().rows.len(), 1);
}

#[test]
fn project_revision_detects_edits_and_switches() -> Result<()> {
    let mut project = Project::new_empty("example".into());
    project.path = Some("a.json".into());
    let original = project.revision()?;
    assert_eq!(original, project.clone().revision()?);
    project.names[0] = "Edited".into();
    assert_ne!(original, project.revision()?);
    project.names[0].clear();
    project.path = Some("b.json".into());
    assert_ne!(original, project.revision()?);
    Ok(())
}

#[test]
fn failed_backup_keeps_project_and_unrelated_temp_file() -> Result<()> {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let path = dir.join("test.json");
    let mut project = Project::new_empty("before".into());
    project.save_to(&path)?;
    fs::write(path.with_extension("tmp"), "unrelated")?;
    fs::create_dir(path.with_extension("previous"))?;
    project.title = "after".into();
    assert!(project.save_to(&path).is_err());
    assert_eq!(Project::load(&path)?.title, "before");
    assert_eq!(fs::read_dir(&dir)?.count(), 3);
    fs::remove_dir(path.with_extension("previous"))?;
    project.save_to(&path)?;
    assert_eq!(fs::read_to_string(path.with_extension("tmp"))?, "unrelated");
    assert_eq!(Project::load(&path)?.title, "after");
    fs::remove_dir_all(dir)?;
    Ok(())
}

/// Seeded property test: damaged project files must open with an error or open
/// and export without panicking. Never a crash.
#[test]
fn damaged_project_files_never_crash_open_or_export() {
    use crate::project::export::{export_project, ExportFormat, ExportOptions};
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("good.verbatim.json");
    let mut project = Project::new_empty("Café call".into());
    project.names = vec!["Ana".into(), "".into()];
    for i in 0..6 {
        project.rows.push(TranscriptRow {
            start: i as f64,
            end: i as f64 + 0.8,
            text: format!("line {i} --> é 👍"),
            speaker: i % 3,
            source: "audio".into(),
            needs_review: i % 2 == 0,
            words: vec![WordTiming { start: i as f64, end: i as f64 + 0.3, text: "line".into(), probability: Some(0.5) }],
        });
    }
    project.save_to(&good).unwrap();
    let original = fs::read(&good).unwrap();
    let swaps: [&[u8]; 9] = [b"-1", b"1e308", b"-1e308", b"18446744073709551615", b"null", b"\"\"", b"[]", b"{}", b"0.0"];
    let mut seed: u64 = 0xA076_1D64_78BD_642F;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for case in 0..300 {
        let mut bytes = original.clone();
        match next() % 4 {
            0 => bytes.truncate((next() as usize) % bytes.len()),
            1 => {
                let i = (next() as usize) % bytes.len();
                bytes[i] = (next() % 256) as u8;
            }
            _ => {
                // Replace one number with an odd value, keeping the JSON valid more often.
                let digits: Vec<usize> = (0..bytes.len()).filter(|&i| bytes[i].is_ascii_digit()).collect();
                let i = digits[(next() as usize) % digits.len()];
                let mut end = i;
                while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
                    end += 1;
                }
                let swap = swaps[(next() as usize) % swaps.len()];
                bytes.splice(i..end, swap.iter().copied());
            }
        }
        let path = dir.path().join("case.verbatim.json");
        fs::write(&path, &bytes).unwrap();
        let result = std::panic::catch_unwind(|| {
            if let Ok(p) = Project::open_or_import(&path) {
                for r in &p.rows {
                    let _ = p.speaker_label(r.speaker);
                }
                let _ = p.review_count();
                for format in [ExportFormat::Srt, ExportFormat::Vtt, ExportFormat::Txt, ExportFormat::Csv, ExportFormat::Docx] {
                    for resize in [false, true] {
                        let opts = ExportOptions { format, resize_subtitles: resize, ..ExportOptions::default() };
                        let out = dir.path().join(format!("out.{}", format.extension()));
                        let _ = export_project(&p, &out, &opts);
                    }
                }
            }
        });
        assert!(result.is_ok(), "case {case} crashed on:\n{}", String::from_utf8_lossy(&bytes));
    }
}

/// Lines can name a voice the file never listed (VoiceDesk files, hand edits).
/// Every voice in use must appear in the speakers list so it can be renamed.
#[test]
fn every_voice_used_by_a_line_is_listed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vdesk = dir.path().join("call.vdesk");
    fs::write(&vdesk, r#"{"title":"Call","names":["Ann"],"rows":[[0.0,1.0,"hi",0,"audio",false],[1.0,2.0,"yo",3,"audio",false]]}"#)?;
    let json = dir.path().join("call.verbatim.json");
    let mut p = Project::new_empty("Call".into());
    p.names = vec!["Ann".into()];
    p.rows.push(TranscriptRow { start: 0.0, end: 1.0, text: "hi".into(), speaker: 2, source: "audio".into(), needs_review: false, words: Vec::new() });
    p.save_to(&json)?;
    for (path, used) in [(&vdesk, 3usize), (&json, 2)] {
        let loaded = Project::load(path)?;
        assert!(loaded.names.len() > used, "{}: names {:?}", path.display(), loaded.names);
        assert_eq!(loaded.names[0], "Ann");
        assert!(loaded.expected_speakers >= loaded.names.len());
    }
    fs::write(&vdesk, r#"{"names":["Ann"],"rows":[[0.0,1.0,"hi",4000000000,"audio",false]]}"#)?;
    assert!(Project::load(&vdesk).is_err());
    // An import with too many voices is refused instead of saving a project that won't reopen.
    let rows: Vec<String> = (0..1001)
        .map(|i| format!(r#"{{"start":{i}.0,"end":{i}.5,"speaker":"S{i}","text":"x","check":false,"source":"audio"}}"#))
        .collect();
    let export = dir.path().join("many.json");
    fs::write(&export, format!("[{}]", rows.join(",")))?;
    assert!(Project::open_or_import(&export).is_err());
    Ok(())
}

#[test]
fn editing_a_voicedesk_project_keeps_its_model_and_language() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("call.vdesk");
    fs::write(&path, r#"{"title":"t","expected":1,"names":["A"],"model_name":"M","language":"de","rows":[[0,1,"hi",0,"audio",false]]}"#)?;
    let mut project = Project::load(&path)?;
    project.rows[0].text = "edited".into();
    project.save()?;
    let saved = Project::load(&path)?;
    assert_eq!((saved.model_name.as_deref(), saved.language.as_deref()), (Some("M"), Some("de")));
    assert_eq!(saved.rows[0].text, "edited");
    Ok(())
}
