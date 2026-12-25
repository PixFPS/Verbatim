use crate::models::{app_data_dir, AsrBackend};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Canceled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptionJobRecord {
    pub id: String,
    pub title: String,
    pub source_path: String,
    /// What a watched file was when it was found. The job follows it, whatever its name is.
    #[serde(default)]
    pub recording: Option<crate::worker::recording::Recording>,
    pub project_path: Option<String>,
    pub backend: AsrBackend,
    pub model_id: String,
    pub language: String,
    pub task_translate: bool,
    pub diarize: bool,
    #[serde(default)]
    pub separation: crate::compute::Separation,
    pub speaker_count: usize, // 0 = auto
    #[serde(alias = "audio_track", deserialize_with = "read_tracks")]
    pub audio_tracks: Vec<usize>,
    pub mic_track: Option<usize>,
    pub mic_label: String,
    pub initial_prompt: String,
    /// Word packs to apply, by file name.
    #[serde(default)]
    pub word_packs: Vec<String>,
    pub use_vad: bool,
    pub status: JobStatus,
    pub progress: f32,
    pub stage: String,
    pub error: Option<String>,
    pub duration_secs: Option<f64>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

// Jobs saved before multitrack selection contain one numeric audio_track.
fn read_tracks<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<usize>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Tracks { Single(usize), Many(Vec<usize>) }
    Ok(match Tracks::deserialize(d)? {
        Tracks::Single(index) => vec![index],
        Tracks::Many(indices) => indices,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrackSelection {
    pub checked: Vec<usize>,
    pub mic: Option<usize>,
}

impl TranscriptionJobRecord {
    pub fn retry(&self) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            created_at: Utc::now(),
            finished_at: None,
            duration_secs: None,
            project_path: None,
            status: JobStatus::Queued,
            stage: "Queued".into(),
            progress: 0.0,
            error: None,
            ..self.clone()
        }
    }

    /// The tracks to transcribe, each with the name of its sound in the project.
    pub fn track_plan(&self) -> Vec<(usize, String)> {
        let mut plan = Vec::new();
        if let Some(i) = self.mic_track {
            plan.push((i, "mic".to_owned()));
        }
        for &i in &self.audio_tracks {
            if plan.iter().any(|(index, _)| *index == i) {
                continue;
            }
            let source = if self.audio_tracks.len() == 1 { "audio".to_owned() } else { format!("track_{}", i + 1) };
            plan.push((i, source));
        }
        plan
    }

    /// Whether this job transcribes every track that `other` does, if both are for one file.
    pub fn has_tracks_of(&self, other: &Self) -> bool {
        let mine = self.track_plan();
        other.track_plan().iter().all(|(i, _)| mine.iter().any(|(j, _)| i == j))
    }

    /// The name of the sound in this job's project that `other` needs, if both are for one
    /// file. A project has each track in its own file, so only a job for one track can use it.
    pub fn stored_track_for(&self, other: &Self) -> Option<String> {
        let [(wanted, _)] = other.track_plan()[..] else { return None };
        self.track_plan().into_iter().find(|(i, _)| *i == wanted).map(|(_, name)| name)
    }

    /// The file `recording` has a new name. A job for another file of that name keeps it.
    pub fn rename_source(&mut self, from: &Path, to: &Path, recording: &crate::worker::recording::Recording) {
        if Path::new(&self.source_path) == from && self.recording.as_ref().is_none_or(|r| r.is(recording)) {
            self.source_path = to.to_string_lossy().into_owned();
        }
    }

    /// A job for the default audio track of a file.
    pub fn new(title: String, source_path: String, settings: &AppSettings) -> Self {
        let path = Path::new(&source_path);
        let tracks = if path.is_file() { crate::audio::probe_audio_tracks(path, &settings.ffmpeg_override) } else { Vec::new() };
        let track = crate::audio::default_track_selection(&tracks).unwrap_or(0);
        Self::for_tracks(title, source_path, vec![track], settings)
    }

    pub fn for_tracks(title: String, source_path: String, audio_tracks: Vec<usize>, settings: &AppSettings) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            title,
            source_path,
            recording: None,
            project_path: None,
            backend: settings.default_backend,
            model_id: settings.default_model_id.clone(),
            language: settings.default_language.clone(),
            task_translate: false,
            diarize: settings.diarize_by_default,
            separation: settings.separation,
            speaker_count: 0,
            audio_tracks,
            mic_track: None,
            mic_label: settings.default_mic_name.clone(),
            initial_prompt: settings.default_initial_prompt.clone(),
            word_packs: settings.word_packs.clone(),
            use_vad: settings.use_vad_by_default,
            status: JobStatus::Queued,
            progress: 0.0,
            stage: "Queued".to_string(),
            error: None,
            duration_secs: None,
            created_at: Utc::now(),
            finished_at: None,
        }
    }
}

pub use speech_core::types::ApiProfile;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderWatchConfig {
    pub enabled: bool,
    pub input_dir: String,
    pub output_dir: String,
    pub export_txt: bool,
    pub export_srt: bool,
    pub export_vtt: bool,
    pub export_json: bool,
    pub delete_after: bool,
}

