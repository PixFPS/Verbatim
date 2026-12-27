use crate::audio::{decode_audio_checked, write_wav_16k, TARGET_SAMPLE_RATE};
use crate::diarize::{DEFAULT_VOICE_DISTANCE, cluster_from_cache, diarize_audio, one_voice, group_words_with_speakers, DiarizeCache};
use crate::engines::{transcribe_audio, TranscriptionConfig};
use speech_core::errors::explain;
use speech_core::pipeline::{cache_file, process_track, regroup_track, spans_file, TrackOptions, TrackOutput};
use crate::models::download::{download_model, DownloadProgress};
use crate::models::{find_spec, projects_dir};
use crate::project::export::{export_new, free_name, ExportFormat, ExportOptions};
use crate::project::{default_track_name, Names, Project, TranscriptRow, WordTiming};
use crate::storage::{AppSettings, FolderWatchConfig, JobStatus, TranscriptionJobRecord};
use crate::job::Progress;
use crate::voices;
use crate::ui::components::count;
use anyhow::{anyhow, Result};
use recording::Recording;
use chrono::Utc;
use crossbeam_channel::{Receiver, Sender};
pub(crate) mod leftovers;
pub mod recording;
#[doc(hidden)]
pub mod watch;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

#[derive(Debug, Clone)]
pub enum WorkerCommand {
    RunJob {
        job: TranscriptionJobRecord,
        settings: AppSettings,
        auto_export: Option<FolderWatchConfig>,
    },
    ReclusterProject {
        project: Project,
        new_speaker_count: usize,
        threads: usize,
        gpu: bool,
    },
    DownloadModel {
        model_id: String,
    },
    LiveTranscribeChunk {
        session: u64,
        samples: Vec<f32>,
        settings: AppSettings,
    },
    TranscribeRecordedAudio {
        job: TranscriptionJobRecord,
        samples: Vec<f32>,
        settings: AppSettings,
    },
    CancelJob(String),
    CancelDownload(String),
}

#[derive(Debug, Clone)]
pub enum WorkerEvent {
    JobProgress {
        job_id: String,
        progress: f32,
        stage: String,
    },
    JobFinished {
        job: TranscriptionJobRecord,
        project_path: PathBuf,
    },
    JobFailed {
        job_id: String,
        canceled: bool,
        error: String,
    },
    ReclusterFinished {
        project: Project,
        message: String,
    },
    ReclusterFailed {
        error: String,
    },
    DownloadProgress(DownloadProgress),
    DownloadFinished {
        model_id: String,
    },
    DownloadFailed {
        model_id: String,
        error: String,
    },
    LiveTranscriptUpdated {
        session: u64,
        text: String,
    },
    /// `lost`: the folder itself can't be reached, until `WatchRestored`.
    WatchError { generation: u64, error: String, lost: bool },
    WatchRestored { generation: u64 },
    /// `again`: it was found before the app was closed, which may have saved its job.
    FolderWatchFileDetected {
        generation: u64,
        path: PathBuf,
        recording: Recording,
        again: bool,
    },
    /// A file in the watched folder has another name now.
    WatchedFileRenamed { from: PathBuf, to: PathBuf, recording: Recording },
    /// How many recordings came into the watched folder while the app was closed.
    WatchedFilesArrived { generation: u64, count: usize },
    WatchedJobReady {
        generation: u64,
        job: TranscriptionJobRecord,
    },
}

pub struct WorkerHandle {
    pub cmd_tx: Sender<WorkerCommand>,
    pub evt_rx: Receiver<WorkerEvent>,
    evt_tx: Sender<WorkerEvent>,
    pub watch_generation: u64,
    /// Dropping it stops the watcher.
    watcher: Option<Sender<watch::Order>>,
    watched_dir: Option<PathBuf>,
    /// Where Folder Watch keeps what it has seen, to know later what is new.
    pub watch_memory: Option<PathBuf>,
    /// How long switching the watch on waits for the first look. Tests wait for its end.
    #[doc(hidden)]
    pub first_look: std::time::Duration,
    /// The one watcher that may write there. An older one can still be ending.
    remembers: Arc<parking_lot::Mutex<u64>>,
    prepare: std::sync::mpsc::Sender<LaneTask>,
    waiting: Waiting,
}

/// The jobs that haven't started. A job can still get another file until then.
type Waiting = Arc<parking_lot::Mutex<HashMap<String, TranscriptionJobRecord>>>;

impl WorkerHandle {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<WorkerCommand>();
        let (evt_tx, evt_rx) = crossbeam_channel::unbounded::<WorkerEvent>();

        let evt_clone = evt_tx.clone();
        let waiting = Waiting::default();
        let waiting_jobs = waiting.clone();
        thread::Builder::new()
            .name("verbatim-dispatcher".into())
            .spawn(move || dispatcher_loop(cmd_rx, evt_clone, waiting_jobs))
            .expect("Failed to spawn worker dispatcher");

        Self {
            cmd_tx,
            evt_rx,
            evt_tx,
            watch_generation: 0,
            watcher: None,
            watched_dir: None,
            watch_memory: None,
            first_look: watch::FIRST_LOOK,
            remembers: Default::default(),
            prepare: job_lane(),
            waiting,
        }
    }

    /// Makes the job for a watched file. Its tracks are looked up in the background.
    /// A waiting job whose own recording was overwritten by this one gets it.
    pub fn prepare_watched(&self, path: PathBuf, recording: Recording, settings: AppSettings) {
        let (generation, events, waiting) = (self.watch_generation, self.evt_tx.clone(), self.waiting.clone());
        let _ = self.prepare.send(Box::new(move || {
            let title = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Watched File").to_string();
            let at = recording.find(&path).unwrap_or_else(|| path.clone());
            let mut job = TranscriptionJobRecord::new(title, at.to_string_lossy().to_string(), &settings);
            job.recording = Some(recording);
            let same_path: Vec<_> = waiting.lock().values().filter(|j| Path::new(&j.source_path) == path).cloned().collect();
            let overwritten = same_path.into_iter().find(|j| j.recording.as_ref().is_none_or(|r| r.find(&path).is_none()));
            if let Some(old) = overwritten {
                job = match old.recording {
                    Some(_) => TranscriptionJobRecord { id: old.id, created_at: old.created_at, ..job },
                    // Somebody chose this file and its settings.
                    None => TranscriptionJobRecord { recording: job.recording, ..old },
                };
                let mut waiting = waiting.lock();
                if let Some(place) = waiting.get_mut(&job.id) {
                    *place = job.clone();
                    // Sent before the job can start.
                    let _ = events.send(WorkerEvent::WatchedJobReady { generation, job });
                    return;
                }
                // It started meanwhile.
                job.id = uuid::Uuid::new_v4().to_string();
            }
            let _ = events.send(WorkerEvent::WatchedJobReady { generation, job });
        }));
    }

    pub fn is_waiting(&self, job_id: &str) -> bool {
        self.waiting.lock().contains_key(job_id)
    }

    /// Tells the waiting jobs for a file its new name.
    pub fn rename_waiting(&self, from: &Path, to: &Path, recording: &Recording) {
        self.waiting.lock().values_mut().for_each(|job| job.rename_source(from, to, recording));
    }
}

/// A file-name-safe stem for a project title. Windows 10 treats names like
/// `CON.verbatim.json` as devices, so reserved names get an underscore.
pub fn file_stem_for(title: &str) -> String {
    let mut stem: String = title
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .take(40)
        .collect();
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit());
    if reserved {
        stem.push('_');
    }
    if stem.is_empty() {
        stem = "transcript".into();
    }
    stem
}

#[test]
fn project_file_names_avoid_windows_device_names() {
    for (title, stem) in [("con", "con_"), ("Aux", "Aux_"), ("COM1", "COM1_"), ("lpt9", "lpt9_"),
        ("console", "console"), ("COM", "COM"), ("", "transcript"), ("a/b:c?.mp3", "a_b_c__mp3"),
        ("Café – 会議", "Café___会議")] {
        assert_eq!(file_stem_for(title), stem, "{title}");
    }
}

#[test]
fn documented_media_types_are_accepted() {
    for name in ["a.WMV", "a.wma", "a.avi", "a.opus"] {
        assert!(is_supported_media(Path::new(name)), "{name}");
    }
    assert!(!is_supported_media(Path::new("a.txt")));
}

/// Files the import picker, drag and drop, and watched folders accept.
pub const MEDIA_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "wav", "mp3", "m4a", "flac", "ogg", "aac", "opus", "webm", "mov", "avi", "wma", "wmv",
];

pub fn is_supported_media(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    MEDIA_EXTENSIONS.iter().any(|known| ext.eq_ignore_ascii_case(known))
}

type LaneTask = Box<dyn FnOnce() + Send>;

/// One background thread that runs tasks in the order they were sent.
fn job_lane() -> std::sync::mpsc::Sender<LaneTask> {
    let (tx, rx) = std::sync::mpsc::channel::<LaneTask>();
    thread::spawn(move || {
        for task in rx {
            // A crashed job must not stop every job queued behind it.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
        }
    });
    tx
}

/// Runs a job, reporting a panic in the engine as an ordinary failure.
fn guarded<T>(job: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
        .unwrap_or_else(|_| Err(anyhow!("The transcription engine crashed. Try again or choose another model.")))
}

#[test]
fn job_lane_runs_one_task_at_a_time_in_order() {
    let lane = job_lane();
    let log = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    for n in 0..3 {
        let (log, done) = (log.clone(), done_tx.clone());
        lane.send(Box::new(move || {
            log.lock().push(format!("start {n}"));
            thread::sleep(std::time::Duration::from_millis(60));
            log.lock().push(format!("end {n}"));
            let _ = done.send(());
        }))
        .unwrap();
    }
    for _ in 0..3 {
        done_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    }
    assert_eq!(*log.lock(), ["start 0", "end 0", "start 1", "end 1", "start 2", "end 2"]);
}

