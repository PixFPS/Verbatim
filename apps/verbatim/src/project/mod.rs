mod belongings;
mod disk;
pub mod export;
mod merge;
mod names;
mod speech;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

pub use belongings::{bring_along, delete_with, deletion_target, owned_files, staying_files, Staying};
pub use disk::{insist, Known, Lock, Saved};
pub(crate) use merge::{followed, lines_now};
pub use names::{Names, Voice};
pub use speech::Speech;
pub use speech_core::types::{TranscriptRow, WordTiming};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub title: String,
    pub expected_speakers: usize,
    pub names: Names,
    pub rows: Vec<TranscriptRow>,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub duration_secs: Option<f64>,
    /// Beside the project file. Only the names are saved: people send projects to others, and a full
    /// path holds the Windows user name.
    #[serde(default, serialize_with = "file_names")]
    pub audio_sources: HashMap<String, PathBuf>,
    /// When the recording was made, noted while transcribing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded: Option<crate::recorded::Recorded>,
    /// Whom the app recognized while transcribing, by the [id](Names::id) of the voice.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub recognized: BTreeMap<String, Recognized>,
    /// The app compared the voices with those it knows, also if it recognized nobody.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compared: bool,
    #[serde(skip)]
    pub path: Option<PathBuf>,
    #[serde(skip)]
    pub is_vdesk_format: bool,
    /// What this copy last read or wrote, to notice someone else's changes.
    #[serde(skip)]
    pub known: Option<Known>,
    /// Someone else changed the same thing in the file, so [`save`](Self::save) moved this copy
    /// to a file of its own. This is the file with the other version, until the user chose.
    #[serde(skip)]
    pub other_version: Option<PathBuf>,
    /// A save kept the last version here, until the user knows.
    #[serde(skip)]
    pub kept_version: Option<PathBuf>,
    /// The lines and names before a save took over someone else's, for the editor to follow.
    #[serde(skip)]
    pub replaced: Option<(Vec<TranscriptRow>, Names)>,
    /// What a regrouping found, for the files beside the project. Written once the user has it.
    #[serde(skip)]
    pub voice_files: Vec<speech_core::pipeline::VoiceFile>,
}

/// A known voice in this project. Whether the voice has the name, or only could have it, is what
/// its name says: someone may have changed that since.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recognized {
    pub name: String,
    /// What the voice was called before.
    pub before: String,
}

/// "Track 2" or "Track 2 · Voice 1", which nobody typed.
pub(crate) fn default_track_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("Track ") else { return false };
    let number = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    number(rest) || rest.split_once(" · Voice ").is_some_and(|(track, voice)| number(track) && number(voice))
}

fn file_names<S: serde::Serializer>(sources: &HashMap<String, PathBuf>, to: S) -> Result<S::Ok, S::Error> {
    to.collect_map(sources.iter().map(|(source, path)| (source, path.file_name().unwrap_or_default().to_string_lossy())))
}

/// Which line it is, wherever it moves. Only in memory: files know lines by what they say.
pub type LineId = u64;