impl Default for FolderWatchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            input_dir: String::new(),
            output_dir: String::new(),
            export_txt: true,
            export_srt: true,
            export_vtt: false,
            export_json: false,
            delete_after: false,
        }
    }
}

/// `active_api_profile` until someone chooses one.
pub const NO_PROFILE: usize = usize::MAX;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub default_backend: AsrBackend,
    pub default_model_id: String,
    pub default_language: String, // "auto", "en", "de", etc.
    pub default_initial_prompt: String,
    /// Word packs switched on for new transcriptions, by file name.
    #[serde(default)]
    pub word_packs: Vec<String>,
    pub default_mic_name: String,
    #[serde(default)]
    pub track_selections: std::collections::HashMap<String, TrackSelection>,
    pub use_gpu: bool,
    pub cpu_threads: usize,
    #[serde(default)]
    pub separation: crate::compute::Separation,
    pub use_vad_by_default: bool,
    pub diarize_by_default: bool,
    /// After a transcription with speakers, name those that Known Voices clearly recognizes.
    #[serde(default = "default_true")]
    pub name_known_voices: bool,
    pub word_timestamps: bool,
    pub playback_speed: f32,
    pub api_profiles: Vec<ApiProfile>,
    pub active_api_profile: usize,
    /// Entries of `api_profiles` that can't be read, as they were stored. Never used.
    #[serde(default)]
    pub damaged_api_profiles: Vec<Value>,
    pub folder_watch: FolderWatchConfig,
    pub last_project_path: Option<String>,
    pub ffmpeg_override: String,
    /// Ask GitHub for the latest release when Verbatim starts.
    #[serde(default = "default_true")]
    pub check_for_updates: bool,
    /// The answer to "install the NVIDIA GPU pack?": `None` until asked.
    /// Remembered so the question appears once per data folder.
    #[serde(default)]
    pub nvidia_pack_choice: Option<bool>,
}

fn default_true() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        let threads = crate::compute::default_threads();
        Self {
            default_backend: AsrBackend::ParakeetOnnx,
            default_model_id: "parakeet-tdt-0.6b-v2".to_string(),
            default_language: "auto".to_string(),
            default_initial_prompt: String::new(),
            word_packs: Vec::new(),
            default_mic_name: std::env::var("USERNAME")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Me".to_string()),
            track_selections: Default::default(),
            use_gpu: true,
            cpu_threads: threads,
            separation: Default::default(),
            use_vad_by_default: true,
            diarize_by_default: false,
            name_known_voices: true,
            word_timestamps: true,
            playback_speed: 1.0,
            api_profiles: vec![
                ApiProfile {
                    name: "OpenAI Whisper".to_string(),
                    base_url: "https://api.openai.com/v1".to_string(),
                    api_key: String::new(),
                    model: "gpt-transcribe".to_string(),
                },
                ApiProfile {
                    name: "Groq Whisper Turbo".to_string(),
                    base_url: "https://api.groq.com/openai/v1".to_string(),
                    api_key: String::new(),
                    model: "whisper-large-v3-turbo".to_string(),
                },
                ApiProfile {
                    name: "Local OpenAI-Compatible Server".to_string(),
                    base_url: "http://127.0.0.1:8000/v1".to_string(),
                    api_key: String::new(),
                    model: "large-v3-turbo".to_string(),
                },
            ],
            active_api_profile: 0,
            damaged_api_profiles: Vec::new(),
            folder_watch: FolderWatchConfig::default(),
            last_project_path: None,
            ffmpeg_override: String::new(),
            check_for_updates: true,
            nvidia_pack_choice: None,
        }
    }
}

impl AppSettings {
    /// What this app starts with in a new data folder.
    pub fn first() -> Self {
        let mut settings = Self::default();
        if let Some(change) = crate::spec::spec().first_settings {
            change(&mut settings);
        }
        settings
    }

    /// The provider that gets the audio of cloud transcriptions. There may be none.
    pub fn active_profile(&self) -> Option<&ApiProfile> {
        self.api_profiles.get(self.active_api_profile)
    }
}