fn dispatcher_loop(cmd_rx: Receiver<WorkerCommand>, evt_tx: Sender<WorkerEvent>, waiting: Waiting) {
    let job_cancels = Arc::new(parking_lot::Mutex::new(HashMap::<String, Arc<AtomicBool>>::new()));
    let dl_cancels = Arc::new(parking_lot::Mutex::new(HashMap::<String, Arc<AtomicBool>>::new()));
    // Transcriptions run one at a time: each loads a full model, often into VRAM.
    // Cancel flags exist from the moment a job is queued, so waiting jobs cancel at once.
    let lane_tx = job_lane();

    for cmd in cmd_rx {
        match cmd {
            WorkerCommand::CancelJob(id) => {
                if let Some(flag) = job_cancels.lock().get(&id) {
                    flag.store(true, Ordering::Relaxed);
                }
            }
            WorkerCommand::CancelDownload(id) => {
                if let Some(flag) = dl_cancels.lock().get(&id) {
                    flag.store(true, Ordering::Relaxed);
                }
            }
            WorkerCommand::DownloadModel { model_id } => {
                let cancel = Arc::new(AtomicBool::new(false));
                dl_cancels.lock().insert(model_id.clone(), cancel.clone());
                let evt = evt_tx.clone();
                let cancels_ref = dl_cancels.clone();
                thread::spawn(move || {
                    let _doing = crate::crash::doing("Downloading a model");
                    let res = if let Some(spec) = find_spec(&model_id) {
                        download_model(&spec, cancel, |p: DownloadProgress| {
                            let _ = evt.send(WorkerEvent::DownloadProgress(p));
                        })
                    } else {
                        Err(anyhow!("Unknown model id '{model_id}'"))
                    };
                    cancels_ref.lock().remove(&model_id);
                    match res {
                        Ok(()) => {
                            let _ = evt.send(WorkerEvent::DownloadFinished { model_id });
                        }
                        Err(e) => {
                            let _ = evt.send(WorkerEvent::DownloadFailed {
                                model_id,
                                error: explain(&e),
                            });
                        }
                    }
                });
            }
            WorkerCommand::RunJob {
                job,
                settings,
                auto_export,
            } => {
                let cancel = Arc::new(AtomicBool::new(false));
                job_cancels.lock().insert(job.id.clone(), cancel.clone());
                let evt = evt_tx.clone();
                let cancels_ref = job_cancels.clone();
                waiting.lock().insert(job.id.clone(), job.clone());
                let waiting = waiting.clone();
                let _ = lane_tx.send(Box::new(move || {
                    let job_id = job.id.clone();
                    let job = waiting.lock().remove(&job_id).unwrap_or(job);
                    match guarded(|| execute_transcription_job(&projects_dir(), job, &settings, auto_export.as_ref(), cancel.clone(), &evt)) {
                        Ok((finished_job, project_path)) => {
                            let _ = evt.send(WorkerEvent::JobFinished {
                                job: finished_job,
                                project_path,
                            });
                        }
                        Err(e) => {
                            let canceled = cancel.load(Ordering::Relaxed);
                            let _ = evt.send(WorkerEvent::JobFailed {
                                job_id: job_id.clone(),
                                canceled,
                                error: explain(&e),
                            });
                        }
                    }
                    cancels_ref.lock().remove(&job_id);
                }));
            }
            WorkerCommand::TranscribeRecordedAudio { job, samples, settings } => {
                let evt = evt_tx.clone();
                let job_id = job.id.clone();
                let cancel = Arc::new(AtomicBool::new(false));
                job_cancels.lock().insert(job_id.clone(), cancel.clone());
                let cancels_ref = job_cancels.clone();
                // Save the recording now, not when earlier jobs finish. The job itself
                // takes its place in the queue at once and waits for the file there.
                let (saved_tx, saved) = std::sync::mpsc::channel();
                let (path, failed, id) = (job.source_path.clone(), evt_tx.clone(), job_id.clone());
                thread::spawn(move || match write_wav_16k(Path::new(&path), &samples) {
                    Ok(_) => {
                        let _ = saved_tx.send(());
                    }
                    Err(e) => {
                        let _ = failed.send(WorkerEvent::JobFailed { job_id: id, canceled: false, error: explain(&e) });
                    }
                });
                let _ = lane_tx.send(Box::new(move || {
                    if saved.recv().is_err() {
                        cancels_ref.lock().remove(&job_id);
                        return;
                    }
                    match guarded(|| execute_transcription_job(&projects_dir(), job, &settings, None, cancel.clone(), &evt)) {
                        Ok((finished_job, project_path)) => {
                            let _ = evt.send(WorkerEvent::JobFinished {
                                job: finished_job,
                                project_path,
                            });
                        }
                        Err(e) => {
                            let _ = evt.send(WorkerEvent::JobFailed {
                                job_id: job_id.clone(),
                                canceled: cancel.load(Ordering::Relaxed),
                                error: explain(&e),
                            });
                        }
                    }
                    cancels_ref.lock().remove(&job_id);
                }));
            }
            WorkerCommand::ReclusterProject {
                project,
                new_speaker_count,
                threads,
                gpu,
            } => {
                let evt = evt_tx.clone();
                thread::spawn(move || {
                    let _doing = crate::crash::doing("Grouping the voices again");
                    match guarded(|| execute_recluster(project, new_speaker_count, threads, gpu)) {
                        Ok((updated, msg)) => {
                            let _ = evt.send(WorkerEvent::ReclusterFinished {
                                project: updated,
                                message: msg,
                            });
                        }
                        Err(e) => {
                            let _ = evt.send(WorkerEvent::ReclusterFailed {
                                error: explain(&e),
                            });
                        }
                    }
                });
            }
            WorkerCommand::LiveTranscribeChunk { session, samples, settings } => {
                // Guard against thread/VRAM pileup: only 1 live chunk runs at a time!
                static LIVE_BUSY: AtomicBool = AtomicBool::new(false);
                if LIVE_BUSY
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    continue;
                }
                let evt = evt_tx.clone();
                thread::spawn(move || {
                    struct ResetGuard;
                    impl Drop for ResetGuard {
                        fn drop(&mut self) {
                            LIVE_BUSY.store(false, Ordering::SeqCst);
                        }
                    }
                    let _guard = ResetGuard;
                    let (vocabulary, _) = crate::wordpacks::load_vocabulary(&settings.word_packs);
                    let _doing = crate::crash::doing(format!("Live preview with {}", crate::crash::model(settings.default_backend, &settings.default_model_id, settings.use_gpu)));
                    let cfg = TranscriptionConfig {
                        vocabulary: Arc::new(vocabulary),
                        backend: settings.default_backend,
                        model_id: settings.default_model_id.clone(),
                        language: settings.default_language.clone(),
                        translate: false,
                        initial_prompt: settings.default_initial_prompt.clone(),
                        use_vad: false,
                        use_gpu: settings.use_gpu,
                        cpu_threads: settings.cpu_threads,
                        word_timestamps: false,
                        api_profile: settings.active_profile().cloned(),
                    };
                    if let Ok(out) = transcribe_audio(&samples, &cfg, Arc::new(AtomicBool::new(false)), |_, _| {}) {
                        let text = out
                            .segments
                            .into_iter()
                            .map(|s| s.text)
                            .collect::<Vec<_>>()
                            .join(" ");
                        let _ = evt.send(WorkerEvent::LiveTranscriptUpdated { session, text });
                    }
                });
            }
        }
    }
}

/// How many voices to look for beside the mic. The count the user gives includes the mic, which is its own track.
fn others_to_find(job: &TranscriptionJobRecord) -> usize {
    let has_mic = job.mic_track.is_some() && job.audio_tracks.len() == 1;
    if has_mic && job.speaker_count > 1 { job.speaker_count - 1 } else { job.speaker_count }
}

fn track_plan(job: &TranscriptionJobRecord) -> Result<Vec<(usize, String)>> {
    let plan = job.track_plan();
    if plan.is_empty() {
        return Err(anyhow!("Select at least one audio track."));
    }
    Ok(plan)
}

#[test]
fn selected_streams_are_independent_and_the_mic_runs_once() {
    let mut job = TranscriptionJobRecord::new("test".into(), "test.mp4".into(), &AppSettings::default());
    job.audio_tracks = vec![1, 3, 4];
    job.mic_track = Some(3);
    assert_eq!(track_plan(&job).unwrap(), [
        (3, "mic".into()), (1, "track_2".into()), (4, "track_5".into())
    ]);
    job.audio_tracks.clear();
    assert_eq!(track_plan(&job).unwrap(), [(3, "mic".into())]);
    job.mic_track = None;
    assert!(track_plan(&job).is_err());
}

#[test]
fn legacy_job_preserves_the_original_track_on_retry() {
    let job = TranscriptionJobRecord::new("test".into(), "test.mp4".into(), &AppSettings::default());
    let mut legacy = serde_json::to_value(job).unwrap();
    legacy.as_object_mut().unwrap().remove("audio_tracks");
    legacy["audio_track"] = 2.into();
    legacy["mic_track"] = 0.into();
    let job = serde_json::from_value(legacy).unwrap();
    assert_eq!(track_plan(&job).unwrap(), [(0, "mic".into()), (2, "audio".into())]);
}

fn append_track(project: &mut Project, source: &str, mic_label: &str, mut rows: Vec<TranscriptRow>) {
    let mut keys: Vec<_> = rows.iter().map(|row| row.speaker).collect();
    keys.sort_unstable();
    keys.dedup();
    if keys.is_empty() {
        keys.push(0);
    }
    let offset = project.names.len();
    for row in &mut rows {
        row.speaker = offset + keys.binary_search(&row.speaker).unwrap();
    }
    for i in 0..keys.len() {
        let label = if source == "mic" {
            if mic_label.trim().is_empty() { "Me".into() } else { mic_label.trim().to_owned() }
        } else if let Some(number) = source.strip_prefix("track_") {
            if keys.len() == 1 { format!("Track {number}") }
            else { format!("Track {number} · Voice {}", i + 1) }
        } else {
            String::new()
        };
        project.names.push(label);
    }
    project.rows.extend(rows);
}

/// Runs `work` for tracks 0 to `count`, up to `at_once` together, and returns the results in
/// track order. When one fails the others stop, and its error is the one reported.
fn run_tracks<T: Send>(
    count: usize,
    at_once: usize,
    cancel: &Arc<AtomicBool>,
    work: impl Fn(usize, &Arc<AtomicBool>) -> Result<T> + Sync,
) -> Result<Vec<T>> {
    if at_once.min(count) <= 1 {
        return (0..count).map(|i| work(i, cancel)).collect();
    }
    // Not the job's own flag, which means the user canceled it.
    let stop = Arc::new(AtomicBool::new(false));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = parking_lot::Mutex::new((0..count).map(|_| None).collect::<Vec<Option<T>>>());
    let problem = parking_lot::Mutex::new(None);
    thread::scope(|s| {
        let workers: Vec<_> = (0..at_once.min(count))
            .map(|_| {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count || stop.load(Ordering::Relaxed) {
                        return;
                    }
                    match guarded(|| work(i, &stop)) {
                        Ok(done) => results.lock()[i] = Some(done),
                        Err(e) => {
                            problem.lock().get_or_insert(e);
                            stop.store(true, Ordering::Relaxed);
                        }
                    }
                })
            })
            .collect();
        while workers.iter().any(|w| !w.is_finished()) {
            if cancel.load(Ordering::Relaxed) {
                stop.store(true, Ordering::Relaxed);
            }
            thread::sleep(std::time::Duration::from_millis(20));
        }
    });
    if let Some(e) = problem.into_inner() {
        return Err(e);
    }
    results.into_inner().into_iter().collect::<Option<_>>().ok_or_else(|| anyhow!("Canceled"))
}

/// Saves a track's audio while `work` goes on. That stops when this fails, and the error is the
/// one of saving.
fn while_saving<T>(wav: &Path, samples: &[f32], stop: &AtomicBool, work: impl FnOnce(Arc<AtomicBool>) -> Result<T>) -> Result<T> {
    let halt = Arc::new(AtomicBool::new(false));
    let (working, over) = std::sync::mpsc::channel::<()>();
    thread::scope(|s| {
        let _working = working; // Gone when this ends in any way.
        let saving = s.spawn(|| write_wav_16k(wav, samples).inspect_err(|_| halt.store(true, Ordering::Relaxed)));
        let watched = &halt;
        s.spawn(move || {
            while over.recv_timeout(std::time::Duration::from_millis(20)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                if stop.load(Ordering::Relaxed) {
                    watched.store(true, Ordering::Relaxed);
                }
            }
        });
        let done = work(halt.clone());
        saving.join().unwrap()?;
        done
    })
}

#[test]
fn a_track_stops_when_its_audio_cannot_be_saved() {
    let dir = tempfile::tempdir().unwrap();
    let (wav, go) = (dir.path().join("mic.wav"), AtomicBool::new(false));
    let until_told = |stop: Arc<AtomicBool>| -> Result<()> {
        for _ in 0..500 {
            anyhow::ensure!(!stop.load(Ordering::Relaxed), "Canceled");
            thread::sleep(std::time::Duration::from_millis(20));
        }
        Ok(())
    };
    assert_eq!(while_saving(&wav, &[0.1; 1600], &go, |_| Ok(5)).unwrap(), 5);
    assert_eq!(crate::audio::decode_wav_to_16k_mono(&wav).unwrap().len(), 1600);
    assert_eq!(while_saving(&wav, &[0.1; 1600], &AtomicBool::new(true), until_told).unwrap_err().to_string(), "Canceled");
    // A folder in its place.
    std::fs::create_dir(dir.path().join("call.wav")).unwrap();
    let error = while_saving(&dir.path().join("call.wav"), &[0.1; 1600], &go, until_told).unwrap_err();
    assert_ne!(error.to_string(), "Canceled");
    assert!(std::panic::catch_unwind(|| while_saving(&wav, &[0.1; 1600], &go, |_| -> Result<()> { panic!("on purpose") })).is_err());
}

#[test]
fn tracks_run_together_and_come_back_in_order() {
    let cancel = Arc::new(AtomicBool::new(false));
    let (running, most) = (std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicUsize::new(0));
    let work = |i: usize, _: &Arc<AtomicBool>| {
        most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        thread::sleep(std::time::Duration::from_millis(60 - 10 * i as u64));
        running.fetch_sub(1, Ordering::SeqCst);
        Ok(i)
    };
    for at_once in [1, 2] {
        most.store(0, Ordering::SeqCst);
        assert_eq!(run_tracks(5, at_once, &cancel, work).unwrap(), [0, 1, 2, 3, 4]);
        assert_eq!(most.load(Ordering::SeqCst), at_once);
    }
}