pub(crate) fn new_line_id() -> LineId {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// All lines of a project, and which ones they are.
#[derive(Debug, Clone)]
pub struct Lines {
    pub rows: Vec<TranscriptRow>,
    pub ids: Vec<LineId>,
}

impl From<Vec<TranscriptRow>> for Lines {
    fn from(rows: Vec<TranscriptRow>) -> Self {
        let ids = rows.iter().map(|_| new_line_id()).collect();
        Self { rows, ids }
    }
}

#[derive(Debug, Clone)]
pub enum EditAction {
    UpdateRows(Vec<(LineId, TranscriptRow)>),
    ReplaceAllRows(Lines),
    /// The voice `from` was merged into `into` (its number afterwards). The rest is what undo
    /// needs besides: names typed since are none of its business.
    MergeVoices {
        from: usize,
        into: usize,
        voice: Voice,
        lines: Vec<LineId>,
        /// The number of voices that was asked for.
        expected: usize,
        active: usize,
        assign: usize,
        filter: Option<usize>,
    },
    /// Something outside the editor changed the project. Going back restores `rows` if lines
    /// changed, and turns the names it left (`from`) into `to`. Names typed since stay.
    Outside {
        rows: Option<Lines>,
        from: Names,
        to: Names,
        active: usize,
        assign: usize,
        filter: Option<usize>,
    },
    ReplaceProject {
        rows: Lines,
        names: Names,
        expected: usize,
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

/// What a project file has beside the project.
#[derive(Deserialize)]
struct Marks {
    saves: Option<Value>,
    voices: Option<Value>,
    merged_voices: Option<Value>,
    /// Only VoiceDesk files have it.
    expected: Option<serde::de::IgnoredAny>,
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
            names: vec![String::new()].into(),
            rows: Vec::new(),
            model_name: None,
            language: None,
            duration_secs: None,
            audio_sources: HashMap::new(),
            recorded: None,
            recognized: BTreeMap::new(),
            compared: false,
            path: None,
            is_vdesk_format: false,
            known: None,
            other_version: None,
            kept_version: None,
            replaced: None,
            voice_files: Vec::new(),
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

    /// Nobody said yet who this voice is.
    pub fn is_unnamed(&self, voice: usize) -> bool {
        self.names.get(voice).is_none_or(|name| name.trim().is_empty() || default_track_name(name.trim()))
    }

    /// Whom the app recognized in this voice, as long as it still has that name or its old one.
    pub fn recognized_in(&self, voice: usize) -> Option<&Recognized> {
        let known = self.recognized.get(self.names.id(voice)?)?;
        let name = self.names[voice].trim();
        (crate::voices::same_name(name, &known.name) || name == known.before).then_some(known)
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
            return Self::parse_project(path, &raw);
        }
        #[derive(Deserialize)]
        struct ExportRow {
            start: Option<f64>,
            end: Option<f64>,
            #[serde(default)]
            speaker: String,
            text: String,
            check: bool,
            source: String,
        }
        let rows: Vec<ExportRow> = serde_json::from_str(content)
            .with_context(|| format!("Expected a {} transcript export", crate::spec::app_name()))?;
        anyhow::ensure!(!rows.is_empty(), "This transcript is empty");
        let title = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let mut project = Self::new_empty(title);
        project.names.clear();
        let mut ids = HashMap::new();
        for row in rows {
            let (Some(start), Some(end)) = (row.start, row.end) else {
                anyhow::bail!("This transcript has no timestamps, so it can't be opened. Export it again with Include Timestamps ticked");
            };
            anyhow::ensure!(start >= 0.0 && end >= start, "Invalid transcript timing");
            let speaker = *ids.entry(row.speaker.clone()).or_insert_with(|| {
                project.names.push(row.speaker);
                project.names.len() - 1
            });
            // Same limit as opening a project, so an import always reopens.
            anyhow::ensure!(speaker < 1000, "This transcript has more than 1000 voices");
            project.rows.push(TranscriptRow {
                start, end, speaker, text: row.text,
                source: row.source, needs_review: row.check, words: Vec::new(),
            });
        }
        project.expected_speakers = project.names.len();
        project.duration_secs = Some(project.rows.iter().map(|r| r.end).fold(0.0, f64::max));
        // Autosave must never replace the export or an existing edited project.
        let dest = path.with_extension(format!("import-{}.verbatim.json", uuid::Uuid::new_v4().simple()));
        project.path = Some(dest);
        project.save()?;
        Ok(project)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let content =
            fs::read_to_string(path).with_context(|| format!("Failed to read {}", path.display()))?;
        Self::parse_project(path, &content)
    }

    /// Opens the backup of a damaged project as a new project beside it. The damaged file
    /// and the backup stay as they are.
    pub fn open_backup(path: &Path) -> Result<Self> {
        let content = fs::read_to_string(backup_path(path))?;
        let mut project = Self::parse_project(path, &content)?;
        project.save_as_version_of(path)?;
        Ok(project)
    }

    fn parse_project(path: &Path, content: &str) -> Result<Self> {
        let json = content.strip_prefix('\u{FEFF}').unwrap_or(content);
        Self::finish_parsing(path, content, match Self::parse_ours(path, json) {
            Some(ours) => ours,
            None => Self::parse_any(path, json)?,
        })
    }

    fn parse_any(path: &Path, json: &str) -> Result<(Self, Marks)> {
        let mut val: Value = serde_json::from_str(json).with_context(|| format!("Invalid project JSON in {}", path.display()))?;
        let mut field = |name: &str| val.as_object_mut().and_then(|fields| fields.remove(name));
        let marks = Marks { saves: field("saves"), voices: field("voices"), merged_voices: field("merged_voices"), expected: None };
        Ok((Self::parse_project_raw(path, val)?, marks))
    }

    /// Much faster for a long project, but only for one this app saved. `None` for all others,
    /// and for anything odd, which the thorough way then finds a word for.
    fn parse_ours(path: &Path, json: &str) -> Option<(Self, Marks)> {
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("vdesk")) {
            return None;
        }
        let marks: Marks = serde_json::from_str(json).ok()?;
        if marks.saves.is_none() || marks.expected.is_some() {
            return None;
        }
        Some((serde_json::from_str::<Self>(json).ok()?.beside(path), marks))
    }

    fn finish_parsing(path: &Path, content: &str, (mut project, marks): (Self, Marks)) -> Result<Self> {
        let Marks { saves, voices, merged_voices: merged, .. } = marks;
        let saves = disk::Saves::of(&serde_json::json!({ "saves": saves }));
        // Absurd times would be saved as something that can't be opened again.
        let sane = |t: &mut f64| *t = t.clamp(0.0, 1e9);
        for row in &mut project.rows {
            [&mut row.start, &mut row.end].into_iter().chain(row.words.iter_mut().flat_map(|w| [&mut w.start, &mut w.end])).for_each(sane);
        }
        project.duration_secs.iter_mut().for_each(sane);
        // Every voice a line uses gets a speakers-list entry, so it can be renamed and filtered.
        let used = project.rows.iter().map(|r| r.speaker.saturating_add(1)).max().unwrap_or(1);
        // A damaged number must not grow the list to millions of voices.
        anyhow::ensure!(used <= 1000, "Invalid speaker number in {}", path.display());
        if project.names.len() < used {
            project.names.resize(used, String::new());
        }
        project.names.set_ids(voices, merged, content.as_bytes());
        project.known = Some(Known::new(content.as_bytes().to_vec(), saves, &project.names.ids));
        project.expected_speakers = project.expected_speakers.max(project.names.len());
        Ok(project)
    }

    fn parse_project_raw(path: &Path, val: Value) -> Result<Self> {
        // Check if VoiceDesk compact format: rows are arrays [start, end, text, speaker, source, check]
        let is_vdesk = val
            .get("rows")
            .and_then(|r| r.as_array())
            .and_then(|arr| arr.first())
            .map(|first| first.is_array())
            // Without lines the name of the count tells: this app's own projects have another.
            .unwrap_or_else(|| val.get("expected").is_some() && val.get("expected_speakers").is_none())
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
                names: names.into(),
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
                recorded: None,
                recognized: BTreeMap::new(),
                compared: false,
                path: Some(path.to_path_buf()),
                is_vdesk_format: true,
                known: None,
                other_version: None,
                kept_version: None,
                replaced: None,
                voice_files: Vec::new(),
            })
        } else {
            Ok(serde_json::from_value::<Self>(val)?.beside(path))
        }
    }

    /// As it was read from the file at `path`.
    fn beside(mut self, path: &Path) -> Self {
        self.path = Some(path.to_path_buf());
        self.is_vdesk_format = false;
        if let Some(folder) = path.parent() {
            // Projects saved before hold full paths, which stay as they are.
            self.audio_sources.values_mut().for_each(|p| *p = folder.join(&p));
        }
        if self.names.is_empty() {
            self.names.push(String::new());
        }
        self
    }

    // The background worker must never replace a different project or edits
    // made since the user requested a new speaker count.
    pub fn revision(&self) -> Result<(PathBuf, Vec<u8>)> {
        Ok((self.path.clone().context("Project has no file path")?, serde_json::to_vec(self)?))
    }

    fn to_json(&self, saves: &disk::Saves) -> Result<String> {
        Ok(if self.is_vdesk_format {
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
            obj["saves"] = saves.write().into();
            for (field, value) in self.names.write_ids() {
                obj[field] = value;
            }
            serde_json::to_string(&obj)?
        } else {
            let json = serde_json::to_string_pretty(self)?;
            let fields = json.trim_end().strip_suffix('}').context("Not a project")?.trim_end();
            let ids: String = self.names.write_ids().iter().map(|(field, value)| format!(",\n  \"{field}\": {value}")).collect();
            format!("{fields},\n  \"saves\": \"{}\"{ids}\n}}", saves.write())
        })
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
        // Only the spread ones can be there already. A voice can have thousands of lines.
        let spread = picks.clone();
        picks.extend(indices.into_iter().filter(|k| !spread.contains(k)));
        picks
    }

    pub fn add_speaker(&mut self, name: String) -> usize {
        self.names.push(name);
        self.expected_speakers = self.expected_speakers.max(self.names.len());
        self.names.len() - 1
    }
}