/// Reads saved settings one value at a time, so one bad or unknown value
/// (from a damaged database or a newer Verbatim) doesn't reset everything else.
/// Returns false when any stored value was dropped or set aside.
fn settings_from_json(raw: &str) -> (AppSettings, bool) {
    let mut defaults = AppSettings::first();
    // Which provider was in use must be known. Another one would send the audio to another company.
    defaults.active_api_profile = NO_PROFILE;
    let (Ok(Value::Object(mut stored)), Ok(Value::Object(mut merged))) = (serde_json::from_str(raw), serde_json::to_value(&defaults)) else {
        return (defaults, false);
    };
    let mut intact = read_profiles(&mut stored);
    if let Some(Value::Array(packs)) = stored.get_mut("word_packs") {
        let all = packs.len();
        packs.retain(Value::is_string);
        intact &= packs.len() == all;
    }
    if let Some(Value::Object(selections)) = stored.get_mut("track_selections") {
        let all = selections.len();
        selections.retain(|_, selection| TrackSelection::deserialize(&*selection).is_ok());
        intact &= selections.len() == all;
    }
    if let (Some(Value::Object(watch)), Some(Value::Object(known))) = (stored.get_mut("folder_watch"), merged.get("folder_watch")) {
        let (read, all) = readable::<FolderWatchConfig>(std::mem::take(watch), known.clone());
        *watch = read;
        intact &= all;
    }
    // An answer that can't be read is not a yes.
    if let Some(answer) = stored.get_mut("check_for_updates").filter(|answer| !answer.is_boolean()) {
        *answer = false.into();
        intact = false;
    }
    let all;
    (merged, all) = readable::<AppSettings>(stored, merged);
    match serde_json::from_value(Value::Object(merged)) {
        Ok(settings) => (settings, intact && all),
        Err(_) => (defaults, false),
    }
}

/// `defaults` with every stored value that `T` can read. Says whether that was all of them.
fn readable<T: serde::de::DeserializeOwned>(stored: Map<String, Value>, mut defaults: Map<String, Value>) -> (Map<String, Value>, bool) {
    let mut intact = true;
    for (key, value) in stored {
        // Values this version doesn't know are left out here, and kept by `save_settings`.
        let Some(default) = defaults.insert(key.clone(), value) else {
            defaults.remove(&key);
            continue;
        };
        if serde_json::from_value::<T>(Value::Object(defaults.clone())).is_err() {
            intact = false;
            defaults.insert(key, default);
        }
    }
    (defaults, intact)
}

/// Sets providers that can't be read aside, and keeps the choice on the one that was in use.
/// Without that one, none is in use until someone chooses. Returns false when any was set aside.
fn read_profiles(stored: &mut Map<String, Value>) -> bool {
    // A lost byte could make it another server.
    let reads = |entry: &Value| ApiProfile::deserialize(entry).is_ok_and(|p| !format!("{}{}", p.base_url, p.model).contains('\u{FFFD}'));
    let active = stored.get("active_api_profile").and_then(Value::as_u64);
    let mut in_use = NO_PROFILE;
    let (mut good, mut damaged) = (Vec::new(), Vec::new());
    let list = stored.remove("api_profiles");
    let known = list.as_ref().is_some_and(Value::is_array);
    match list {
        Some(Value::Array(entries)) => for (i, entry) in entries.into_iter().enumerate() {
            if !reads(&entry) {
                damaged.push(entry);
                continue;
            }
            if active == Some(i as u64) {
                in_use = good.len();
            }
            good.push(entry);
        },
        Some(other) => damaged.push(other),
        None => {}
    }
    let intact = damaged.is_empty();
    // Those set aside earlier. A newer version may be able to read them.
    match stored.remove("damaged_api_profiles") {
        Some(Value::Array(earlier)) => for entry in earlier {
            if known && reads(&entry) { good.push(entry) } else { damaged.push(entry) }
        },
        Some(other) => damaged.push(other),
        None => {}
    }
    if known {
        stored.insert("api_profiles".into(), good.into());
    }
    stored.insert("damaged_api_profiles".into(), damaged.into());
    stored.insert("active_api_profile".into(), in_use.into());
    intact
}

/// Adds what a newer version stored and this one doesn't know, so it finds that again.
fn keep_unknown(new: &mut Value, old: Value) {
    let (Value::Object(new), Value::Object(old)) = (new, old) else { return };
    for (key, old) in old {
        match (key.as_str(), new.get_mut(&key)) {
            ("api_key", _) => {} // Never stored.
            (_, None) => {
                new.insert(key, old);
            }
            ("folder_watch", Some(new)) => keep_unknown(new, old),
            ("api_profiles", Some(Value::Array(new))) => {
                let Value::Array(mut old) = old else { continue };
                for (i, new) in new.iter_mut().enumerate() {
                    let same = |old: &Value| old["base_url"] == new["base_url"];
                    let found = old.iter().position(|old| same(old) && old["name"] == new["name"]);
                    // Its name can have changed.
                    if let Some(i) = found.or_else(|| old.get(i).is_some_and(same).then_some(i)) {
                        keep_unknown(new, std::mem::take(&mut old[i]));
                    }
                }
            }
            _ => {}
        }
    }
}

fn is_busy(error: &anyhow::Error) -> bool {
    error.downcast_ref::<rusqlite::Error>().and_then(rusqlite::Error::sqlite_error_code) == Some(rusqlite::ErrorCode::DatabaseBusy)
}

/// Only real damage moves the file aside; a locked or unreadable database is left alone.
fn is_damaged(error: &anyhow::Error) -> bool {
    use rusqlite::ffi::{SQLITE_CORRUPT, SQLITE_ERROR, SQLITE_NOTADB};
    // Opening always asks the same. If that is an error, a table or the format is not as it was.
    match error.downcast_ref::<rusqlite::Error>() {
        Some(rusqlite::Error::SqliteFailure(e, _) | rusqlite::Error::SqlInputError { error: e, .. }) => {
            matches!(e.extended_code.get() & 0xFF, SQLITE_CORRUPT | SQLITE_ERROR | SQLITE_NOTADB)
        }
        _ => false,
    }
}

