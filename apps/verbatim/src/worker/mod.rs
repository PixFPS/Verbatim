use crate::audio::{extract_track_to_wav, write_wav_16k, TARGET_SAMPLE_RATE};
use crate::diarize::{DEFAULT_VOICE_DISTANCE, cluster_from_cache, diarize_audio, one_voice, group_words_with_speakers, DiarizeCache};
use crate::engines::{transcribe_audio, TranscriptionConfig};
use speech_core::pipeline::{process_track, regroup_track, TrackOptions};
use crate::models::download::{download_model, DownloadProgress};
use crate::models::{find_spec, projects_dir};
use crate::project::export::{export_new, ExportFormat, ExportOptions};
use crate::project::{Project, TranscriptRow, WordTiming};
use crate::storage::{AppSettings, FolderWatchConfig, JobStatus, TranscriptionJobRecord};
use anyhow::{anyhow, Result};
use chrono::Utc;
use crossbeam_channel::{Receiver, Sender};
mod watch;
use notify::RecommendedWatcher;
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
    WatchError { generation: u64, error: String },
    FolderWatchFileDetected {
        generation: u64,
        path: PathBuf,
    },
}

pub struct WorkerHandle {
    pub cmd_tx: Sender<WorkerCommand>,
    pub evt_rx: Receiver<WorkerEvent>,
    evt_tx: Sender<WorkerEvent>,
    pub watch_generation: u64,
    watcher: Option<RecommendedWatcher>,
    watched_dir: Option<PathBuf>,
}

impl WorkerHandle {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<WorkerCommand>();
        let (evt_tx, evt_rx) = crossbeam_channel::unbounded::<WorkerEvent>();

        let evt_clone = evt_tx.clone();
        thread::Builder::new()
            .name("verbatim-dispatcher".into())
            .spawn(move || dispatcher_loop(cmd_rx, evt_clone))
            .expect("Failed to spawn worker dispatcher");