#[test]
fn a_failed_track_stops_the_others_without_canceling_the_job() {
    let until_stopped = |stop: &Arc<AtomicBool>| -> Result<()> {
        for _ in 0..500 {
            anyhow::ensure!(!stop.load(Ordering::Relaxed), "Transcription canceled");
            thread::sleep(std::time::Duration::from_millis(10));
        }
        Ok(())
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let failed = run_tracks(3, 2, &cancel, |i, stop| if i == 1 { Err(anyhow!("Track 2 is damaged")) } else { until_stopped(stop) });
    assert_eq!(failed.unwrap_err().to_string(), "Track 2 is damaged");
    assert!(!cancel.load(Ordering::Relaxed));
    let crashed = run_tracks(2, 2, &cancel, |i, stop| if i == 0 { panic!("synthetic crash") } else { until_stopped(stop) });
    assert!(crashed.unwrap_err().to_string().contains("crashed"));
    let started = std::time::Instant::now();
    let flag = cancel.clone();
    let canceler = thread::spawn(move || { thread::sleep(std::time::Duration::from_millis(50)); flag.store(true, Ordering::Relaxed) });
    assert!(run_tracks(2, 2, &cancel, |_, stop| until_stopped(stop)).is_err());
    canceler.join().unwrap();
    assert!(started.elapsed().as_secs() < 3);
}

fn execute_transcription_job(
    projects_root: &Path,
    mut job: TranscriptionJobRecord,
    settings: &AppSettings,
    auto_export: Option<&FolderWatchConfig>,
    cancel: Arc<AtomicBool>,
    evt_tx: &Sender<WorkerEvent>,
) -> Result<(TranscriptionJobRecord, PathBuf)> {
    let emit = |p: f32, stage: &str| {
        let _ = evt_tx.send(WorkerEvent::JobProgress {
            job_id: job.id.clone(),
            progress: p,
            stage: stage.to_string(),
        });
    };

    anyhow::ensure!(!cancel.load(Ordering::Relaxed), "Canceled");
    let given = PathBuf::from(&job.source_path);
    let recording = job.recording.clone();
    let (recorded, src) = recording::read_from(&given, recording.as_ref(), |src| Ok(crate::recorded::of_recording(src, &settings.ffmpeg_override)))?;
    job.source_path = src.to_string_lossy().into_owned();

    let tracks = track_plan(&job)?;
    let tag = Utc::now().format("%Y%m%d-%H%M%S").to_string();
    let safe_stem = file_stem_for(&job.title);
    // Only the newly allocated output directory belongs to this attempt.
    // Input audio (including saved recordings) stays available for retries.
    let pending = tempfile::Builder::new()
        .prefix(&format!("{tag}_{safe_stem}_"))
        .rand_bytes(8)
        .tempdir_in(projects_root)?;
    let project_folder = pending.path().to_path_buf();
    // Not worth failing for: without it, a crash leaves the folder behind.
    let mark = leftovers::Mark::new(&project_folder, &src)
        .map_err(|e| tracing::warn!("Could not mark a folder as being used: {e}")).ok();

    let mut project = Project::new_empty(job.title.clone());
    // append_track creates the first speaker, including the mic when selected.
    project.names.clear();
    project.recorded = recorded;
    let mut duration_secs = 0.0_f64;
    let (vocabulary, pack_problems) = crate::wordpacks::load_vocabulary(&job.word_packs);
    let mut corrected = 0;
    let mut audio_problems = Vec::new();
    let cfg = TranscriptionConfig {
        vocabulary: Arc::new(vocabulary),
        backend: job.backend,
        model_id: job.model_id.clone(),
        language: job.language.clone(),
        translate: job.task_translate,
        initial_prompt: job.initial_prompt.clone(),
        use_vad: job.use_vad,
        use_gpu: settings.use_gpu,
        cpu_threads: settings.cpu_threads,
        // Parakeet always times its words. Without this it takes a short recording for the live preview,
        // which has no time to listen again where words are missing.
        word_timestamps: settings.word_timestamps || job.diarize || job.backend == crate::models::AsrBackend::ParakeetOnnx,
        api_profile: settings.active_profile().cloned(),
    };

    // Only an online provider has a name in its steps, and that is the user's.
    let doing = crate::crash::doing(format!("Transcribing with {}", crate::crash::model(job.backend, &job.model_id, settings.use_gpu)));
    let says_step = job.backend != crate::models::AsrBackend::OpenAiApi;
    // Each stream is decoded and processed on its own. Never feed audio from another stream
    // to the recognizer or reuse a speaker identity across independent tracks.
    let at_once = speech_core::compute::tracks_at_once(job.backend, settings.use_gpu);
    #[cfg(test)]
    let at_once = AT_ONCE.get().unwrap_or(at_once);
    // Loads the model while the audio is still being read. The tracks share it.
    let ready = crate::engines::prepare(&cfg, tracks.len());
    // Finding the voices ends last, so its model gets ready early, too.
    let voices = (ready.is_some() && job.diarize)
        .then(|| crate::diarize::prepare(others_to_find(&job), settings.cpu_threads, settings.use_gpu)).flatten();
    let shown = parking_lot::Mutex::new(vec![(0.0_f32, String::new()); tracks.len()]);
    let done = run_tracks(tracks.len(), at_once, &cancel, |position, stop| {
        let (index, source) = &tracks[position];
        let progress = |p: f32, stage: &str| {
            let mut all = shown.lock();
            all[position] = (p.clamp(0.0, 1.0), format!("Track {} · {stage}", index + 1));
            let overall = all.iter().map(|(p, _)| p).sum::<f32>() / all.len() as f32;
            // Of the tracks under way, name the one with the most left to do.
            let slowest = all.iter().filter(|(p, stage)| *p < 1.0 && !stage.is_empty()).min_by(|a, b| a.0.total_cmp(&b.0));
            let stage = slowest.map_or(stage, |(_, stage)| stage);
            if says_step {
                doing.step(stage);
            }
            emit(overall * 0.97, stage);
        };
        anyhow::ensure!(!stop.load(Ordering::Relaxed), "Canceled");
        progress(0.0, "Extracting audio…");
        let wav = project_folder.join(format!("{source}.wav"));
        let read = recording::read_from(&src, recording.as_ref(), |src| decode_audio_checked(src, *index, &settings.ffmpeg_override));
        let audio = match read.map(|(audio, _)| audio) {
            // A recorder can leave a track it never used empty. The others still count.
            Err(e) if tracks.len() > 1 && e.is::<crate::audio::NoAudio>() => {
                progress(1.0, "No audio");
                // Without one of its own, this would free the card of somebody else.
                if ready.is_some() {
                    crate::engines::track_is_recognized();
                }
                return Ok(None);
            }
            audio => audio?,
        };
        let samples = audio.samples;
        anyhow::ensure!(!stop.load(Ordering::Relaxed), "Canceled");
        let speaker_count = others_to_find(&job);
        let opts = TrackOptions {
            identify: job.diarize && source != "mic",
            speaker_count,
            separation: job.separation,
            cpu_threads: settings.cpu_threads,
            use_gpu: settings.use_gpu,
        };
        let out = while_saving(&wav, &samples, stop, |stop| {
            process_track(&samples, &cfg, &opts, &project_folder, source, stop, |p, s| progress(0.1 + 0.9 * p, s))
        })?;
        progress(1.0, "Done");
        Ok(Some((samples.len() as f64 / TARGET_SAMPLE_RATE as f64, wav, audio.warning, out)))
    })?;
    // Frees the graphics card.
    drop(ready);
    drop(voices);
    let mic_is_empty = tracks.iter().zip(&done).any(|((_, source), done)| source == "mic" && done.is_none());
    anyhow::ensure!(done.iter().any(Option::is_some), "There is no audio in the chosen tracks of {}", src.display());
    for (position, ((index, source), done)) in tracks.iter().zip(done).enumerate() {
        let Some((secs, wav, problem, out)) = done else {
            audio_problems.push((*index, "There is no audio in it".to_string()));
            continue;
        };
        audio_problems.extend(problem.map(|p| (*index, p)));
        let TrackOutput { rows, model_label, detected_language, corrected: fixed, .. } = out;
        duration_secs = duration_secs.max(secs);
        project.audio_sources.insert(source.clone(), wav);
        corrected += fixed;
        project.model_name = Some(model_label);
        if project.language.is_none() || source != "mic" && position == 1 && job.mic_track.is_some() {
            project.language = detected_language;
        }
        append_track(&mut project, source, &job.mic_label, rows);
    }
    project.rows.sort_by(|a, b| a.start.total_cmp(&b.start));
    // Keep the count the user asked for, so Change Count starts from it.
    project.expected_speakers = if job.diarize && job.speaker_count > 0 && job.audio_tracks.len() <= 1 {
        // Nobody is on an empty mic. With the full count here, Change Count would say it had looked for that many.
        if mic_is_empty { others_to_find(&job) } else { job.speaker_count }
    } else {
        project.names.len().max(1)
    };
    project.duration_secs = Some(duration_secs);
    job.duration_secs = Some(duration_secs);
    let project_path = project_folder.join(format!("{safe_stem}.verbatim.json"));
    anyhow::ensure!(!cancel.load(Ordering::Relaxed), "Canceled");
    project.path = Some(project_path.clone());
    let recognized = if job.diarize && settings.name_known_voices {
        let (cancel, job_id, evt_tx) = (cancel.clone(), job.id.clone(), evt_tx.clone());
        let progress: Progress = Arc::new(move |stage, _| {
            anyhow::ensure!(!cancel.load(Ordering::Relaxed), "Canceled");
            let _ = evt_tx.send(WorkerEvent::JobProgress { job_id: job_id.clone(), progress: 0.98, stage });
            Ok(())
        });
        // The transcript is worth more than the names. Known Voices says what is wrong there.
        voices::name_known(&mut project, settings.cpu_threads, settings.use_gpu, &progress)
            .unwrap_or_else(|e| { tracing::warn!("Could not look for known voices: {e:#}"); 0 })
    } else {
        0
    };
    anyhow::ensure!(!cancel.load(Ordering::Relaxed), "Canceled");
    project.save()?;
    let _ = pending.keep();
    drop(mark);

    // Handle Folder Watch auto-export if triggered by watcher
    let mut export_errors = Vec::new();
    if let Some(fw) = auto_export {
        // It can have a better name by now.
        let src = recording.and_then(|r| r.find(&src)).unwrap_or(src);
        job.source_path = src.to_string_lossy().into_owned();
        let out_dir = if fw.output_dir.trim().is_empty() {
            src.parent().map(Path::to_path_buf).unwrap_or(project_folder.clone())
        } else {
            let p = PathBuf::from(fw.output_dir.trim());
            let _ = std::fs::create_dir_all(&p);
            p
        };
        let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or(&safe_stem);
        let formats = [
            (fw.export_txt, ExportFormat::Txt),
            (fw.export_srt, ExportFormat::Srt),
            (fw.export_vtt, ExportFormat::Vtt),
            (fw.export_json, ExportFormat::Json),
        ];
        let formats: Vec<_> = formats.into_iter().filter(|f| f.0).map(|f| f.1).collect();
        let name = free_name(&out_dir, stem, &formats);
        for format in formats {
            let opts = ExportOptions { format, ..Default::default() };
            if let Err(error) = export_new(&project, &out_dir, &name, &opts) {
                export_errors.push(format!("{}: {error}", out_dir.join(format!("{name}.{}", format.extension())).display()));
            }
        }
    }

    job.status = JobStatus::Completed;
    job.progress = 1.0;
    job.stage = if project.rows.is_empty() { "Completed · no speech found".to_string() } else { "Completed".to_string() };
    for (n, what, done) in [(corrected, "word", "fixed"), (recognized, "voice", "recognized")] {
        if n > 0 {
            job.stage += &format!(" · {} {done}", count(n, what));
        }
    }
    let mut warnings = describe_audio_problems(&audio_problems, tracks.len());
    if !pack_problems.is_empty() {
        warnings.push(format!("Word packs skipped: {}", pack_problems.join("; ")));
    }
    if !export_errors.is_empty() {
        warnings.push(format!("Auto-export failed: {}", export_errors.join("; ")));
    }
    if !warnings.is_empty() {
        job.error = Some(format!("Transcript saved. {}", warnings.join(". ")));
    }
    job.project_path = Some(project_path.to_string_lossy().to_string());
    job.finished_at = Some(Utc::now());
    crate::engines::cloud_api::forget_finished_parts();
    Ok((job, project_path))
}

/// What could not be read, naming the track when there are several.
fn describe_audio_problems(problems: &[(usize, String)], tracks: usize) -> Vec<String> {
    match problems {
        [(_, first), rest @ ..] if tracks == 1 || rest.len() + 1 == tracks && rest.iter().all(|(_, p)| p == first) => {
            vec![first.clone()]
        }
        _ => problems.iter().map(|(index, problem)| format!("Track {}: {problem}", index + 1)).collect(),
    }
}

#[test]
fn unread_audio_is_reported_once_per_file_or_by_track() {
    let stops = |track: usize| (track, "Audio stops at 0:30".to_string());
    assert!(describe_audio_problems(&[], 2).is_empty());
    assert_eq!(describe_audio_problems(&[stops(1)], 1), ["Audio stops at 0:30"]);
    assert_eq!(describe_audio_problems(&[stops(0), stops(1)], 2), ["Audio stops at 0:30"]);
    assert_eq!(describe_audio_problems(&[stops(1)], 2), ["Track 2: Audio stops at 0:30"]);
}

/// Which old voice is each new one? Decided by who spoke at the same time: the two must
/// share most of what either of them says, so no voice is matched twice. Voices with the
/// same name count as one person.
struct Voices<'a> {
    names: &'a [String],
    old: Vec<&'a TranscriptRow>,
}