/// SQLite takes a file with a version it doesn't know for one that it may only read, and then
/// nothing can be saved. There are only versions 1 and 2.
fn has_unknown_version(db_path: &Path) -> bool {
    let mut head = [0; 20];
    let read = std::fs::File::open(db_path).and_then(|mut file| std::io::Read::read_exact(&mut file, &mut head));
    read.is_ok() && head[18] > 2
}

/// SQLite's usual way to open files stops at 260 characters, with room needed for the names
/// of its own files.
fn connect(db_path: &Path) -> Result<Connection> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let path = std::path::absolute(db_path)?;
        if let (true, Some(folder), Some(name)) = (path.as_os_str().encode_wide().count() > 240, path.parent(), path.file_name()) {
            let flags = rusqlite::OpenFlags::default();
            return Ok(Connection::open_with_flags_and_vfs(folder.canonicalize()?.join(name), flags, c"win32-longpath")?);
        }
    }
    Ok(Connection::open(db_path)?)
}

pub struct Storage {
    conn: Connection,
}

impl Storage {
    pub fn open() -> Result<Self> {
        Self::open_at(&Self::db_path())
    }

    /// Opens the database, setting a damaged one aside (kept for recovery) and starting fresh.
    pub fn open_at(db_path: &Path) -> Result<Self> {
        let side = |of: &Path, suffix: &str| {
            let mut side = of.as_os_str().to_owned();
            side.push(suffix);
            PathBuf::from(side)
        };
        // After a crash the newest changes are in the -wal file. SQLite deletes it on finding
        // the database damaged, so it is read first.
        let log = std::fs::read(side(db_path, "-wal")).ok().filter(|log| !log.is_empty());
        // SQLite itself doesn't wait for another program at every step, such as while it starts
        // the log.
        let start = std::time::Instant::now();
        let opened = loop {
            match Self::open_raw(db_path) {
                Err(e) if is_busy(&e) && start.elapsed().as_secs() < 5 => std::thread::sleep(std::time::Duration::from_millis(20)),
                done => break done,
            }
        };
        match opened {
            Ok(store) => Ok(store),
            Err(first) if db_path.is_file() && is_damaged(&first) => {
                let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
                let aside = db_path.with_file_name(format!(
                    "{}.damaged-{stamp}",
                    db_path.file_name().unwrap_or_default().to_string_lossy()
                ));
                std::fs::rename(db_path, &aside)
                    .with_context(|| format!("The settings database is damaged ({first}) and could not be moved"))?;
                if let Some(log) = log {
                    crate::safe_file::write(&side(&aside, "-wal"), &log).context("Could not keep the log of the damaged database")?;
                }
                // Left here, these would belong to the new one.
                for suffix in ["-wal", "-shm"] {
                    let _ = std::fs::remove_file(side(db_path, suffix));
                }
                Self::open_raw(db_path)
            }
            Err(e) => Err(e),
        }
    }