/// The same for the same bytes in every version (FNV-1a).
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// Where a save keeps the contents from before it. `call.json` and `call.vdesk` side by side
/// have their own.
pub fn backup_path(project_file: &Path) -> PathBuf {
    let backup = if project_file.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
        project_file.with_extension("previous")
    } else {
        let name = project_file.file_name().unwrap_or_default().to_string_lossy();
        project_file.with_file_name(format!("{name}.previous"))
    };
    // Windows allows names of up to 255.
    let name = backup.file_name().unwrap_or_default().to_string_lossy();
    if name.encode_utf16().count() <= 255 {
        return backup;
    }
    let short: String = name.chars().take(100).collect();
    backup.with_file_name(format!("{short}-{:016x}.previous", hash(name.as_bytes())))
}

/// `call.verbatim.json` is ("call", ".verbatim.json"), whatever version of it.
fn name_parts(name: &str) -> (&str, &str) {
    let at = name.strip_suffix(".verbatim.json").map(str::len).or_else(|| name.rfind('.')).unwrap_or(name.len());
    let (stem, kind) = name.split_at(at);
    let numbered = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    (stem.rsplit_once(".version-").filter(|(_, n)| numbered(n)).map_or(stem, |(stem, _)| stem), kind)
}

/// What a project is called without its number, and which version of it this file is.
pub fn version_of(path: &Path) -> (PathBuf, u32) {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (stem, kind) = name_parts(&name);
    let number = name.strip_suffix(kind).and_then(|n| n.strip_prefix(stem)?.strip_prefix(".version-")?.parse().ok());
    (path.with_file_name(format!("{stem}{kind}")), number.unwrap_or(1))
}