/// How much two voices must have in common, both ways, to be the same person.
const SAME_VOICE: f64 = 0.6;

/// When a line was spoken, without the pauses in it if its words are known.
fn spoken(row: &TranscriptRow) -> Vec<(f64, f64)> {
    let times = |start: f64, end: f64| (start, end.max(start + 0.01));
    if row.words.is_empty() { vec![times(row.start, row.end)] } else { row.words.iter().map(|w| times(w.start, w.end)).collect() }
}

impl<'a> Voices<'a> {
    /// The first voice with the same name.
    fn person(&self, voice: usize) -> usize {
        let name = |i: usize| self.names.get(i).map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty());
        name(voice).and_then(|n| (0..voice).find(|&i| name(i).as_ref() == Some(&n))).unwrap_or(voice)
    }

    /// The old voice or person for each of the new voices in `rows`.
    fn matching(&self, rows: &[TranscriptRow], voices: usize, by_person: bool) -> Vec<Option<usize>> {
        let who = |i: usize| if by_person { self.person(i) } else { i };
        let mut old: Vec<(f64, f64, usize)> = self.old.iter().flat_map(|r| spoken(r).into_iter().map(|(s, e)| (s, e, who(r.speaker)))).collect();
        old.sort_by(|a, b| a.0.total_cmp(&b.0));
        let longest = old.iter().map(|o| o.1 - o.0).fold(0.0, f64::max);
        let mut shared = HashMap::<(usize, usize), f64>::new();
        for row in rows {
            for (start, end) in spoken(row) {
                let from = old.partition_point(|o| o.0 < start - longest);
                for &(s, e, voice) in old[from..].iter().take_while(|o| o.0 < end) {
                    *shared.entry((row.speaker, voice)).or_default() += (e.min(end) - s.max(start)).max(0.0);
                }
            }
        }
        let total = |part: &dyn Fn(&(usize, usize)) -> bool| shared.iter().filter(|(k, _)| part(k)).map(|(_, t)| t).sum::<f64>();
        (0..voices)
            .map(|new| {
                let all = total(&|k| k.0 == new);
                shared.iter().filter(|(k, _)| k.0 == new).find_map(|(&(_, old), &time)| {
                    (time > 0.0 && time >= all * SAME_VOICE && time >= total(&|k| k.1 == old) * SAME_VOICE).then_some(old)
                })
            })
            .collect()
    }

    /// Whether the new voices are the same as the old ones, apart from corrected lines.
    fn unchanged(&self, rows: &[TranscriptRow], voices: usize, old_voices: usize) -> bool {
        voices == old_voices && self.matching(rows, voices, false).iter().all(Option::is_some)
    }
}

/// What regrouping changed besides the voices themselves, for the user.
fn regroup_report(old: &[TranscriptRow], old_names: &[String], new: &Project, people: &[Option<usize>], lane: impl Fn(&str) -> String) -> String {
    let voices = Voices { names: old_names, old: Vec::new() };
    let mut lanes = HashMap::<String, Vec<(f64, f64, usize, &str)>>::new();
    for row in &new.rows {
        let said = lanes.entry(lane(&row.source)).or_default();
        if row.words.is_empty() {
            said.push((row.start, row.end, row.speaker, &row.text));
        }
        said.extend(row.words.iter().map(|w| (w.start, w.end, row.speaker, w.text.as_str())));
    }
    lanes.values_mut().for_each(|said| said.sort_by(|a, b| a.0.total_cmp(&b.0)));
    let plain = |text: &str| -> String { text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect() };
    let has_words = old.iter().any(|r| !r.words.is_empty());
    let (mut moved, mut edited) = (0, 0);
    let mut kept = HashMap::<String, Vec<bool>>::new();
    for row in old {
        let lane = lane(&row.source);
        let Some(said) = lanes.get(&lane) else { continue };
        let kept = kept.entry(lane).or_insert_with(|| vec![false; said.len()]);
        let from = said.partition_point(|w| (w.0 + w.1) / 2.0 < row.start - 0.05);
        let mut speakers = HashMap::<usize, usize>::new();
        let mut text = String::new();
        for (i, w) in said.iter().enumerate().skip(from).take_while(|(_, w)| w.0 <= row.end + 0.05) {
            if (w.0 + w.1) / 2.0 <= row.end + 0.05 {
                kept[i] = true;
                *speakers.entry(w.2).or_default() += 1;
                text.push_str(&plain(w.3));
            }
        }
        let person = voices.person(row.speaker);
        // Of voices that said as much, any that is the same person will do.
        let most = speakers.values().max().copied().unwrap_or(0);
        if most > 0 && !speakers.iter().any(|(&s, &n)| n == most && people.get(s) == Some(&Some(person))) {
            moved += 1;
        }
        let typed = plain(&row.text);
        if row.words.is_empty() && typed != text && (has_words || !text.contains(&typed)) {
            edited += 1;
        }
    }
    let mut out = String::new();
    let mut say = |text: String| { out.push(' '); out.push_str(&text); };
    let lines = |n: usize| count(n, "line");
    if moved > 0 {
        say(format!("{} changed speaker.", lines(moved)));
    }
    if edited > 0 {
        say(format!("{} you edited went back to the original words.", lines(edited)));
    }
    if kept.values().flatten().any(|k| !k) {
        say("Lines you deleted are back.".into());
    }
    let known = |name: &str| new.names.iter().any(|n| n.trim().eq_ignore_ascii_case(name));
    let mut lost: Vec<&str> = old_names.iter().map(|n| n.trim()).filter(|n| !n.is_empty() && !default_track_name(n) && !known(n)).collect();
    lost.dedup();
    if !lost.is_empty() {
        say(format!("Couldn't tell which voice is {}, so check the names.", lost.join(" or ")));
    }
    out
}

/// How many voices a track has. Someone who mostly speaks on another track and has a few
/// lines here was given them in Review.
fn track_voices(rows: &[TranscriptRow], track: &str) -> usize {
    let (mut here, mut all) = (HashMap::<usize, usize>::new(), HashMap::<usize, usize>::new());
    for row in rows {
        *all.entry(row.speaker).or_default() += 1;
        if row.source == track {
            *here.entry(row.speaker).or_default() += 1;
        }
    }
    let lines: usize = here.values().sum();
    here.iter().filter(|(speaker, &n)| n * 2 >= all[*speaker] || n * 2 >= lines).count()
}

fn already_grouped(voices: usize) -> String {
    format!("This is already grouped into {voices} {}. Nothing changed.", if voices == 1 { "voice" } else { "voices" })
}

/// Rebuild each selected stream using only its own audio and word timings.
fn recluster_tracks(
    original: Project,
    dir: &Path,
    count: usize,
    threads: usize,
    gpu: bool,
) -> Result<(Project, String)> {
    let mut project = original.clone();
    let mut files = Vec::new();
    let old_rows = std::mem::take(&mut project.rows);
    let old_names = std::mem::take(&mut project.names);
    let has_mic = project.audio_sources.contains_key("mic") || old_rows.iter().any(|r| r.source == "mic");
    let tracks: Vec<String> = project.numbered_tracks().iter().map(|n| format!("track_{n}")).collect();
    let has = |track: &String| old_rows.iter().any(|r| r.source == *track);
    // A track with one voice is called after its number only.
    let renames = count == 1 && old_names.iter().any(|n| default_track_name(n) && n.contains(" · Voice "));
    if count > 0 && !renames && tracks.iter().any(has) && tracks.iter().filter(|t| has(t)).all(|t| track_voices(&old_rows, t) == count) {
        return Ok((original, already_grouped(old_names.len())));
    }
    // For each new voice the person it was before.
    let mut people = Vec::new();
    let mut unchanged = !renames && old_rows.iter().all(|r| r.source != "mic" || r.speaker == 0);
    if has_mic {
        let mut mic: Vec<_> = old_rows.iter().filter(|r| r.source == "mic").cloned().collect();
        mic.iter_mut().for_each(|r| r.speaker = 0);
        let name = old_names.first().map(String::as_str).unwrap_or("Me");
        append_track(&mut project, "mic", name, mic);
        people.push(Some(0));
    }
    for (source, number) in tracks.iter().zip(project.numbered_tracks()) {
        let mut found = regroup_track(dir, source, count, threads, gpu, || {
            project.resolve_audio_path(source)
                .ok_or_else(|| anyhow!("Could not find audio for track {number}"))
        })?;
        let offset = project.names.len();
        let mut regrouped = Project::new_empty(String::new());
        regrouped.names.clear();
        append_track(&mut regrouped, source, "", found.rows);
        files.append(&mut found.files);
        let old = Voices { names: &old_names, old: old_rows.iter().filter(|r| r.source == *source).collect() };
        let found = old.matching(&regrouped.rows, regrouped.names.len(), true);
        unchanged &= old.old.is_empty() == regrouped.rows.is_empty()
            && (old.old.is_empty() || old.unchanged(&regrouped.rows, regrouped.names.len(), track_voices(&old_rows, source)));
        for (name, person) in regrouped.names.iter_mut().zip(&found) {
            if let Some(custom) = person.and_then(|p| old_names.get(p)).filter(|n| !n.trim().is_empty() && !default_track_name(n)) {
                name.clone_from(custom);
            }
        }
        people.extend(found);
        regrouped.rows.iter_mut().for_each(|r| r.speaker += offset);
        project.names.append(&mut regrouped.names);
        project.rows.append(&mut regrouped.rows);
    }
    if unchanged {
        return Ok((Project { voice_files: files, ..original }, already_grouped(old_names.len())));
    }
    project.names.stay(&people, &old_names);
    project.voice_files = files;
    project.rows.sort_by(|a, b| a.start.total_cmp(&b.start));
    project.expected_speakers = project.names.len();
    let report = regroup_report(&old_rows, &old_names, &project, &people, str::to_string);
    Ok((project, format!("Rebuilt voice groups for each audio track.{report}")))
}

