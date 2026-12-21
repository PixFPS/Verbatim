use crate::models::{app_data_dir, AsrBackend};
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Canceled,
}

impl JobStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            JobStatus::Queued => "Queued",
            JobStatus::Running => "Running",
            JobStatus::Completed => "Completed",
            JobStatus::Failed => "Failed",
            JobStatus::Canceled => "Canceled",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "Running" => JobStatus::Running,
            "Completed" => JobStatus::Completed,
            "Failed" => JobStatus::Failed,
            "Canceled" => JobStatus::Canceled,
            _ => JobStatus::Queued,
        }
    }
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

#[derive(Clone, Serialize, Deserialize)]
pub struct ApiProfile {
    pub name: String,
    pub base_url: String,
    #[serde(skip)]
    pub api_key: String,
    pub model: String,
}

impl std::fmt::Debug for ApiProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiProfile").finish_non_exhaustive()
    }
}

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
}

fn default_true() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        let threads = crate::compute::default_threads();
        Self {
            default_backend: AsrBackend::WhisperCpp,
            default_model_id: "whisper-large-v3-turbo".to_string(),
            default_language: "auto".to_string(),
            default_initial_prompt: String::new(),
            default_mic_name: "Me".to_string(),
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
                    model: "gpt-4o-transcribe".to_string(),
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
        }
    }
}

pub struct Storage {
    conn: Connection,
}

impl Storage {
    pub fn open() -> Result<Self> {
        let db_path = Self::db_path();
        let conn = Connection::open(&db_path)?;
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
        res.ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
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
                if job.status == JobStatus::Running {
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
