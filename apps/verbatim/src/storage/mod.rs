use crate::models::{app_data_dir, AsrBackend};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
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

    pub fn new(title: String, source_path: String, settings: &AppSettings) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            title,
            source_path,
            project_path: None,
            backend: settings.default_backend,
            model_id: settings.default_model_id.clone(),
            language: settings.default_language.clone(),
            task_translate: false,
            diarize: settings.diarize_by_default,
            separation: settings.separation,
            speaker_count: 0,
            audio_tracks: vec![0],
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
    pub word_timestamps: bool,
    pub playback_speed: f32,
    pub api_profiles: Vec<ApiProfile>,
    pub active_api_profile: usize,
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
            folder_watch: FolderWatchConfig::default(),
            last_project_path: None,
            ffmpeg_override: String::new(),
            check_for_updates: true,
            nvidia_pack_choice: None,
        }
    }
}

/// Reads saved settings one field at a time, so one bad or unknown value
/// (from a damaged database or a newer Verbatim) doesn't reset everything else.
/// Returns false when any stored field was dropped.
fn settings_from_json(raw: &str) -> (AppSettings, bool) {
    if let Ok(settings) = serde_json::from_str::<AppSettings>(raw) {
        return (settings, true);
    }
    let defaults = AppSettings::default();
    let (Ok(serde_json::Value::Object(stored)), Ok(serde_json::Value::Object(mut merged))) =
        (serde_json::from_str::<serde_json::Value>(raw), serde_json::to_value(&defaults))
    else {
        return (defaults, false);
    };
    let mut intact = true;
    for (key, value) in stored {
        // Fields this version doesn't know are ignored, as serde would.
        let Some(default) = merged.insert(key.clone(), value) else {
            merged.remove(&key);
            continue;
        };
        if serde_json::from_value::<AppSettings>(serde_json::Value::Object(merged.clone())).is_err() {
            intact = false;
            merged.insert(key, default);
        }
    }
    match serde_json::from_value(serde_json::Value::Object(merged)) {
        Ok(settings) => (settings, intact),
        Err(_) => (defaults, false),
    }
}

/// Only real damage moves the file aside; a locked or unreadable database is left alone.
fn is_damaged(error: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    matches!(
        error.downcast_ref::<rusqlite::Error>(),
        Some(rusqlite::Error::SqliteFailure(e, _)) if matches!(e.code, DatabaseCorrupt | NotADatabase)
    )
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
        match Self::open_raw(db_path) {
            Ok(store) => Ok(store),
            Err(first) if db_path.is_file() && is_damaged(&first) => {
                let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
                let aside = db_path.with_file_name(format!(
                    "{}.damaged-{stamp}",
                    db_path.file_name().unwrap_or_default().to_string_lossy()
                ));
                std::fs::rename(db_path, &aside)
                    .with_context(|| format!("The settings database is damaged ({first}) and could not be moved"))?;
                for suffix in ["-wal", "-shm"] {
                    let mut side = db_path.as_os_str().to_owned();
                    side.push(suffix);
                    let _ = std::fs::remove_file(side);
                }
                Self::open_raw(db_path)
            }
            Err(e) => Err(e),
        }
    }

    fn open_raw(db_path: &Path) -> Result<Self> {
        let conn = Connection::open(db_path)?;
        // Opening only reads the first page; damage further in shows up here.
        let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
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
        Ok(Self { conn })
    }

    pub fn db_path() -> PathBuf {
        app_data_dir().join("verbatim.sqlite")
    }

    pub fn load_settings(&self) -> AppSettings {
        let res: Result<String, _> = self.conn.query_row(
            "SELECT value FROM kv WHERE key = 'settings'",
            [],
            |row| row.get(0),
        );
        let Ok(raw) = res else { return AppSettings::default() };
        let (mut settings, intact) = settings_from_json(&raw);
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
                "INSERT INTO kv (key, value) VALUES ('settings.unreadable', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![raw],
            );
        }
        settings
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        let json = serde_json::to_string(settings)?;
        self.conn.execute(
            "INSERT INTO kv (key, value) VALUES ('settings', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![json],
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
        Ok(())
    }

    pub fn load_jobs(&self) -> Vec<TranscriptionJobRecord> {
        let mut stmt = match self
            .conn
            .prepare("SELECT payload FROM jobs ORDER BY created_at DESC LIMIT 500")
        {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = match stmt.query_map([], |row| row.get::<_, String>(0)) {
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