    fn open_raw(db_path: &Path) -> Result<Self> {
        let conn = connect(db_path)?;
        // Opening only reads the first page; damage further in shows up here.
        let mut check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if has_unknown_version(db_path) {
            check = "unknown version".into();
        }
        if check != "ok" {
            return Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
                Some(check),
            )
            .into());
        }
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS kv (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS jobs (
                 id TEXT PRIMARY KEY,
                 created_at TEXT NOT NULL,
                 payload TEXT NOT NULL
             );",
        )?;
        conn.prepare("SELECT key, value FROM kv")?;
        conn.prepare("SELECT id, created_at, payload FROM jobs")?;
        // Older versions only marked deleted jobs as free space, with the titles in it.
        if conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 0 {
            // Fails while another window writes. Then the next start does it.
            let _ = conn.execute_batch("VACUUM; PRAGMA user_version = 1; PRAGMA wal_checkpoint(TRUNCATE);");
        }
        Ok(Self { conn })
    }

    pub fn db_path() -> PathBuf {
        app_data_dir().join("verbatim.sqlite")
    }

    fn stored_settings(&self) -> rusqlite::Result<Vec<u8>> {
        self.conn.query_row("SELECT value FROM kv WHERE key = 'settings'", [], |row| Ok(row.get_ref(0)?.as_bytes()?.to_vec()))
    }

    pub fn load_settings(&self) -> AppSettings {
        let raw = match self.stored_settings() {
            Ok(raw) => raw,
            Err(rusqlite::Error::QueryReturnedNoRows) => return AppSettings::first(),
            Err(_) => return AppSettings { active_api_profile: NO_PROFILE, ..AppSettings::first() },
        };
        // A damaged byte costs only the setting it is in.
        let text = String::from_utf8_lossy(&raw);
        let (mut settings, readable) = settings_from_json(&text);
        let intact = readable && matches!(text, std::borrow::Cow::Borrowed(_));
        // OpenAI turns the old default model off on 26 February 2027.
        for profile in &mut settings.api_profiles {
            if profile.base_url.trim().trim_end_matches('/') == "https://api.openai.com/v1"
                && profile.model.trim() == "gpt-4o-transcribe"
            {
                profile.model = "gpt-transcribe".to_string();
            }
        }
        if !intact {
            // The next save overwrites the stored settings, so keep the original copy.
            tracing::warn!("Some saved settings could not be read; using defaults for those fields");
            let _ = self.conn.execute(
                "INSERT INTO kv (key, value) VALUES ('settings.unreadable', CAST(?1 AS TEXT))
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![raw],
            );
        }
        settings
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        let mut json = serde_json::to_value(settings)?;
        if let Some(stored) = self.stored_settings().ok().and_then(|raw| serde_json::from_str(&String::from_utf8_lossy(&raw)).ok()) {
            keep_unknown(&mut json, stored);
        }
        self.conn.execute(
            "INSERT INTO kv (key, value) VALUES ('settings', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![json.to_string()],
        )?;
        Ok(())
    }

    pub fn upsert_job(&self, job: &TranscriptionJobRecord) -> Result<()> {
        let json = serde_json::to_string(job)?;
        self.conn.execute(
            "INSERT INTO jobs (id, created_at, payload) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
            params![job.id, job.created_at.to_rfc3339(), json],
        )?;
        Ok(())
    }

    pub fn delete_job(&self, id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM jobs WHERE id = ?1", params![id])?;
        // It is overwritten in the database, but the journal still has it until it is emptied.
        let _ = self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        Ok(())
    }

    pub fn load_jobs(&self) -> Vec<TranscriptionJobRecord> {
        let mut stmt = match self
            .conn
            .prepare("SELECT payload FROM jobs ORDER BY created_at DESC")
        {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = match stmt.query_map([], |row| Ok(String::from_utf8_lossy(row.get_ref(0)?.as_bytes()?).into_owned())) {
            Ok(r) => r,
            Err(_) => return Vec::new(),
        };
        let mut out = Vec::new();
        for item in rows.flatten() {
            if let Ok(mut job) = serde_json::from_str::<TranscriptionJobRecord>(&item) {
                // If the app crashed or closed mid-run, recover cleanly instead of hanging!
                if matches!(job.status, JobStatus::Running | JobStatus::Queued) {
                    job.status = JobStatus::Canceled;
                    job.stage = "Interrupted on previous close".to_string();
                }
                out.push(job);
            }
        }
        out
    }
}

#[test]
fn api_key_is_session_only() {
    let mut settings = AppSettings::default();
    settings.api_profiles[0].api_key = "temporary-test-value".into();
    let json = serde_json::to_string(&settings).unwrap();
    assert!(!json.contains("temporary-test-value"));
    assert!(!format!("{settings:?}").contains("temporary-test-value"));
    let loaded: AppSettings = serde_json::from_str(&json).unwrap();
    assert!(loaded.api_profiles[0].api_key.is_empty());
}

/// OpenAI turns `gpt-4o-transcribe`, the old default, off on 26 February 2027.
#[test]
fn saved_openai_profile_moves_to_the_current_model() -> Result<()> {
    let mut saved = AppSettings::default();
    assert_eq!(saved.api_profiles[0].model, "gpt-transcribe");
    let profile = |base_url: &str, model: &str| ApiProfile {
        name: "Mine".into(), base_url: base_url.into(), api_key: String::new(), model: model.into(),
    };
    saved.api_profiles = vec![
        profile("https://api.openai.com/v1", "gpt-4o-transcribe"),
        profile("https://api.openai.com/v1/", "gpt-4o-transcribe"),
        profile("https://api.openai.com/v1", "whisper-1"),
        profile("https://example.test/v1", "gpt-4o-transcribe"),
    ];
    let store = Storage { conn: Connection::open_in_memory()? };
    store.conn.execute_batch("CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);")?;
    store.save_settings(&saved)?;
    let loaded = store.load_settings().api_profiles;
    let models: Vec<&str> = loaded.iter().map(|p| p.model.as_str()).collect();
    // Models picked by hand and other servers stay as they are.
    assert_eq!(models, ["gpt-transcribe", "gpt-transcribe", "whisper-1", "gpt-4o-transcribe"]);
    assert_eq!(loaded[0].name, "Mine");
    Ok(())
}