        Self {
            cmd_tx,
            evt_rx,
            evt_tx,
            watch_generation: 0,
            watcher: None,
            watched_dir: None,
        }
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

fn dispatcher_loop(cmd_rx: Receiver<WorkerCommand>, evt_tx: Sender<WorkerEvent>) {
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
                                error: e.to_string(),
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
                let _ = lane_tx.send(Box::new(move || {
                    let job_id = job.id.clone();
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
                                error: e.to_string(),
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
                let lane = lane_tx.clone();
                // Save the recording now, not when earlier jobs finish.
                thread::spawn(move || {
                    if let Err(e) = write_wav_16k(Path::new(&job.source_path), &samples) {
                        let _ = evt.send(WorkerEvent::JobFailed {
                            job_id: job_id.clone(),
                            canceled: false,
                            error: e.to_string(),
                        });
                        cancels_ref.lock().remove(&job_id);
                        return;
                    }
                    drop(samples);
                    let _ = lane.send(Box::new(move || {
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
                                error: e.to_string(),
                            });
                        }
                    }
                    cancels_ref.lock().remove(&job_id);
                    }));
                });
            }
            WorkerCommand::ReclusterProject {
                project,
                new_speaker_count,
                threads,
                gpu,
            } => {
                let evt = evt_tx.clone();
                thread::spawn(move || {
                    match guarded(|| execute_recluster(project, new_speaker_count, threads, gpu)) {
                        Ok((updated, msg)) => {
                            let _ = evt.send(WorkerEvent::ReclusterFinished {
                                project: updated,
                                message: msg,
                            });
                        }
                        Err(e) => {
                            let _ = evt.send(WorkerEvent::ReclusterFailed {
                                error: e.to_string(),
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
                        api_profile: settings.api_profiles.get(settings.active_api_profile).cloned(),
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

fn track_plan(job: &TranscriptionJobRecord) -> Result<Vec<(usize, String)>> {
    let mut plan = Vec::new();
    if let Some(i) = job.mic_track {
        plan.push((i, "mic".into()));
    }
    for &i in &job.audio_tracks {
        if plan.iter().any(|(index, _)| *index == i) {
            continue;
        }
        let source = if job.audio_tracks.len() == 1 {
            "audio".to_owned()
        } else {
            format!("track_{}", i + 1)
        };
        plan.push((i, source));
    }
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
    let src = PathBuf::from(&job.source_path);
    if !src.exists() {
        return Err(anyhow!("Source file does not exist: {}", src.display()));
    }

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

    let mut project = Project::new_empty(job.title.clone());
    // append_track creates the first speaker, including the mic when selected.
    project.names.clear();
    let mut duration_secs = 0.0_f64;
    let (vocabulary, pack_problems) = crate::wordpacks::load_vocabulary(&job.word_packs);
    let mut corrected = 0;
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
        word_timestamps: settings.word_timestamps || job.diarize,
        api_profile: settings.api_profiles.get(settings.active_api_profile).cloned(),
    };

    // Decode one selected stream at a time. Never feed audio from another stream
    // to the recognizer or reuse a speaker identity across independent tracks.
    for (position, (index, source)) in tracks.iter().enumerate() {
        let progress = |p: f32, stage: &str| {
            let overall = (position as f32 + p.clamp(0.0, 1.0)) / tracks.len() as f32;
            emit(overall * 0.97, &format!("Track {} · {stage}", index + 1));
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(anyhow!("Canceled"));
        }
        progress(0.0, "Extracting audio…");
        let wav = project_folder.join(format!("{source}.wav"));
        let samples = extract_track_to_wav(&src, *index, &wav, &settings.ffmpeg_override)?;
        anyhow::ensure!(!cancel.load(Ordering::Relaxed), "Canceled");
        duration_secs = duration_secs.max(samples.len() as f64 / TARGET_SAMPLE_RATE as f64);
        project.audio_sources.insert(source.clone(), wav);
        // The speaker count includes the mic, which is its own track.
        let speaker_count = if job.mic_track.is_some() && job.audio_tracks.len() == 1 && job.speaker_count > 1 {
            job.speaker_count - 1
        } else {
            job.speaker_count
        };
        let opts = TrackOptions {
            identify: job.diarize && source != "mic",
            speaker_count,
            separation: job.separation,
            cpu_threads: settings.cpu_threads,
            use_gpu: settings.use_gpu,
        };
        let out = process_track(&samples, &cfg, &opts, &project_folder, source, cancel.clone(), |p, s| {
            progress(0.1 + 0.9 * p, s)
        })?;
        corrected += out.corrected;
        project.model_name = Some(out.model_label);
        if project.language.is_none() || source != "mic" && position == 1 && job.mic_track.is_some() {
            project.language = out.detected_language;
        }
        append_track(&mut project, source, &job.mic_label, out.rows);
    }
    project.rows.sort_by(|a, b| a.start.total_cmp(&b.start));
    // Keep the count the user asked for, so Change Count starts from it.
    project.expected_speakers = if job.diarize && job.speaker_count > 0 && job.audio_tracks.len() <= 1 {
        job.speaker_count
    } else {
        project.names.len().max(1)
    };
    project.duration_secs = Some(duration_secs);
    job.duration_secs = Some(duration_secs);
    let project_path = project_folder.join(format!("{safe_stem}.verbatim.json"));
    anyhow::ensure!(!cancel.load(Ordering::Relaxed), "Canceled");
    project.path = Some(project_path.clone());
    project.save()?;
    let _ = pending.keep();

    // Handle Folder Watch auto-export if triggered by watcher
    let mut export_errors = Vec::new();
    if let Some(fw) = auto_export {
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
        for (enabled, fmt) in formats {
            if enabled {
                let opts = ExportOptions { format: fmt, ..Default::default() };
                let dest = out_dir.join(format!("{stem}.{}", fmt.extension()));
                if let Err(error) = export_new(&project, &dest, &opts) {
                    export_errors.push(format!("{}: {error}", dest.display()));
                }
            }
        }
    }

    job.status = JobStatus::Completed;
    job.progress = 1.0;
    job.stage = if project.rows.is_empty() { "Completed · no speech found".to_string() } else { "Completed".to_string() };
    if corrected > 0 {
        job.stage = format!("Completed · {corrected} {} fixed", if corrected == 1 { "word" } else { "words" });
    }
    let mut warnings = Vec::new();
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
    Ok((job, project_path))
}

/// The track each named voice comes from. A line moved to someone else in Review does not
/// make them a voice of its track, so a name follows the track it covers most of.
fn voice_tracks(rows: &[TranscriptRow], names: usize, tracks: &[String]) -> Vec<Option<usize>> {
    let lines = |track: &str, speaker: Option<usize>| {
        rows.iter().filter(|r| r.source == track && speaker.is_none_or(|s| r.speaker == s)).count()
    };
    // One voice per track: names are listed in track order. After merging voices that is not
    // so, which shows as someone with lines only on other tracks.
    let in_order = |s: usize| lines(&tracks[s], Some(s)) > 0 || rows.iter().all(|r| r.speaker != s);
    if names == tracks.len() && (0..names).all(in_order) {
        return (0..names).map(Some).collect();
    }
    let totals: Vec<usize> = tracks.iter().map(|t| lines(t, None).max(1)).collect();
    (0..names)
        .map(|speaker| {
            let mut best = (0, None);
            for (i, track) in tracks.iter().enumerate() {
                let share = lines(track, Some(speaker)) * 1_000_000 / totals[i];
                if share > best.0 {
                    best = (share, Some(i));
                }
            }
            if speaker == 0 && tracks[0] == "mic" { Some(0) } else { best.1 }
        })
        .collect()
}

/// Rebuild each selected stream using only its own audio and word timings.
fn recluster_tracks(
    mut project: Project,
    dir: &Path,
    count: usize,
    threads: usize,
    gpu: bool,
) -> Result<(Project, String)> {
    let old_rows = std::mem::take(&mut project.rows);
    let old_names = std::mem::take(&mut project.names);
    let has_mic = project.audio_sources.contains_key("mic") || old_rows.iter().any(|r| r.source == "mic");
    let tracks: Vec<String> = has_mic.then(|| "mic".to_string()).into_iter()
        .chain(project.numbered_tracks().iter().map(|n| format!("track_{n}")))
        .collect();
    let owners = voice_tracks(&old_rows, old_names.len(), &tracks);
    if has_mic {
        let mut mic: Vec<_> = old_rows.iter().filter(|r| r.source == "mic").cloned().collect();
        mic.iter_mut().for_each(|r| r.speaker = 0);
        let name = old_names.first().map(String::as_str).unwrap_or("Me");
        append_track(&mut project, "mic", name, mic);
    }
    for number in project.numbered_tracks() {
        let source = format!("track_{number}");
        let (rows, _) = regroup_track(dir, &source, count, threads, gpu, || {
            project.resolve_audio_path(&source)
                .ok_or_else(|| anyhow!("Could not find audio for track {number}"))
        })?;
        let offset = project.names.len();
        append_track(&mut project, &source, "", rows);
        let previous = (0..old_names.len()).filter(|&i| owners[i].is_some_and(|t| tracks[t] == source));
        for (name, old) in project.names[offset..].iter_mut().zip(previous) {
            if let Some(custom) = old_names.get(old) {
                let default = format!("Track {number}");
                if *custom != default && !custom.starts_with(&format!("{default} · Voice ")) {
                    name.clone_from(custom);
                }
            }
        }
    }
    project.rows.sort_by(|a, b| a.start.total_cmp(&b.start));
    project.expected_speakers = project.names.len();
    Ok((project, "Rebuilt voice groups for each audio track.".into()))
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
        })
    }).flatten();
    // The mic is a separate speaker, independent of call clustering. Keep
    // its reviewed rows even if the cached word timings have been removed.
    let mut mic_rows: Vec<_> = project.rows.iter()
        .filter(|r| r.source == "mic" || Some(r.source.as_str()) == legacy_mic)
        .cloned().collect();
    for row in &mut mic_rows {
        row.speaker = 0;
    }
    let has_mic = !mic_rows.is_empty() || project.audio_sources.contains_key("mic")
        || dir.join("mic.words.json").exists() || legacy_mic.is_some();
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
                let _ = cache.save(&cache_path);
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
            .filter(|r| r.source != "mic" && Some(r.source.as_str()) != legacy_mic)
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
        Some(spans) => crate::separation::rows(&dir, primary_src, &words, spans, offset)?,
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
    } else if let Some(source) = legacy_mic {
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
    let old_names = project.names.clone();
    let names: Vec<String> = unique_keys
        .iter()
        .enumerate()
        .map(|(idx, &k)| {
            if k == 0 && has_mic {
                old_names.first().cloned().unwrap_or_else(|| "Me".to_string())
            } else {
                old_names.get(idx).cloned().unwrap_or_default()
            }
        })
        .collect();
    for r in &mut rows {
        if let Some(pos) = unique_keys.iter().position(|&k| k == r.speaker) {
            r.speaker = pos;
        }
    }

    project.expected_speakers = if new_speaker_count > 0 {
        new_speaker_count
    } else {
        names.len()
    };
    project.names = names;
    project.rows = rows;

    let msg = if new_speaker_count > project.names.len() {
        format!(
            "Found {} distinct voices, not {new_speaker_count}. The others spoke too little to tell apart.",
            project.names.len()
        )
    } else {
        format!(
            "Rebuilt voice groups: {} speakers across {} lines.",
            project.names.len(),
            project.rows.len()
        )
    };
    Ok((project, msg))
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

#[test]
#[ignore = "requires installed Whisper model and VERBATIM_TEST_WAV"]
fn watched_job_preserves_project_and_reports_export_collision() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("source.wav");
    std::fs::copy(std::env::var("VERBATIM_TEST_WAV")?, &input)?;
    let existing = dir.path().join("source.txt");
    std::fs::write(&existing, "manual edits")?;
    let settings = AppSettings::default();
    let mut job = TranscriptionJobRecord::new("test".into(), input.to_string_lossy().into_owned(), &settings);
    job.backend = crate::models::AsrBackend::WhisperCpp;
    job.model_id = "whisper-distil-large-v3".into();
    job.diarize = false;
    job.use_vad = false;
    let (tx, _rx) = crossbeam_channel::unbounded();
    let config = FolderWatchConfig { enabled: true, ..Default::default() };
    let (finished, path) = execute_transcription_job(
        dir.path(), job, &settings, Some(&config), Arc::new(AtomicBool::new(false)), &tx,
    )?;
    assert_eq!(finished.status, JobStatus::Completed);
    assert!(finished.error.unwrap_or_default().contains("source.txt"));
    assert_eq!(std::fs::read_to_string(existing)?, "manual edits");
    assert!(std::fs::metadata(dir.path().join("source.srt"))?.len() > 0);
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
    job.model_id = "whisper-distil-large-v3".into();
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

#[test]
fn regroup_keeps_reviewed_mic_lines_and_silent_mic_name_slot() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = DiarizeCache {
        num_chunks: 0, num_frames: 0, num_local_speakers: 0,
        window_size: 0, window_shift: 0, receptive_field_size: 0,
        receptive_field_shift: 1, sample_rate: 16000, audio_len: 32000,
        has_last_chunk: false, labels_flat: vec![], speakers_per_frame: vec![],
        chunk_speaker_pairs: vec![], embeddings: vec![],
    };
    std::fs::write(dir.path().join("diarize_cache.json"), serde_json::to_vec(&cache)?)?;
    let mut p = Project::new_empty("test".into());
    p.path = Some(dir.path().join("test.verbatim.json"));
    p.names = vec!["Mic label".into(), "Call label".into()];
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
    job.model_id = "whisper-distil-large-v3".into();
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
    project.names = vec!["Ann".into(), "Bo".into(), "Cy".into()];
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
    project.names = vec!["Me".into(), "Alice".into(), "Bob".into()];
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
    merged.names = vec!["Ann".into(), "Bo".into()];
    for (row, speaker) in merged.rows.iter_mut().zip([0, 0, 1, 0, 0, 0]) {
        row.speaker = speaker;
    }
    let (regrouped, _) = execute_recluster(merged, 1, 1, false)?;
    assert_eq!(regrouped.names[1], "Ann");
    // Two voices on the first track: still decided by who speaks where.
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
    let (regrouped, _) = execute_recluster(two, 1, 1, false)?;
    assert_eq!(regrouped.names, ["Me", "Alice", "Bob"]);
    Ok(())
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
        project.names = names.map(String::from).to_vec();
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