/// A free name beside a project for another version of it: `call.version-2.verbatim.json`.
fn next_version(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (stem, kind) = name_parts(&name);
    let stem: String = if name.encode_utf16().count() > 220 { stem.chars().take(100).collect() } else { stem.into() };
    (2..).map(|n| path.with_file_name(format!("{stem}.version-{n}{kind}")))
        .find(|p| !p.exists() && !backup_path(p).exists())
        .unwrap()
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

#[cfg(test)]
#[path = "safety_tests.rs"]
mod safety_tests;

/// The folder a recording was saved in for its job, `<projects>\rec-<job id>\audio.wav`.
/// `None` for anything else, also when more than the recording is in there.
pub fn recording_folder(job_source: &str, projects_root: &Path) -> Option<PathBuf> {
    let source = Path::new(job_source);
    let dir = source.parent()?;
    let id = dir.file_name()?.to_str()?.strip_prefix("rec-")?;
    let ours = source.file_name()? == "audio.wav"
        && uuid::Uuid::parse_str(id).is_ok()
        && same_file(dir.parent()?, projects_root)
        && fs::read_dir(dir).ok()?.flatten().all(|e| e.file_name() == "audio.wav" || e.file_name() == "audio.part.wav");
    ours.then(|| dir.to_path_buf())
}

/// Whether two paths lead to the same file, however they are spelled.
pub fn same_file(a: &Path, b: &Path) -> bool {
    let spelled = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| p.into()).to_string_lossy().to_lowercase();
    a == b || ::same_file::is_same_file(a, b).unwrap_or_else(|_| spelled(a) == spelled(b))
}