fn execute_recluster(
    mut project: Project,
    new_speaker_count: usize,
    threads: usize,
    gpu: bool,
) -> Result<(Project, String)> {
    let dir = project
        .path
        .as_ref()
        .and_then(|p| p.parent())
        .ok_or_else(|| anyhow!("Project has no folder on disk"))?
        .to_path_buf();

    if !project.numbered_tracks().is_empty() {
        return recluster_tracks(project, &dir, new_speaker_count, threads, gpu);
    }
    if project.audio_sources.len() == 1 && project.audio_sources.contains_key("mic") {
        return Ok((project, "The microphone is already labeled as one speaker.".into()));
    }
    let cache_path = dir.join("diarize_cache.json");
    // Legacy compact projects use their own microphone track label.
    let legacy_mic = project.is_vdesk_format.then(|| {
        project.rows.iter().map(|r| r.source.as_str()).find(|s| {
            !matches!(*s, "audio" | "discord" | "mix" | "mic")
                && crate::project::valid_source_name(s)
                && dir.join(format!("{s}.words.json")).is_file()
        }).map(str::to_string)
    }).flatten();
    let is_mic = |source: &str| source == "mic" || Some(source) == legacy_mic.as_deref();
    // The mic is a separate speaker, independent of call clustering. Keep
    // its reviewed rows even if the cached word timings have been removed.
    let mut mic_rows: Vec<_> = project.rows.iter()
        .filter(|r| is_mic(&r.source))
        .cloned().collect();
    for row in &mut mic_rows {
        row.speaker = 0;
    }
    let has_mic = !mic_rows.is_empty() || project.audio_sources.contains_key("mic")
        || dir.join("mic.words.json").exists() || legacy_mic.is_some();
    // The voices there are now. The mic is one, also while it is silent.
    let mut voices: Vec<usize> = project.rows.iter().map(|r| r.speaker).chain(has_mic.then_some(0)).collect();
    voices.sort_unstable();
    voices.dedup();
    let asked = if has_mic && new_speaker_count == 1 { 2 } else { new_speaker_count };
    // Fewer voices than asked for were found last time, and would be again.
    let found_fewer = project.expected_speakers == new_speaker_count && project.names.len() < asked;
    if !project.rows.is_empty() && asked > 0 && (voices.len() == asked || found_fewer) {
        return Ok((project, already_grouped(voices.len())));
    }
    let call_speakers = if has_mic && new_speaker_count > 1 {
        new_speaker_count - 1
    } else {
        new_speaker_count
    };

    let spans = if let Some(cache) = DiarizeCache::load(&cache_path) {
        Some(cluster_from_cache(&cache, call_speakers, DEFAULT_VOICE_DISTANCE)?)
    } else if call_speakers == 1 {
        Some(one_voice())
    } else {
        // Run diarization fresh on the project's primary audio track and cache it!
        let audio_path = project
            .resolve_audio_path("audio")
            .or_else(|| project.resolve_audio_path("discord"))
            .ok_or_else(|| anyhow!("Could not locate project audio WAV for re-clustering"))?;
        let samples = crate::audio::decode_wav_to_16k_mono(&audio_path)?;
        match diarize_audio(
            &samples,
            call_speakers,
            threads,
            gpu,
            Arc::new(AtomicBool::new(false)),
            |_, _| {},
        ) {
            Ok((spans, cache)) => {
                project.voice_files.extend(cache_file(cache_path, &cache)?);
                Some(spans)
            }
            // A silent track keeps its lines as one voice, flagged, like process_track.
            Err(e) if e.is::<crate::diarize::NoSpeech>() => None,
            Err(e) => return Err(e),
        }
    };

    // Load cached words if present, otherwise reconstruct from current rows
    let words: Vec<WordTiming> = if dir.join("audio.words.json").exists() {
        serde_json::from_str(&std::fs::read_to_string(dir.join("audio.words.json"))?)?
    } else if dir.join("discord.words.json").exists() {
        // VoiceDesk compact format: [[start, end, word], ...]
        let raw: Vec<(f64, f64, String)> =
            serde_json::from_str(&std::fs::read_to_string(dir.join("discord.words.json"))?)?;
        raw.into_iter()
            .map(|(s, e, text)| WordTiming {
                start: s,
                end: e,
                text,
                probability: None,
            })
            .collect()
    } else {
        project
            .rows
            .iter()
            .filter(|r| !is_mic(&r.source))
            .flat_map(|r| {
                if !r.words.is_empty() {
                    r.words.clone()
                } else {
                    crate::engines::whisper::estimate_word_timings(&r.text, r.start, r.end)
                }
            })
            .collect()
    };

    let primary_src = if dir.join("discord.wav").exists() {
        "discord"
    } else {
        "audio"
    };
    let offset = if has_mic { 1 } else { 0 };
    let mut rows = match &spans {
        Some(spans) => {
            project.voice_files.push(spans_file(&dir, primary_src, spans)?);
            crate::separation::rows(&dir, primary_src, &words, spans, offset)?
        }
        None => {
            let mut rows = group_words_with_speakers(&words, primary_src, None, offset);
            rows.iter_mut().for_each(|r| r.needs_review = true);
            rows
        }
    };

    if !mic_rows.is_empty() {
        rows.extend(mic_rows);
    } else if dir.join("mic.words.json").exists() {
        let mw: Vec<WordTiming> =
            serde_json::from_str(&std::fs::read_to_string(dir.join("mic.words.json"))?)?;
        rows.extend(group_words_with_speakers(&mw, "mic", None, 0));
    } else if let Some(source) = legacy_mic.as_deref() {
        let raw: Vec<(f64, f64, String)> =
            serde_json::from_str(&std::fs::read_to_string(dir.join(format!("{source}.words.json")))?)?;
        let mw: Vec<WordTiming> = raw
            .into_iter()
            .map(|(s, e, text)| WordTiming {
                start: s,
                end: e,
                text,
                probability: None,
            })
            .collect();
        rows.extend(group_words_with_speakers(&mw, source, None, 0));
    }

    rows.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));

    let mut unique_keys: Vec<usize> = rows.iter().map(|r| r.speaker).collect();
    unique_keys.sort_unstable();
    unique_keys.dedup();
    // A silent microphone still owns its name slot on subsequent regroupings.
    if (has_mic || unique_keys.is_empty()) && !unique_keys.contains(&0) {
        unique_keys.insert(0, 0);
    }
    for r in &mut rows {
        if let Some(pos) = unique_keys.iter().position(|&k| k == r.speaker) {
            r.speaker = pos;
        }
    }
    let old_names = project.names.clone();
    let call_rows: Vec<TranscriptRow> = rows.iter().filter(|r| !is_mic(&r.source)).cloned().collect();
    let old_rows = project.rows.clone();
    let old = Voices { names: &old_names, old: old_rows.iter().filter(|r| !is_mic(&r.source)).collect() };
    let mics = usize::from(has_mic);
    let same = old.matching(&call_rows, unique_keys.len(), false).iter().skip(mics).all(Option::is_some);
    let mic_untouched = old_rows.iter().all(|r| !is_mic(&r.source) || r.speaker == 0);
    if same && mic_untouched && !old_rows.is_empty() && voices.len() == unique_keys.len() {
        return Ok((project, already_grouped(voices.len())));
    }
    let mut people = old.matching(&call_rows, unique_keys.len(), true);
    if has_mic {
        people[0] = Some(0);
    }
    let mut names: Names = people
        .iter()
        .enumerate()
        .map(|(idx, person)| match person.and_then(|p| old_names.get(p)) {
            Some(name) => name.clone(),
            None if idx == 0 && has_mic => "Me".to_string(),
            None => String::new(),
        })
        .collect();

    project.expected_speakers = if new_speaker_count > 0 {
        new_speaker_count
    } else {
        names.len()
    };
    names.stay(&people, &old_names);
    project.names = names;
    project.rows = rows;
    let report = regroup_report(&old_rows, &old_names, &project, &people, |s| if is_mic(s) { "mic".into() } else { "audio".into() });

    let msg = if new_speaker_count > project.names.len() {
        format!(
            "Found {}, not {new_speaker_count}. The others spoke too little to tell apart.",
            count(project.names.len(), "distinct voice")
        )
    } else {
        format!(
            "Rebuilt voice groups: {} across {}.",
            count(project.names.len(), "speaker"),
            count(project.rows.len(), "line")
        )
    };
    Ok((project, msg + &report))
}

#[test]
fn canceled_recording_keeps_its_source_for_retry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("recording.wav");
    let settings = AppSettings::default();
    let job = TranscriptionJobRecord::new("test".into(), path.to_string_lossy().into_owned(), &settings);
    let worker = WorkerHandle::spawn();
    let id = job.id.clone();
    worker.cmd_tx.send(WorkerCommand::TranscribeRecordedAudio {
        job, settings, samples: vec![0.0; 16000 * 30],
    })?;
    worker.cmd_tx.send(WorkerCommand::CancelJob(id.clone()))?;
    let event = worker.evt_rx.recv_timeout(std::time::Duration::from_secs(10))?;
    assert!(matches!(event, WorkerEvent::JobFailed { ref job_id, canceled: true, .. } if job_id == &id), "{event:?}");
    assert_eq!(crate::audio::decode_wav_to_16k_mono(&path)?.len(), 16000 * 30);
    Ok(())
}

/// Jobs run in the order they were sent. A recording is saved first, on its own thread.
#[test]
fn a_recording_keeps_its_place_in_the_queue() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let settings = AppSettings::default();
    let worker = WorkerHandle::spawn();
    let job = |name: &str| TranscriptionJobRecord::new("t".into(), dir.path().join(name).to_string_lossy().into_owned(), &settings);
    let (mut first, second) = (job("rec.wav"), job("missing.wav"));
    first.audio_tracks.clear();
    let id = first.id.clone();
    worker.cmd_tx.send(WorkerCommand::TranscribeRecordedAudio { job: first, settings: settings.clone(), samples: vec![0.1; 16_000 * 600] })?;
    worker.cmd_tx.send(WorkerCommand::RunJob { job: second, settings: settings.clone(), auto_export: None })?;
    let done = worker.evt_rx.recv_timeout(std::time::Duration::from_secs(60))?;
    assert!(matches!(&done, WorkerEvent::JobFailed { job_id, .. } if *job_id == id), "the later job ran first: {done:?}");
    Ok(())
}

/// README: Verbatim starts with the file's default audio track.
#[test]
fn a_watched_video_uses_its_default_track() {
    let Some(ffmpeg) = crate::audio::find_ffmpeg("") else {
        eprintln!("skipped: FFmpeg is not installed");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("two.mkv");
    let ok = std::process::Command::new(ffmpeg).args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", "anullsrc=d=1", "-f", "lavfi", "-i", "sine=d=1",
        "-map", "0:a", "-map", "1:a", "-c:a", "flac", "-disposition:a:0", "0", "-disposition:a:1", "default"]).arg(&p).status().unwrap();
    assert!(ok.success());
    let tracks = crate::audio::probe_audio_tracks(&p, "");
    let default = crate::audio::default_track_selection(&tracks).unwrap();
    // What a watched file becomes.
    let worker = WorkerHandle::spawn();
    let recording = Recording::of(&p).unwrap();
    worker.prepare_watched(p, recording, AppSettings::default());
    let event = worker.evt_rx.recv_timeout(std::time::Duration::from_secs(20)).unwrap();
    assert!(matches!(&event, WorkerEvent::WatchedJobReady { job, .. } if job.audio_tracks == [default] && job.title == "two"), "{tracks:?} {event:?}");
}

#[test]
fn stopping_a_waiting_or_running_job_and_retrying_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("call.wav");
    write_wav_16k(&source, &[0.0; 16_000])?;
    let mut settings = AppSettings::default();
    settings.use_vad_by_default = false;
    settings.default_model_id = "missing-test-model".into();
    let worker = WorkerHandle::spawn();
    let job = |title: &str| TranscriptionJobRecord::new(title.into(), source.to_string_lossy().into_owned(), &settings);
    // The recording takes a moment to save, so the jobs behind it are still waiting.
    let (first, second, third) = (job("first"), job("second"), job("third"));
    let mut recording = first.clone();
    recording.source_path = dir.path().join("rec.wav").to_string_lossy().into_owned();
    worker.cmd_tx.send(WorkerCommand::TranscribeRecordedAudio { job: recording, settings: settings.clone(), samples: vec![0.0; 16_000 * 300] })?;
    for job in [&second, &third] {
        worker.cmd_tx.send(WorkerCommand::RunJob { job: job.clone(), settings: settings.clone(), auto_export: None })?;
    }
    worker.cmd_tx.send(WorkerCommand::CancelJob(first.id.clone()))?;
    worker.cmd_tx.send(WorkerCommand::CancelJob(second.id.clone()))?;
    // Stopping something that is not there is harmless.
    worker.cmd_tx.send(WorkerCommand::CancelJob("unknown".into()))?;
    let mut ended = Vec::new();
    let next = || loop {
        match worker.evt_rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap() {
            WorkerEvent::JobFailed { job_id, canceled, .. } => return (job_id, canceled),
            WorkerEvent::JobProgress { job_id, .. } => assert!(job_id != second.id, "a stopped job ran"),
            other => panic!("{other:?}"),
        }
    };
    for _ in 0..3 {
        ended.push(next());
    }
    assert_eq!(ended, [(first.id.clone(), true), (second.id.clone(), true), (third.id.clone(), false)]);
    // Retry is a new job for the same file with the same choices, and is not stopped too.
    let retry = second.retry();
    assert!(retry.id != second.id && retry.error.is_none() && retry.project_path.is_none());
    assert_eq!((&retry.source_path, &retry.title, &retry.audio_tracks, retry.diarize), (&second.source_path, &second.title, &second.audio_tracks, second.diarize));
    worker.cmd_tx.send(WorkerCommand::RunJob { job: retry.clone(), settings, auto_export: None })?;
    assert_eq!(next(), (retry.id, false));
    assert!(source.is_file());
    Ok(())
}

#[test]
fn failed_job_removes_only_its_partial_output() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("source.wav");
    write_wav_16k(&input, &[0.0; 16000])?;
    let settings = AppSettings::default();
    let mut job = TranscriptionJobRecord::new("test".into(), input.to_string_lossy().into_owned(), &settings);
    job.model_id = "missing-test-model".into();
    job.diarize = false;
    job.use_vad = false;
    let (tx, rx) = crossbeam_channel::unbounded();
    let result = execute_transcription_job(dir.path(), job, &settings, None, Arc::new(AtomicBool::new(false)), &tx);
    assert!(result.is_err());
    assert!(!rx.is_empty());
    assert!(input.is_file());
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

/// A Whisper model in SPEECH_MODELS_DIR, the offered ones first.
#[cfg(test)]
fn installed_whisper() -> String {
    use crate::models::{catalog, is_model_installed, AsrBackend, OFFERED_MODEL_IDS};
    let mut all = catalog();
    all.sort_by_key(|m| OFFERED_MODEL_IDS.iter().position(|id| *id == m.id).unwrap_or(usize::MAX));
    all.into_iter().find(|m| m.backend == Some(AsrBackend::WhisperCpp) && is_model_installed(m)).expect("a Whisper model in SPEECH_MODELS_DIR").id.into()
}