#[test]
fn one_bad_setting_keeps_the_rest() -> Result<()> {
    let mut saved = AppSettings::default();
    saved.default_model_id = "whisper-small".into();
    saved.cpu_threads = 3;
    saved.folder_watch.enabled = true;
    saved.api_profiles.truncate(1);
    saved.api_profiles[0].base_url = "https://example.test/v1".into();
    let mut json = serde_json::to_value(&saved)?;
    json["default_backend"] = "SomeFutureBackend".into(); // From a newer version.
    json["playback_speed"] = "fast".into(); // Damaged.
    json["added_later"] = true.into();
    json.as_object_mut().unwrap().remove("use_gpu");

    let store = Storage { conn: Connection::open_in_memory()? };
    store.conn.execute_batch("CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);")?;
    store.conn.execute("INSERT INTO kv VALUES ('settings', ?1)", params![json.to_string()])?;
    let loaded = store.load_settings();
    let defaults = AppSettings::default();
    assert_eq!(loaded.default_model_id, "whisper-small");
    assert_eq!(loaded.cpu_threads, 3);
    assert!(loaded.folder_watch.enabled);
    assert_eq!(loaded.api_profiles.len(), 1);
    assert_eq!(loaded.api_profiles[0].base_url, "https://example.test/v1");
    assert_eq!(loaded.default_backend, defaults.default_backend);
    assert_eq!(loaded.playback_speed, defaults.playback_speed);
    assert_eq!(loaded.use_gpu, defaults.use_gpu);
    let kept: String = store.conn.query_row(
        "SELECT value FROM kv WHERE key = 'settings.unreadable'", [], |r| r.get(0))?;
    assert_eq!(kept, json.to_string());

    // Missing fields alone aren't damage, and no backup is written for them.
    assert_eq!(settings_from_json("{}").1, true);
    assert!(!settings_from_json("not json").1);
    Ok(())
}

#[test]
fn retry_preserves_inputs_and_resets_the_attempt() {
    let mut job = TranscriptionJobRecord::new("example".into(), "clip.wav".into(), &AppSettings::default());
    job.audio_tracks = vec![2, 4];
    job.mic_track = Some(3);
    job.error = Some("failed".into());
    job.finished_at = Some(Utc::now());
    job.created_at -= chrono::Duration::days(1);
    job.progress = 0.9;
    job.project_path = Some("old.json".into());
    job.duration_secs = Some(15.0);
    job.status = JobStatus::Failed;
    let retry = job.retry();
    assert_ne!(retry.id, job.id);
    assert!(retry.created_at > job.created_at);
    assert_eq!(retry.audio_tracks, job.audio_tracks);
    assert_eq!(retry.mic_track, job.mic_track);
    assert_eq!(retry.source_path, job.source_path);
    assert_eq!(retry.status, JobStatus::Queued);
    assert_eq!(retry.progress, 0.0);
    assert!(retry.finished_at.is_none() && retry.duration_secs.is_none());
    assert!(retry.error.is_none() && retry.project_path.is_none());
}

#[test]
fn interrupted_jobs_can_be_retried_after_restart() -> Result<()> {
    let store = Storage { conn: Connection::open_in_memory()? };
    store.conn.execute_batch("CREATE TABLE jobs (id TEXT PRIMARY KEY, created_at TEXT, payload TEXT);")?;
    for status in [JobStatus::Queued, JobStatus::Running, JobStatus::Completed] {
        let mut job = TranscriptionJobRecord::new("test".into(), "test.wav".into(), &AppSettings::default());
        job.status = status;
        store.upsert_job(&job)?;
    }
    let jobs = store.load_jobs();
    assert_eq!(jobs.iter().filter(|j| j.status == JobStatus::Canceled).count(), 2);
    assert_eq!(jobs.iter().filter(|j| j.status == JobStatus::Completed).count(), 1);
    let retry = jobs.iter().find(|j| j.status == JobStatus::Canceled).unwrap().retry();
    store.upsert_job(&retry)?;
    assert_eq!(store.load_jobs().len(), 4);
    store.delete_job(&retry.id)?;
    assert_eq!(store.load_jobs().len(), 3);
    Ok(())
}

/// Jobs past a limit would be out of reach: not listed, and never cleared either.
#[test]
fn every_saved_job_is_listed() -> Result<()> {
    let store = Storage { conn: Connection::open_in_memory()? };
    store.conn.execute_batch("CREATE TABLE jobs (id TEXT PRIMARY KEY, created_at TEXT, payload TEXT);")?;
    for i in 0..600 {
        store.upsert_job(&TranscriptionJobRecord::new(format!("job {i}"), "a.wav".into(), &AppSettings::default()))?;
    }
    assert_eq!(store.load_jobs().len(), 600);
    Ok(())
}

/// A damaged database (cut short by a full disk or a crash) must not stop
/// Verbatim from starting. It is kept aside and a fresh one is created.
#[test]
fn a_damaged_database_is_set_aside_and_replaced() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("verbatim.sqlite");
    std::fs::write(&db, b"this is not a database, just junk left by a crash ".repeat(200))?;
    let store = Storage::open_at(&db)?;
    store.save_settings(&AppSettings::default())?;
    assert_eq!(store.load_jobs().len(), 0);
    let kept: Vec<_> = std::fs::read_dir(dir.path())?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("verbatim.sqlite.damaged-"))
        .collect();
    assert_eq!(kept.len(), 1, "the damaged file is kept for recovery");
    // A healthy database opens as it is.
    drop(store);
    let again = Storage::open_at(&db)?;
    assert!(again.conn.query_row("SELECT count(*) FROM kv", [], |r| r.get::<_, i64>(0))? >= 1);
    Ok(())
}

