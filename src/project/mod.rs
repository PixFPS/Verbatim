pub mod export;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WordTiming {
    pub start: f64,
    pub end: f64,
    pub text: String,
    #[serde(default)]
    pub probability: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptRow {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub speaker: usize,
    pub source: String,
    pub needs_review: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<WordTiming>,
}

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
        let dir = self.path.as_ref()?.parent()?.canonicalize().ok()?;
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

    /// Loads either a Verbatim project JSON or a VoiceDesk `.vdesk` file seamlessly.
    pub fn load(path: &Path) -> Result<Self> {
        let content =
            fs::read_to_string(path).with_context(|| format!("Failed to read {}", path.display()))?;
        let val: Value = serde_json::from_str(&content)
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
            let mut rows = Vec::new();
            if let Some(arr) = val.get("rows").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(tuple) = item.as_array() {
                        if tuple.len() >= 6 {
                            rows.push(TranscriptRow {
                                start: tuple[0].as_f64().unwrap_or(0.0),
                                end: tuple[1].as_f64().unwrap_or(0.0),
                                text: tuple[2].as_str().unwrap_or("").to_string(),
                                speaker: tuple[3].as_u64().unwrap_or(0) as usize,
                                source: tuple[4].as_str().unwrap_or("audio").to_string(),
                                needs_review: tuple[5].as_bool().unwrap_or(false),
                                words: Vec::new(),
                            });
                        }
                    } else if item.is_object() {
                        if let Ok(row) = serde_json::from_value::<TranscriptRow>(item.clone()) {
                            rows.push(row);
                        }
                    }
                }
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
        if path.exists() {
            let backup = path.with_extension("previous");
            let _ = fs::copy(path, backup);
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
            let obj = serde_json::json!({
                "title": self.title,
                "expected": self.expected_speakers,
                "names": self.names,
                "rows": compact_rows,
            });
            serde_json::to_string(&obj)?
        } else {
            serde_json::to_string_pretty(self)?
        };

        let tmp = path.with_extension("tmp");
        fs::write(&tmp, json)?;
        fs::rename(&tmp, path)?;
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

/// What deleting a project removes: the project's own folder when Verbatim created it
/// inside `projects_root`, otherwise only the project file, so audio a user keeps next
/// to their own project files is never touched.
pub fn deletion_target(project_file: &Path, projects_root: &Path) -> Result<PathBuf> {
    let file = std::path::absolute(project_file)?;
    let folder = file.parent().context("The project file has no folder")?;
    let root = projects_root.canonicalize()?;
    let made_by_verbatim = folder
        .canonicalize()
        .ok()
        .is_some_and(|f| f != root && f.parent() == Some(root.as_path()));
    Ok(if made_by_verbatim { folder.to_path_buf() } else { file })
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
fn deletion_removes_only_verbatim_project_folders() {
    let base = std::env::temp_dir().join(format!("verbatim-del-{}", std::process::id()));
    let root = base.join("projects");
    let own = root.join("talk");
    let outside = base.join("elsewhere");
    fs::create_dir_all(&own).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let own_file = own.join("talk.verbatim.json");
    let outside_file = outside.join("mine.verbatim.json");
    let loose_file = root.join("loose.verbatim.json");
    for f in [&own_file, &outside_file, &loose_file] {
        fs::write(f, "{}").unwrap();
    }
    assert_eq!(deletion_target(&own_file, &root).unwrap(), own);
    assert_eq!(deletion_target(&outside_file, &root).unwrap(), outside_file);
    assert_eq!(deletion_target(&loose_file, &root).unwrap(), loose_file);
    let _ = fs::remove_dir_all(&base);
}