#[test]
#[ignore = "requires installed Whisper model and VERBATIM_TEST_WAV"]
fn watched_job_preserves_project_and_numbers_its_exports() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("source.wav");
    std::fs::copy(std::env::var("VERBATIM_TEST_WAV")?, &input)?;
    let existing = dir.path().join("source.txt");
    std::fs::write(&existing, "manual edits")?;
    let settings = AppSettings::default();
    let mut job = TranscriptionJobRecord::new("test".into(), input.to_string_lossy().into_owned(), &settings);
    job.backend = crate::models::AsrBackend::WhisperCpp;
    job.model_id = installed_whisper();
    job.diarize = false;
    job.use_vad = false;
    let (tx, _rx) = crossbeam_channel::unbounded();
    let config = FolderWatchConfig { enabled: true, ..Default::default() };
    let (finished, path) = execute_transcription_job(
        dir.path(), job, &settings, Some(&config), Arc::new(AtomicBool::new(false)), &tx,
    )?;
    assert_eq!(finished.status, JobStatus::Completed);
    assert_eq!(finished.error, None);
    assert_eq!(std::fs::read_to_string(existing)?, "manual edits");
    for name in ["source (2).txt", "source (2).srt"] {
        assert!(std::fs::metadata(dir.path().join(name))?.len() > 0);
    }
    let project = Project::load(&path)?;
    assert!(!project.rows.is_empty());
    assert!(project.audio_sources.values().all(|p| p.exists()));
    assert_eq!(crate::project::deletion_target(&path, dir.path())?, path.parent().unwrap());
    Ok(())
}

#[test]
#[ignore = "requires installed Whisper and diarization models and VERBATIM_TEST_WAV"]
fn unicode_paths_and_device_name_titles_transcribe_and_reopen() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let folder = dir.path().join("Café – 会議 (1)");
    std::fs::create_dir_all(&folder)?;
    let input = folder.join("con.wav");
    std::fs::copy(std::env::var("VERBATIM_TEST_WAV")?, &input)?;
    let projects = dir.path().join("projects ü");
    std::fs::create_dir_all(&projects)?;
    let settings = AppSettings::default();
    let mut job = TranscriptionJobRecord::new("con".into(), input.to_string_lossy().into_owned(), &settings);
    job.backend = crate::models::AsrBackend::WhisperCpp;
    job.model_id = installed_whisper();
    job.diarize = true;
    let (tx, _rx) = crossbeam_channel::unbounded();
    let (finished, path) = execute_transcription_job(
        &projects, job, &settings, None, Arc::new(AtomicBool::new(false)), &tx,
    )?;
    assert_eq!(finished.status, JobStatus::Completed);
    assert_eq!(path.file_name().unwrap(), "con_.verbatim.json");
    let project = Project::load(&path)?;
    assert!(!project.rows.is_empty() && project.names.len() >= 1);
    assert!(project.audio_sources.values().all(|p| p.exists()));
    assert_eq!(crate::project::deletion_target(&path, &projects)?, path.parent().unwrap());
    Ok(())
}

/// Learned from one transcription, named in the next, unless Settings says otherwise.
#[test]
#[ignore = "needs SPEECH_MODELS_DIR with the default model and speaker identification, an empty VERBATIM_DATA_DIR, and two recordings of the same two people, VERBATIM_TEST_WAV and VERBATIM_TEST_WAV2"]
fn known_voices_get_their_names_in_the_next_transcription() -> Result<()> {
    let projects = tempfile::tempdir()?;
    let run = |wav: &str, settings: &AppSettings| -> Result<(String, Project)> {
        let mut job = TranscriptionJobRecord::new("call".into(), std::env::var(wav)?, settings);
        job.diarize = true;
        let (tx, _rx) = crossbeam_channel::unbounded();
        let (done, path) = execute_transcription_job(projects.path(), job, settings, None, Default::default(), &tx)?;
        Ok((done.stage, Project::load(&path)?))
    };
    let on = AppSettings { cpu_threads: 4, ..Default::default() };
    let (first_call, next_call) = ("VERBATIM_TEST_WAV", "VERBATIM_TEST_WAV2");
    let (stage, first) = run(first_call, &on)?;
    assert_eq!((stage.as_str(), &first.names[..]), ("Completed", &[String::new(), String::new()][..]), "nobody is known yet");
    let mut known = voices::Voices::new();
    let mut embed = voices::encoder(4, false)?;
    for (voice, name) in ["Ann", "Bo"].into_iter().enumerate() {
        known.learn(name.into(), voices::enroll(&first, voice, &mut embed)?);
    }
    let list = crate::spec::spec().shared_data_dir().join(voices::FILE);
    crate::own_file::save(&list, &known)?;
    let (stage, second) = run(next_call, &on)?;
    assert_eq!((stage.as_str(), &second.names[..]), ("Completed · 2 voices recognized", &["Ann".to_string(), "Bo".into()][..]));
    assert!((0..2).all(|v| second.recognized_in(v).is_some_and(|r| r.before.is_empty())));
    let (_, off) = run(next_call, &AppSettings { name_known_voices: false, ..on.clone() })?;
    assert!(second.compared && !off.compared && off.recognized.is_empty() && off.names.iter().all(String::is_empty));
    // A list that can't be read costs no transcript.
    std::fs::write(&list, "{")?;
    let (stage, damaged) = run(next_call, &on)?;
    assert!(stage == "Completed" && !damaged.rows.is_empty());
    Ok(())
}

#[test]
fn regroup_keeps_reviewed_mic_lines_and_silent_mic_name_slot() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = DiarizeCache {
        num_chunks: 0, num_frames: 0, num_local_speakers: 0,
        window_size: 0, window_shift: 0, receptive_field_size: 0,
        receptive_field_shift: 1, sample_rate: 16000, audio_len: 32000,
        has_last_chunk: false, labels_flat: vec![], speakers_per_frame: vec![],
        chunk_speaker_pairs: vec![], embeddings: vec![], model: speech_core::profiles::VOICE_MODEL.into(),
    };
    std::fs::write(dir.path().join("diarize_cache.json"), serde_json::to_vec(&cache)?)?;
    let mut p = Project::new_empty("test".into());
    p.path = Some(dir.path().join("test.verbatim.json"));
    p.names = vec!["Mic label".into(), "Call label".into()].into();
    for (speaker, source) in ["mic", "audio"].iter().enumerate() {
        p.audio_sources.insert(source.to_string(), dir.path().join(format!("{source}.wav")));
        p.rows.push(TranscriptRow {
            start: speaker as f64, end: speaker as f64 + 0.5,
            text: format!("reviewed {source}"), source: source.to_string(),
            speaker, needs_review: true, words: vec![],
        });
    }
    let (mut result, _) = execute_recluster(p, 2, 1, false)?;
    assert_eq!(result.rows.len(), 2);
    assert_eq!(result.rows[0].text, "reviewed mic");
    assert!(result.rows[0].needs_review);
    assert_eq!(result.speaker_label(result.rows[1].speaker), "Call label");
    result.rows.remove(0);
    for _ in 0..2 {
        (result, _) = execute_recluster(result, 2, 1, false)?;
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.speaker_label(result.rows[0].speaker), "Call label");
        assert_eq!(result.speaker_label(0), "Mic label");
    }
    Ok(())
}

#[test]
fn a_crashing_job_fails_alone_and_the_lane_keeps_going() {
    let lane = job_lane();
    let (tx, rx) = std::sync::mpsc::channel();
    let first = tx.clone();
    lane.send(Box::new(move || {
        let r: Result<()> = guarded(|| panic!("engine bug"));
        let _ = first.send(r.unwrap_err().to_string());
    }))
    .unwrap();
    lane.send(Box::new(|| panic!("unguarded"))).unwrap();
    lane.send(Box::new(move || {
        let _ = tx.send("next job ran".to_string());
    }))
    .unwrap();
    let wait = || rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    assert!(wait().contains("crashed"));
    assert_eq!(wait(), "next job ran");
}