#[test]
fn damage_past_the_first_page_is_caught_at_startup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("verbatim.sqlite");
    {
        let store = Storage::open_at(&db)?;
        let settings = AppSettings::default();
        for i in 0..200 {
            let job = TranscriptionJobRecord::new(format!("job {i} {}", "x".repeat(200)), "a.wav".into(), &settings);
            store.upsert_job(&job)?;
        }
        store.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    }
    let mut bytes = std::fs::read(&db)?;
    assert!(bytes.len() > 3 * 4096);
    bytes[4096..8192].fill(0xFF);
    std::fs::write(&db, bytes)?;
    let store = Storage::open_at(&db)?;
    store.save_settings(&AppSettings::default())?;
    let kept = std::fs::read_dir(dir.path())?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("verbatim.sqlite.damaged-"))
        .count();
    assert_eq!(kept, 1);
    Ok(())
}

#[cfg(test)]
mod safety_tests {
    use super::*;

    /// Settings with a damaged byte are replaced by defaults without the promised copy.
    #[test]
    fn unreadable_settings_bytes_are_kept_like_other_damage() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Storage::open_at(&dir.path().join("v.sqlite"))?;
        let mut json = serde_json::to_vec(&AppSettings { default_mic_name: "Zoe".into(), ..Default::default() })?;
        let at = json.windows(3).position(|w| w == b"Zoe").unwrap();
        json[at] = 0xFF;
        let mut sql = String::from("INSERT INTO kv VALUES ('settings', CAST(x'");
        json.iter().for_each(|b| sql.push_str(&format!("{b:02x}")));
        sql.push_str("' AS TEXT))");
        store.conn.execute_batch(&sql)?;
        let loaded = store.load_settings();
        store.save_settings(&loaded)?; // The app does this at startup.
        let kept: i64 = store.conn.query_row("SELECT count(*) FROM kv WHERE key = 'settings.unreadable'", [], |r| r.get(0))?;
        assert_eq!(kept, 1, "the only copy of the settings was overwritten with defaults");
        Ok(())
    }

    /// The name of a deleted recording must not stay readable in the database or its journal.
    #[test]
    fn deleted_jobs_leave_nothing_behind() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("v.sqlite");
        let holds_it = || {
            std::fs::read_dir(dir.path()).unwrap().any(|file| {
                let bytes = std::fs::read(file.unwrap().path()).unwrap_or_default();
                bytes.windows(9).any(|w| w == b"Zanzibar7")
            })
        };
        let add = |store: &Storage, id: &str| {
            store.conn.execute("INSERT INTO jobs SELECT * FROM jobs WHERE 0", []).unwrap();
            let columns: Vec<String> = store.conn.prepare("SELECT name FROM pragma_table_info('jobs')").unwrap()
                .query_map([], |r| r.get(0)).unwrap().map(|c| c.unwrap()).collect();
            let values = columns.iter().map(|c| if c == "id" { format!("'{id}'") } else { "'Zanzibar7'".into() });
            let sql = format!("INSERT INTO jobs ({}) VALUES ({})", columns.join(","), values.collect::<Vec<_>>().join(","));
            store.conn.execute_batch(&sql).unwrap();
        };
        let store = Storage::open_at(&db)?;
        add(&store, "a");
        assert!(holds_it());
        store.delete_job("a")?;
        assert!(!holds_it(), "deleted by this version");

        // A database of an older version, with leftovers in its free space.
        store.conn.execute_batch("PRAGMA secure_delete = OFF; PRAGMA user_version = 0;")?;
        add(&store, "b");
        store.conn.execute_batch("DELETE FROM jobs; PRAGMA wal_checkpoint(TRUNCATE);")?;
        drop(store);
        assert!(holds_it(), "the setup has leftovers");
        let _store = Storage::open_at(&db)?;
        assert!(!holds_it(), "left by an older version");
        Ok(())
    }

    #[test]
    fn a_read_only_database_still_opens() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("v.sqlite");
        drop(Storage::open_at(&db)?);
        let set = |on: bool| { let mut p = std::fs::metadata(&db).unwrap().permissions(); p.set_readonly(on); std::fs::set_permissions(&db, p).unwrap() };
        set(true);
        let opened = Storage::open_at(&db).map(|s| s.save_settings(&AppSettings::default()).map_err(|e| e.to_string())).map_err(|e| e.to_string());
        set(false);
        assert!(opened.is_ok(), "{opened:?}: VerbatimApp::new panics on this, with no message");
        Ok(())
    }

    #[test]
    fn a_database_in_a_long_path_opens() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let deep = (0..6).fold(dir.path().to_path_buf(), |d, i| d.join(format!("{i}{}", "a".repeat(50))));
        std::fs::create_dir_all(&deep)?;
        Storage::open_at(&deep.join("verbatim.sqlite")).map(|_| ())
    }

    /// Verbatim 0.1.0's stored settings and job, field for field.
    #[test]
    fn data_from_the_first_version_opens() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Storage::open_at(&dir.path().join("v.sqlite"))?;
        let settings = r#"{"default_backend":"WhisperCpp","default_model_id":"whisper-small","default_language":"de","default_initial_prompt":"p","default_mic_name":"Zoe","use_gpu":false,"cpu_threads":3,"use_vad_by_default":false,"diarize_by_default":true,"word_timestamps":false,"playback_speed":1.5,"api_profiles":[{"name":"n","base_url":"u","model":"m"}],"active_api_profile":0,"folder_watch":{"enabled":true,"input_dir":"a","output_dir":"b","export_txt":true,"export_srt":false,"export_vtt":true,"export_json":true,"delete_after":false},"last_project_path":"x.json","ffmpeg_override":"f"}"#;
        store.conn.execute("INSERT INTO kv VALUES ('settings', ?1)", params![settings])?;
        let s = store.load_settings();
        assert_eq!((s.default_model_id.as_str(), s.default_mic_name.as_str(), s.cpu_threads, s.use_gpu), ("whisper-small", "Zoe", 3, false));
        assert!(s.folder_watch.enabled && s.folder_watch.export_vtt && s.check_for_updates && s.name_known_voices && s.nvidia_pack_choice.is_none());
        assert_eq!(s.last_project_path.as_deref(), Some("x.json"));
        let job = r#"{"id":"1","title":"t","source_path":"a.mp4","project_path":"p","backend":"WhisperCpp","model_id":"m","language":"auto","task_translate":false,"diarize":true,"speaker_count":2,"audio_track":1,"mic_track":0,"mic_label":"Me","initial_prompt":"","use_vad":true,"status":"Completed","progress":1.0,"stage":"Completed","error":null,"duration_secs":3.5,"created_at":"2026-01-01T00:00:00Z","finished_at":null}"#;
        store.conn.execute("INSERT INTO jobs VALUES ('1','2026-01-01T00:00:00+00:00',?1)", params![job])?;
        let jobs = store.load_jobs();
        assert_eq!((jobs.len(), jobs[0].audio_tracks.as_slice(), jobs[0].mic_track), (1, &[1][..], Some(0)));
        Ok(())
    }
}