/// Moves a file or folder to the Recycle Bin so a mistaken delete can be undone.
pub fn move_to_recycle_bin(path: &Path) -> Result<()> {
    crate::recycle::recycle(&[path.to_path_buf()])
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
    for name in ["track_1.wav", "track_1.overlap.json", "track_1.spans.json", "track_1.words.json",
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

/// Word packs leave a list of what they corrected beside each track.
#[test]
fn projects_corrected_by_a_word_pack_are_deleted_whole() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let own = dir.path().join("20261221-010203_call_Abc12345");
    fs::create_dir_all(&own)?;
    let project = own.join("call.verbatim.json");
    let mut owner = Project::new_empty("call".into());
    owner.audio_sources.insert("audio".into(), own.join("audio.wav"));
    owner.save_to(&project)?;
    fs::write(own.join("audio.wav"), [])?;
    fs::write(speech_core::pipeline::corrections_path(&own, "audio"), "[]")?;
    assert_eq!(deletion_target(&project, dir.path())?, own);
    fs::write(speech_core::pipeline::corrections_path(&own, "track_9"), "[]")?;
    assert_eq!(deletion_target(&project, dir.path())?, project, "not one of this project's tracks");
    Ok(())
}

#[test]
fn an_apps_own_sidecars_go_with_the_project() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let own = dir.path().join("20261221-010203_call_Abc12345");
    fs::create_dir_all(&own)?;
    let project = own.join("call.verbatim.json");
    let mut owner = Project::new_empty("call".into());
    owner.audio_sources.insert("audio".into(), own.join("audio.wav"));
    owner.save_to(&project)?;
    for name in ["audio.wav", "call.notes.json", "audio.notes.json"] {
        fs::write(own.join(name), [])?;
    }
    let target = |extra: &[&str]| belongings::deletion_target_with(&project, dir.path(), extra);
    assert_eq!(target(&[])?, project, "unknown to an app that doesn't write them");
    assert_eq!(target(&[".notes.json"])?, own);
    for name in ["other.notes.json", "track_9.notes.json", "call.notes.txt", "call.old.notes.json"] {
        fs::write(own.join(name), [])?;
        assert_eq!(target(&[".notes.json"])?, project, "{name}");
        fs::remove_file(own.join(name))?;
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
    project.names = vec!["Ana".into(), "".into()].into();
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
    p.names = vec!["Ann".into()].into();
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

/// Projects get sent to other people.
#[test]
fn a_project_file_does_not_name_the_user_s_folders() {
    let dir = tempfile::tempdir().unwrap();
    let mut project = crate::project::Project::new_empty("call".into());
    project.audio_sources.insert("audio".into(), dir.path().join("audio.wav")); // as worker/mod.rs does
    let path = dir.path().join("call.verbatim.json");
    project.path = Some(path.clone());
    project.save().unwrap();
    let saved = std::fs::read_to_string(path).unwrap().replace("\\\\", "\\");
    assert!(!saved.contains(&dir.path().display().to_string()), "{saved}");
}

#[test]
fn saved_audio_names_and_older_full_paths_both_load() {
    let dir = tempfile::tempdir().unwrap();
    let audio = dir.path().join("audio.wav");
    fs::write(&audio, "x").unwrap();
    let path = dir.path().join("call.verbatim.json");
    let mut project = Project::new_empty("call".into());
    project.path = Some(path.clone());
    project.audio_sources.insert("audio".into(), audio.clone());
    project.save().unwrap();
    let loaded = Project::load(&path).unwrap();
    assert_eq!(loaded.audio_sources["audio"], audio);
    assert!(loaded.resolve_audio_path("audio").is_some());
    // As saved by an older version, on another PC.
    let old = fs::read_to_string(&path).unwrap().replace("\"audio.wav\"", r#""D:\\Calls\\old\\audio.wav""#);
    fs::write(&path, old).unwrap();
    let loaded = Project::load(&path).unwrap();
    assert_eq!(loaded.audio_sources["audio"], Path::new(r"D:\Calls\old\audio.wav"));
    assert_eq!(loaded.resolve_audio_path("audio").unwrap().file_name(), audio.file_name());
}

#[cfg(test)]
#[path = "together_tests.rs"]
mod together_tests;

#[cfg(test)]
#[path = "together_found2.rs"]
mod together_found2;

/// First a few that are spread over the recording, the best ones first. Then the others.
#[test]
fn every_line_of_a_voice_is_a_sample_once() {
    let mut p = Project::new_empty("call".into());
    p.rows = (0..3000).map(|i| TranscriptRow {
        start: i as f64 * 3.0, end: i as f64 * 3.0 + (i * 7 % 11) as f64, text: "hi".into(), speaker: i % 2,
        source: "audio".into(), needs_review: i % 5 == 0, words: vec![],
    }).collect();
    for voice in 0..2 {
        let picks = p.suggest_samples(voice);
        let first = &picks[..8];
        assert!(first.iter().enumerate().all(|(n, &a)| first[..n].iter().all(|&b| (p.rows[a].start - p.rows[b].start).abs() > 35.0)));
        let mut lines = picks.clone();
        lines.sort();
        assert_eq!(lines, (voice..3000).step_by(2).collect::<Vec<_>>());
        let score = |&k: &usize| { let r = &p.rows[k]; let d = r.end - r.start; f64::from(u8::from(r.needs_review)) * 3.0 + (d.min(8.0) - 6.0).abs() + 0.25 * (d - 8.0).max(0.0) };
        assert!(picks[8..].is_sorted_by_key(score));
    }
}