#[test]
#[ignore = "requires installed Whisper, VAD and diarization models"]
fn tiny_and_silent_recordings_finish_cleanly() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let settings = AppSettings::default();
    for (name, samples) in [
        ("tiny", (0..4800).map(|n| (n as f32 * 0.05).sin() * 0.3).collect::<Vec<f32>>()),
        ("silent", vec![0.0; 16000 * 5]),
        ("empty", Vec::new()),
    ] {
        let input = dir.path().join(format!("{name}.wav"));
        write_wav_16k(&input, &samples)?;
        for (diarize, vad) in [(true, true), (false, false), (false, true), (true, false)] {
            let mut job = TranscriptionJobRecord::new(name.into(), input.to_string_lossy().into_owned(), &settings);
            job.backend = crate::models::AsrBackend::WhisperCpp;
            job.model_id = installed_whisper();
            job.diarize = diarize;
            job.use_vad = vad;
            let (tx, _rx) = crossbeam_channel::unbounded();
            let result = guarded(|| execute_transcription_job(
                dir.path(), job, &settings, None, Arc::new(AtomicBool::new(false)), &tx,
            ));
            let label = format!("{name} diarize={diarize} vad={vad}");
            if name == "empty" {
                assert!(result.unwrap_err().to_string().contains("empty"), "{label}");
                continue;
            }
            let (finished, path) = result.map_err(|e| anyhow!("{label}: {e:#}"))?;
            let p = Project::load(&path)?;
            eprintln!("{label}: {:?} {:?}", finished.stage, p.rows.iter().map(|r| (&r.text, r.needs_review)).collect::<Vec<_>>());
            if name == "silent" && vad {
                assert!(p.rows.is_empty(), "{label}");
                assert_eq!(finished.stage, "Completed · no speech found");
            }
            if name == "silent" && diarize && !vad {
                assert!(p.rows.iter().all(|r| r.needs_review), "{label}");
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "needs the speaker models in SPEECH_MODELS_DIR"]
fn regrouping_a_silent_recording_keeps_its_lines_for_review() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let wav = dir.path().join("audio.wav");
    write_wav_16k(&wav, &vec![0.0; 16_000 * 3])?;
    let words = vec![WordTiming { start: 0.5, end: 1.0, text: "hello".into(), probability: None }];
    std::fs::write(dir.path().join("audio.words.json"), serde_json::to_vec(&words)?)?;
    let mut project = Project::new_empty("silent".into());
    project.path = Some(dir.path().join("silent.verbatim.json"));
    project.audio_sources.insert("audio".into(), wav);
    project.rows.push(TranscriptRow {
        start: 0.5,
        end: 1.0,
        text: "hello".into(),
        speaker: 0,
        source: "audio".into(),
        needs_review: true,
        words,
    });
    let (updated, _message) = execute_recluster(project, 2, 2, false)?;
    assert_eq!(updated.rows.len(), 1);
    assert_eq!(updated.rows[0].text.trim(), "hello");
    assert!(updated.rows[0].needs_review);
    Ok(())
}

#[test]
#[ignore = "requires installed Parakeet TDT, Silero VAD, Nemotron 3 / Pyannote and VERBATIM_TEST_WAV"]
fn default_parakeet_and_nemotron_end_to_end() -> Result<()> {
    let wav = std::env::var("VERBATIM_TEST_WAV")?;
    let dir = tempfile::tempdir()?;
    let settings = AppSettings::default();
    assert_eq!(settings.default_backend, crate::models::AsrBackend::ParakeetOnnx);
    assert_eq!(settings.default_model_id, "parakeet-tdt-0.6b-v2");

    let mut job = TranscriptionJobRecord::new("default_e2e".into(), wav, &settings);
    job.diarize = true;
    job.speaker_count = 0;
    let (tx, _rx) = crossbeam_channel::unbounded();
    let (finished, path) = execute_transcription_job(
        dir.path(),
        job,
        &settings,
        None,
        Arc::new(AtomicBool::new(false)),
        &tx,
    )?;
    assert_eq!(finished.status, JobStatus::Completed);
    let loaded = Project::load(&path)?;
    assert!(!loaded.rows.is_empty(), "Parakeet + Nemotron produced no rows");
    assert!(
        loaded.rows.iter().all(|r| !r.words.is_empty()),
        "Every Parakeet row should carry word timestamps"
    );

    // Verify regrouping a Nemotron-diarized project to an explicit count works cleanly.
    let (regrouped, _msg) = execute_recluster(loaded, 2, settings.cpu_threads, settings.use_gpu)?;
    assert!(!regrouped.rows.is_empty(), "Regrouping dropped all rows");
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// Replaces the number of tracks at once that free GPU memory would give.
    static AT_ONCE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// `VERBATIM_TEST_WAV` needs two audio tracks. Set `SPEECH_MODELS_DIR` to the installed models.
#[test]
#[ignore = "requires an NVIDIA GPU with 10 GB, the GPU pack, installed models and VERBATIM_TEST_WAV"]
fn two_tracks_at_once_are_faster_and_change_nothing() -> Result<()> {
    use speech_core::models::gpu_pack;
    let dir = tempfile::tempdir()?;
    let settings = AppSettings::default();
    gpu_pack::activate()?;
    gpu_pack::detect_nvidia_gpu();
    let free = gpu_pack::free_memory_mb();
    let run = |at_once: usize| -> Result<(Project, f64)> {
        AT_ONCE.set(Some(at_once));
        let mut job = TranscriptionJobRecord::new("two tracks".into(), std::env::var("VERBATIM_TEST_WAV")?, &settings);
        job.diarize = true;
        job.audio_tracks = vec![1];
        job.mic_track = Some(0);
        let (tx, _rx) = crossbeam_channel::unbounded();
        let running = AtomicBool::new(true);
        let started = std::time::Instant::now();
        let (done, seconds, lowest) = std::thread::scope(|s| {
            let lowest = s.spawn(|| {
                let mut lowest = u64::MAX;
                while running.load(Ordering::Relaxed) {
                    lowest = lowest.min(gpu_pack::free_memory_mb());
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                lowest
            });
            let done = execute_transcription_job(dir.path(), job, &settings, None, Default::default(), &tx);
            let seconds = started.elapsed().as_secs_f64();
            running.store(false, Ordering::Relaxed);
            (done, seconds, lowest.join().unwrap())
        });
        eprintln!("{at_once} at a time: {seconds:.1}s, took {} of {free} MB free on the GPU", free.saturating_sub(lowest));
        Ok((Project::load(&done?.1)?, seconds))
    };
    // The first run also loads the models and CUDA.
    let (warm_up, _) = run(1)?;
    let (one, slow) = run(1)?;
    let (two, fast) = run(2)?;
    eprintln!("{:?} s of audio", one.duration_secs);
    eprintln!("{:?} recorded {:?}", speech_core::compute::backends_used().into_iter().collect::<std::collections::BTreeSet<_>>(), one.recorded);
    let texts = |p: &Project| p.rows.iter().map(|r| (r.source.clone(), r.speaker, r.text.clone())).collect::<Vec<_>>();
    let same = texts(&one).iter().zip(&texts(&two)).filter(|(a, b)| a == b).count();
    let same_twice = texts(&one).iter().zip(&texts(&warm_up)).filter(|(a, b)| a == b).count();
    eprintln!("{} lines, {} the same when repeated, {} the same two at a time, names {:?}", one.rows.len(), same_twice, same, two.names);
    let total = |p: &Project| p.speech().iter().map(|s| s.end - s.start).sum::<f64>();
    let lines = one.rows.iter().map(|r| r.end - r.start).sum::<f64>();
    eprintln!("speech {:.1}s and {:.1}s, lines {lines:.1}s", total(&one), total(&two));
    assert_eq!((one.rows.len(), &one.names), (two.rows.len(), &two.names));
    assert!(same as f64 >= one.rows.len() as f64 * 0.99);
    assert!(fast < slow);
    Ok(())
}

/// Two voices, half a second of speech each, as `diarize_audio` would cache them.
#[cfg(test)]
fn two_voice_cache() -> DiarizeCache {
    let mut cache = DiarizeCache {
        num_chunks: 10, num_frames: 10, num_local_speakers: 1,
        window_size: 100, window_shift: 100, receptive_field_size: 10,
        receptive_field_shift: 10, sample_rate: 100, audio_len: 1000,
        has_last_chunk: false, labels_flat: vec![1; 100],
        speakers_per_frame: vec![1; 100],
        chunk_speaker_pairs: (0..10).map(|i| (i, 0)).collect(),
        embeddings: vec![vec![1.0, 0.0]; 5],
        model: speech_core::profiles::VOICE_MODEL.into(),
    };
    cache.embeddings.extend(vec![vec![0.0, 1.0]; 5]);
    cache
}

#[cfg(test)]
fn saved_call(dir: &Path, words: &[(f64, &str)]) -> Result<Project> {
    let words: Vec<WordTiming> = words.iter()
        .map(|&(start, text)| WordTiming { start, end: start + 0.2, text: text.into(), probability: None })
        .collect();
    std::fs::write(dir.join("audio.words.json"), serde_json::to_vec(&words)?)?;
    let mut project = Project::new_empty("call".into());
    project.path = Some(dir.join("call.verbatim.json"));
    project.audio_sources.insert("audio".into(), dir.join("audio.wav"));
    Ok(project)
}

/// Automatic speaker detection has no reusable embeddings. Its empty cache once made
/// every later Change Count return a single voice.
#[test]
fn an_empty_or_damaged_voice_cache_is_never_reused() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = saved_call(dir.path(), &[(1.0, "hello"), (8.0, "there")])?;
    let cache_file = dir.path().join("diarize_cache.json");
    let good = two_voice_cache();
    std::fs::write(&cache_file, serde_json::to_vec(&good)?)?;
    let (regrouped, _) = execute_recluster(project.clone(), 2, 1, false)?;
    assert_eq!(regrouped.names.len(), 2);

    let mut empty = good.clone();
    empty.embeddings.clear();
    empty.chunk_speaker_pairs.clear();
    let full = serde_json::to_vec(&good)?;
    for bytes in [serde_json::to_vec(&empty)?, full[..full.len() / 2].to_vec()] {
        std::fs::write(&cache_file, bytes)?;
        // The recording is missing here, so a rebuild must ask for it, not guess one voice.
        let error = execute_recluster(project.clone(), 2, 1, false).expect_err("reused an unusable cache");
        assert!(error.to_string().contains("audio"), "{error}");
    }
    Ok(())
}

/// A crash while regrouping must still answer, or Change Count and updates stay blocked.
#[test]
fn regrouping_always_reports_back() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = saved_call(dir.path(), &[(1.0, "hello")])?;
    let mut cache = two_voice_cache();
    cache.labels_flat.clear();
    std::fs::write(dir.path().join("diarize_cache.json"), serde_json::to_vec(&cache)?)?;
    let worker = WorkerHandle::spawn();
    worker.cmd_tx.send(WorkerCommand::ReclusterProject { project, new_speaker_count: 2, threads: 1, gpu: false })?;
    let event = worker.evt_rx.recv_timeout(std::time::Duration::from_secs(5))?;
    assert!(matches!(event, WorkerEvent::ReclusterFailed { .. }), "{event:?}");
    Ok(())
}

#[test]
fn regrouping_a_call_without_words_keeps_one_voice_slot() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = saved_call(dir.path(), &[])?;
    std::fs::write(dir.path().join("diarize_cache.json"), serde_json::to_vec(&two_voice_cache())?)?;
    let (regrouped, _) = execute_recluster(project, 2, 1, false)?;
    assert_eq!(regrouped.names.len(), 1);
    Ok(())
}

/// Mic lines moved to another voice in Review came back as a second voice with the mic's name.
#[test]
fn regrouping_tracks_keeps_the_mic_as_one_voice() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("track_2.words.json"), "[]")?;
    let mut project = Project::new_empty("call".into());
    project.path = Some(dir.path().join("call.verbatim.json"));
    project.names = vec!["Ann".into(), "Bo".into(), "Cy".into()].into();
    for source in ["mic", "track_2"] {
        project.audio_sources.insert(source.into(), dir.path().join(format!("{source}.wav")));
    }
    for (i, speaker) in [0, 2, 0].into_iter().enumerate() {
        project.rows.push(TranscriptRow {
            start: i as f64, end: i as f64 + 0.5, text: "hi".into(), speaker,
            source: "mic".into(), needs_review: false, words: Vec::new(),
        });
    }
    let (regrouped, _) = execute_recluster(project, 0, 1, false)?;
    assert_eq!(regrouped.names, ["Ann", "Track 2"]);
    assert!(regrouped.rows.iter().all(|r| r.speaker == 0));
    Ok(())
}

/// One line moved to someone from another track made that track's voice take their name.
#[test]
fn regrouping_tracks_keeps_names_when_a_line_was_reassigned() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut project = Project::new_empty("call".into());
    project.path = Some(dir.path().join("call.verbatim.json"));
    project.names = vec!["Me".into(), "Alice".into(), "Bob".into()].into();
    let row = |start: f64, speaker, source: &str| TranscriptRow {
        start, end: start + 0.5, text: "hi".into(), speaker, source: source.into(), needs_review: false, words: Vec::new(),
    };
    for (i, source) in ["mic", "track_1", "track_2"].into_iter().enumerate() {
        let words: Vec<_> = (0..3).map(|n| WordTiming { start: n as f64 * 3.0, end: n as f64 * 3.0 + 0.5, text: "hi".into(), probability: None }).collect();
        std::fs::write(dir.path().join(format!("{source}.words.json")), serde_json::to_vec(&words)?)?;
        project.audio_sources.insert(source.into(), dir.path().join(format!("{source}.wav")));
        project.rows.extend(words.iter().map(|w| row(w.start, i, source)));
    }
    for (line, wrong) in [(3, 0), (3, 2), (6, 0), (6, 1)] {
        let mut edited = project.clone();
        edited.rows[line].speaker = wrong;
        let (regrouped, _) = execute_recluster(edited, 1, 1, false)?;
        assert_eq!(regrouped.names, ["Me", "Alice", "Bob"], "line {line} moved to {wrong}");
    }
    // Quiet tracks: one moved line is as many as the person's own.
    for (kept, line, wrong) in [([3, 3, 1], 3, 2), ([3, 1, 3], 0, 1), ([1, 3, 1], 1, 2)] {
        let mut quiet = project.clone();
        quiet.rows = (0..3).flat_map(|track| project.rows[track * 3..track * 3 + kept[track]].to_vec()).collect();
        quiet.rows[line].speaker = wrong;
        let (regrouped, _) = execute_recluster(quiet, 1, 1, false)?;
        assert_eq!(regrouped.names, ["Me", "Alice", "Bob"], "{kept:?}");
    }
    // Track 1 had Ann and Bo, track 2 a second Ann, and the two Anns were merged.
    let mut merged = project.clone();
    merged.audio_sources.remove("mic");
    merged.rows.retain(|r| r.source != "mic");
    merged.names = vec!["Ann".into(), "Bo".into()].into();
    for (row, speaker) in merged.rows.iter_mut().zip([0, 0, 1, 0, 0, 0]) {
        row.speaker = speaker;
    }
    let (regrouped, _) = execute_recluster(merged, 1, 1, false)?;
    assert_eq!(regrouped.names[1], "Ann");
    // Three people share the first track equally, so nobody can be sure who its one voice is.
    let mut two = project.clone();
    two.names.insert(2, "Ann".into());
    for row in &mut two.rows {
        if row.speaker == 2 {
            row.speaker = 3;
        }
    }
    two.rows.truncate(7);
    two.rows[4].speaker = 2;
    two.rows[5].speaker = 3;
    let (regrouped, message) = execute_recluster(two, 1, 1, false)?;
    assert_eq!(regrouped.names, ["Me", "Track 1", "Bob"]);
    assert!(message.contains("which voice is Alice or Ann"), "{message}");
    Ok(())
}

#[cfg(test)]
mod names_after_regrouping {
    use super::*;

    fn row(start: f64, speaker: usize, text: &str, source: &str) -> TranscriptRow {
        TranscriptRow { start, end: start + 0.2, text: text.into(), speaker, source: source.into(), needs_review: false, words: vec![] }
    }
    fn who(p: &Project, text: &str) -> String {
        p.speaker_label(p.rows.iter().find(|r| r.text == text).unwrap().speaker)
    }
    /// A call whose first five seconds are one voice and the next five another.
    fn call(dir: &Path, names: &[&str], lines: &[(f64, usize, &str)]) -> Result<Project> {
        let mut p = saved_call(dir, &lines.iter().map(|l| (l.0, l.2)).collect::<Vec<_>>())?;
        std::fs::write(dir.join("diarize_cache.json"), serde_json::to_vec(&two_voice_cache())?)?;
        p.names = names.iter().map(|n| n.to_string()).collect();
        p.rows = lines.iter().map(|&(start, speaker, text)| row(start, speaker, text, "audio")).collect();
        for r in &mut p.rows {
            r.words = vec![WordTiming { start: r.start, end: r.end, text: r.text.clone(), probability: None }];
        }
        Ok(p)
    }