/// The write-ahead log can hold what was saved last, so it is kept with the damaged database.
#[test]
fn a_damaged_database_keeps_its_log() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("v.sqlite");
    std::fs::write(&db, vec![7u8; 8192])?;
    std::fs::write(dir.path().join("v.sqlite-wal"), b"the latest changes")?;
    let store = Storage::open_at(&db)?;
    store.save_settings(&AppSettings::default())?;
    let kept = std::fs::read_dir(dir.path())?.flatten().map(|e| e.path())
        .find(|p| p.to_string_lossy().contains(".damaged-") && p.to_string_lossy().ends_with("-wal"));
    assert_eq!(std::fs::read(kept.expect("the log is gone"))?, b"the latest changes");
    Ok(())
}

/// SQLite has other words than "damaged" for these. Verbatim didn't start any more, or saved
/// nothing.
#[test]
fn a_damaged_header_or_table_is_set_aside_too() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let good = dir.path().join("good.sqlite");
    Storage::open_at(&good)?.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    let good = std::fs::read(&good)?;
    let column = good.windows(8).position(|w| w == b"key TEXT").unwrap();
    for (name, at, to) in [("format", 47, 5), ("write version", 18, 0x7F), ("column", column, b'j')] {
        let folder = dir.path().join(name);
        std::fs::create_dir(&folder)?;
        let db = folder.join("v.sqlite");
        let mut bytes = good.clone();
        bytes[at] = to;
        std::fs::write(&db, bytes)?;
        let store = Storage::open_at(&db).with_context(|| name)?;
        store.save_settings(&AppSettings { default_mic_name: "Zoe".into(), ..Default::default() }).with_context(|| name)?;
        drop(store);
        assert_eq!(Storage::open_at(&db)?.load_settings().default_mic_name, "Zoe", "{name}");
        let kept = std::fs::read_dir(&folder)?.flatten().filter(|e| e.file_name().to_string_lossy().contains(".damaged-")).count();
        assert_eq!(kept, 1, "{name}: the damaged file is kept");
    }
    Ok(())
}

/// One of two that opened it at the same moment got "database is locked", which ends the start.
#[test]
fn several_can_open_the_database_at_once() {
    for _ in 0..20 {
        let dir = tempfile::tempdir().unwrap();
        let (db, ready) = (dir.path().join("v.sqlite"), std::sync::Barrier::new(4));
        std::thread::scope(|s| {
            let all: Vec<_> = (0..4).map(|_| s.spawn(|| {
                ready.wait();
                Storage::open_at(&db).map(|_| ()).map_err(|e| format!("{e:#}"))
            })).collect();
            all.into_iter().for_each(|one| assert_eq!(one.join().unwrap(), Ok(())));
        });
    }
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod settings_tests;