    /// The usual reason for Change Count: one person was split in two. "hello" and "again" are
    /// one voice in the cache, "there" is the other.
    #[test]
    fn a_lower_count_keeps_names_with_their_people() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = saved_call(dir.path(), &[(1.0, "hello"), (3.0, "again"), (8.0, "there")])?;
        std::fs::write(dir.path().join("diarize_cache.json"), serde_json::to_vec(&two_voice_cache())?)?;
        p.names = vec!["Ann".into(), "Ann".into(), "Bob".into()].into();
        p.rows = vec![row(1.0, 0, "hello", "audio"), row(3.0, 1, "again", "audio"), row(8.0, 2, "there", "audio")];
        let (p, _) = execute_recluster(p, 2, 1, false)?;
        assert_eq!((who(&p, "hello").as_str(), who(&p, "there").as_str()), ("Ann", "Bob"));
        Ok(())
    }

    /// Automatic detection numbers voices in another order than Change Count does.
    #[test]
    fn the_same_count_keeps_names_with_their_people() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = saved_call(dir.path(), &[(1.0, "hello"), (8.0, "there")])?;
        std::fs::write(dir.path().join("diarize_cache.json"), serde_json::to_vec(&two_voice_cache())?)?;
        p.names = vec!["Bob".into(), "Ann".into()].into();
        p.rows = vec![row(1.0, 1, "hello", "audio"), row(8.0, 0, "there", "audio")];
        let (p, _) = execute_recluster(p, 2, 1, false)?;
        assert_eq!((who(&p, "hello").as_str(), who(&p, "there").as_str()), ("Ann", "Bob"));
        Ok(())
    }

    #[test]
    fn names_stay_with_their_people_inside_a_track() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = saved_call(dir.path(), &[(1.0, "hello"), (8.0, "there")])?;
        std::fs::rename(dir.path().join("audio.words.json"), dir.path().join("track_1.words.json"))?;
        std::fs::write(dir.path().join("track_1.diarize_cache.json"), serde_json::to_vec(&two_voice_cache())?)?;
        p.audio_sources = [("track_1".to_string(), dir.path().join("track_1.wav"))].into();
        p.names = vec!["Bob".into(), "Ann".into()].into();
        p.rows = vec![row(1.0, 1, "hello", "track_1"), row(8.0, 0, "there", "track_1")];
        let (mut p, _) = execute_recluster(p, 2, 1, false)?;
        assert_eq!((who(&p, "hello").as_str(), who(&p, "there").as_str()), ("Ann", "Bob"));
        // The same with a real change, from three voices to two.
        p.names.push(String::new());
        p.rows.push(row(8.3, 2, "yes", "track_1"));
        let (p, _) = execute_recluster(p, 2, 1, false)?;
        assert_eq!((p.names.len(), who(&p, "hello").as_str(), who(&p, "there").as_str()), (2, "Ann", "Bob"));
        Ok(())
    }

    /// The same count, asked for or found, leaves every correction alone.
    #[test]
    fn the_same_count_changes_nothing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = call(dir.path(), &["Bob", "Ann"], &[(1.0, 1, "hello"), (3.0, 1, "again"), (8.0, 0, "there"), (9.0, 0, "bye")])?;
        p.rows[1].speaker = 0;
        p.rows[2].text = "edited".into();
        p.rows[2].words.clear();
        // Three were asked for before, but only two found.
        for count in [2, 3] {
            p.expected_speakers = count;
            let (same, message) = execute_recluster(p.clone(), count, 1, false)?;
            assert!(same.revision()? == p.revision()?, "{count}: {message}");
            assert!(message.contains("2 voices. Nothing changed"), "{message}");
        }
        Ok(())
    }

    #[test]
    fn a_name_nobody_can_be_sure_of_is_left_out_and_reported() -> Result<()> {
        let dir = tempfile::tempdir()?;
        // Equal shares: the one voice could be either.
        let p = call(dir.path(), &["Bob", "Ann"], &[(1.0, 1, "hello"), (8.0, 0, "there")])?;
        let (one, message) = execute_recluster(p, 1, 1, false)?;
        assert_eq!(one.names, [""]);
        assert!(message.contains("which voice is Bob or Ann"), "{message}");
        assert!(message.contains("2 lines changed speaker"), "{message}");
        // Ann says nearly everything.
        let p = call(dir.path(), &["Bob", "Ann"], &[(1.0, 1, "hello"), (2.0, 1, "my"), (3.0, 1, "friend"), (8.0, 0, "there")])?;
        let (one, message) = execute_recluster(p, 1, 1, false)?;
        assert_eq!(one.names, ["Ann"]);
        assert!(message.contains("which voice is Bob,") && message.contains("1 line changed speaker"), "{message}");
        Ok(())
    }

    #[test]
    fn replaced_corrections_are_reported() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let lines = [(0.5, 0, "one"), (1.0, 0, "two"), (1.5, 0, "too"), (2.0, 0, "to"), (2.5, 1, "three"), (3.0, 1, "tree"),
            (6.0, 2, "four"), (7.0, 2, "five"), (8.0, 2, "six")];
        let p = call(dir.path(), &["Ann", "", "Bob"], &lines)?;
        let (quiet, message) = execute_recluster(p.clone(), 2, 1, false)?;
        assert_eq!(quiet.names, ["Ann", "Bob"]);
        assert!(message.contains("2 lines changed speaker") && !message.contains("edited") && !message.contains("deleted"), "{message}");
        let mut fixed = p;
        fixed.rows[4].speaker = 2;
        fixed.rows[6].text = "for".into();
        fixed.rows[6].words.clear();
        fixed.rows.remove(7);
        let (back, message) = execute_recluster(fixed, 2, 1, false)?;
        assert_eq!(back.names, ["Ann", "Bob"]);
        let text: Vec<_> = back.rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(text.join(" "), "one two too to three tree four five six");
        for part in ["2 lines changed speaker", "1 line you edited", "Lines you deleted are back"] {
            assert!(message.contains(part), "{message}");
        }
        Ok(())
    }
}

#[test]
fn regrouping_tracks_replaces_only_default_track_names() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut project = Project::new_empty("call".into());
    project.path = Some(dir.path().join("call.verbatim.json"));
    for (speaker, source) in ["track_1", "track_10"].into_iter().enumerate() {
        std::fs::write(dir.path().join(format!("{source}.words.json")), r#"[{"start":0.0,"end":0.5,"text":"hi"}]"#)?;
        project.audio_sources.insert(source.into(), dir.path().join(format!("{source}.wav")));
        project.rows.push(TranscriptRow {
            start: 0.0, end: 0.5, text: "hi".into(), speaker, source: source.into(), needs_review: false, words: Vec::new(),
        });
    }
    for (names, expected) in [
        (["Track 1 Host", "Track 1"], ["Track 1 Host", "Track 1"]),
        (["Track 1 · Voice 2", "Track 10"], ["Track 1", "Track 10"]),
    ] {
        project.names = names.map(String::from).into();
        let (regrouped, _) = execute_recluster(project.clone(), 1, 1, false)?;
        assert_eq!(regrouped.names, expected);
    }
    Ok(())
}

/// Set `VERBATIM_DATA_DIR` to a folder with `models` and at least one usable pack in `wordpacks`.
#[test]
#[ignore = "requires VERBATIM_DATA_DIR with installed Parakeet, speaker models and a word pack, and VERBATIM_TEST_WAV"]
fn word_packs_reach_the_saved_transcript() -> Result<()> {
    crate::models::data_dir_override().ok_or_else(|| anyhow!("Set VERBATIM_DATA_DIR"))?;
    speech_core::models::set_models_dir(crate::models::app_data_dir().join("models"));
    let settings = AppSettings {
        word_packs: crate::wordpacks::list().into_iter().map(|p| p.id).chain(["gone".to_string()]).collect(),
        ..Default::default()
    };
    let dir = tempfile::tempdir()?;
    let mut job = TranscriptionJobRecord::new("packs".into(), std::env::var("VERBATIM_TEST_WAV")?, &settings);
    // Speaker rows are rebuilt from single words, so this also covers merged ones.
    job.diarize = true;
    let (tx, _rx) = crossbeam_channel::unbounded();
    let (job, path) = execute_transcription_job(dir.path(), job, &settings, None, Default::default(), &tx)?;
    println!("{} | {:?}", job.stage, job.error);
    // A pack that has gone missing is reported without losing the transcript.
    assert!(job.error.as_deref().is_some_and(|e| e.contains("Word packs skipped") && e.contains("gone")));
    assert!(job.stage.ends_with(" fixed"), "{}", job.stage);
    let log: serde_json::Value = serde_json::from_slice(&std::fs::read(speech_core::pipeline::corrections_path(path.parent().unwrap(), "audio"))?)?;
    let text = Project::load(&path)?.rows.iter().map(|r| r.text.clone()).collect::<Vec<_>>().join(" ");
    // Every spelling that is always replaced is gone from the whole transcript. A "maybe" one can stay elsewhere.
    println!("{text}");
    for fix in log.as_array().unwrap() {
        let heard = fix["heard"].as_str().unwrap().trim_matches(|c: char| !c.is_alphanumeric());
        assert!(fix.get("clue").is_some() || !text.split(|c: char| !c.is_alphanumeric()).any(|w| w == heard), "{heard} is still there");
        println!("{} -> {} {}", fix["heard"], fix["word"], fix["clue"]);
        assert!(text.contains(fix["word"].as_str().unwrap()));
    }
    Ok(())
}

/// Real speech: one person talks from 0 s, the other on a track that starts at 10 s.
#[test]
#[ignore = "needs SPEECH_MODELS_DIR with Parakeet and FFmpeg, and a.wav and b.wav in TI_TTS"]
fn a_late_track_is_answered_after_the_question() -> Result<()> {
    let tts = PathBuf::from(std::env::var("TI_TTS")?);
    let dir = tempfile::tempdir()?;
    let video = dir.path().join("call.mkv");
    let ok = std::process::Command::new(crate::audio::find_ffmpeg("").unwrap()).args(["-nostdin", "-v", "error", "-i"]).arg(tts.join("a.wav"))
        .args(["-itsoffset", "10", "-i"]).arg(tts.join("b.wav")).args(["-map", "0:a", "-map", "1:a", "-c:a", "flac"]).arg(&video).status()?;
    assert!(ok.success());
    let settings = AppSettings { use_gpu: true, cpu_threads: 8, ..Default::default() };
    let mut job = TranscriptionJobRecord::new("call".into(), video.to_string_lossy().into_owned(), &settings);
    job.audio_tracks = vec![0, 1];
    let (tx, _rx) = crossbeam_channel::unbounded();
    let (_, path) = execute_transcription_job(dir.path(), job, &settings, None, Default::default(), &tx)?;
    let p = Project::load(&path)?;
    for r in &p.rows { eprintln!("{:6.2} {:6.2} {}: {}", r.start, r.end, p.speaker_label(r.speaker), r.text); }
    let second = p.rows.iter().find(|r| r.source == "track_2").unwrap();
    assert!(second.start > 9.5, "track 2 is said from 10 s on, Review shows it at {:.1}", second.start);
    Ok(())
}

/// FFmpeg writes a video whose first track has a tone in it. The second and third are empty.
#[test]
#[ignore = "needs SPEECH_MODELS_DIR with Parakeet, and FFmpeg"]
fn an_empty_track_does_not_cost_the_others() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let video = dir.path().join("call.mkv");
    let ok = std::process::Command::new(crate::audio::find_ffmpeg("").unwrap())
        .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", "sine=duration=3", "-f", "lavfi", "-i", "anullsrc=d=3"])
        .args(["-map", "0", "-map", "1", "-map", "1", "-filter:a:1", "atrim=end=0", "-filter:a:2", "atrim=end=0", "-c:a", "flac"])
        .arg(&video)
        .status()?;
    assert!(ok.success());
    let settings = AppSettings::default();
    let run = |at_once: usize, tracks: &[usize]| {
        AT_ONCE.set(Some(at_once));
        let mut job = TranscriptionJobRecord::new("call".into(), video.to_string_lossy().into_owned(), &settings);
        job.audio_tracks = tracks.to_vec();
        let (tx, _rx) = crossbeam_channel::unbounded();
        execute_transcription_job(dir.path(), job, &settings, None, Default::default(), &tx)
    };
    for at_once in [1, 2] {
        let (job, path) = run(at_once, &[0, 1])?;
        assert_eq!(job.error.as_deref(), Some("Transcript saved. Track 2: There is no audio in it"));
        let p = Project::load(&path)?;
        assert_eq!(p.audio_sources.keys().collect::<Vec<_>>(), ["track_1"]);
        assert!((p.duration_secs.unwrap() - 3.0).abs() < 0.1);
        // Nothing to transcribe at all is still an error, in plain words.
        assert!(run(at_once, &[1]).unwrap_err().to_string().starts_with("There is no audio in "));
        assert!(run(at_once, &[1, 2]).unwrap_err().to_string().starts_with("There is no audio in the chosen tracks of "));
    }
    // An empty mic is nobody, so the other track was searched for one voice, and two can still be asked for.
    let mut job = TranscriptionJobRecord::new("call".into(), video.to_string_lossy().into_owned(), &settings);
    (job.audio_tracks, job.mic_track, job.speaker_count, job.diarize) = (vec![0], Some(1), 2, true);
    let (tx, _rx) = crossbeam_channel::unbounded();
    let (_, path) = execute_transcription_job(dir.path(), job, &settings, None, Default::default(), &tx)?;
    assert_eq!(Project::load(&path)?.expected_speakers, 1);
    Ok(())
}

#[cfg(test)]
mod formats_tests;
#[cfg(test)]
mod found;
