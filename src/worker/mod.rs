use crate::audio::{extract_track_to_wav, write_wav_16k, TARGET_SAMPLE_RATE};
use crate::diarize::{cluster_from_cache, diarize_audio, group_words_with_speakers, DiarizeCache};
use crate::engines::{transcribe_audio, TranscriptionConfig};
use crate::models::download::{download_model, DownloadProgress};
use crate::models::{find_spec, projects_dir};
use crate::project::export::{export_project, ExportFormat, ExportOptions};
use crate::project::{Project, TranscriptRow, WordTiming};
use crate::storage::{AppSettings, FolderWatchConfig, JobStatus, TranscriptionJobRecord};
use anyhow::{anyhow, Result};
use chrono::Utc;
use crossbeam_channel::{Receiver, Sender};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::{HashMap, HashSet};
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
        samples: Vec<f32>,
        settings: AppSettings,
    },
    TranscribeRecordedAudio {
        title: String,
        samples: Vec<f32>,
        settings: AppSettings,
        diarize: bool,
        speaker_count: usize,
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
        text: String,
    },
    FolderWatchFileDetected {
        path: PathBuf,
    },
}

pub struct WorkerHandle {
    pub cmd_tx: Sender<WorkerCommand>,
    pub evt_rx: Receiver<WorkerEvent>,
    evt_tx: Sender<WorkerEvent>,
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
            watcher: None,
            watched_dir: None,
        }
    }

    pub fn configure_folder_watch(&mut self, cfg: &FolderWatchConfig) {
        if !cfg.enabled || cfg.input_dir.trim().is_empty() {
            self.watcher = None;
            self.watched_dir = None;
            return;
        }
        let target = PathBuf::from(cfg.input_dir.trim());
        if self.watched_dir.as_ref() == Some(&target) && self.watcher.is_some() {
            return;
        }
        if !target.exists() {
            return;
        }

        let evt_tx = self.evt_tx.clone();
        let seen = Arc::new(parking_lot::Mutex::new(HashSet::<PathBuf>::new()));
        let watcher_res = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                if matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_)) {
                    for path in event.paths {
                        if is_supported_media(&path) {
                            let mut guard = seen.lock();
                            if guard.insert(path.clone()) {
                                let _ = evt_tx.send(WorkerEvent::FolderWatchFileDetected { path });
                            }
                        }
                    }
                }
            }
        });

        if let Ok(mut w) = watcher_res {
            if w.watch(&target, RecursiveMode::NonRecursive).is_ok() {
                self.watcher = Some(w);
                self.watched_dir = Some(target);
            }
        }
    }
}

pub fn is_supported_media(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "wav" | "mp3" | "flac" | "ogg" | "m4a" | "aac" | "opus" | "mp4" | "mkv" | "webm" | "mov" | "avi" | "wma"
    )
}

fn dispatcher_loop(cmd_rx: Receiver<WorkerCommand>, evt_tx: Sender<WorkerEvent>) {
    let job_cancels = Arc::new(parking_lot::Mutex::new(HashMap::<String, Arc<AtomicBool>>::new()));
    let dl_cancels = Arc::new(parking_lot::Mutex::new(HashMap::<String, Arc<AtomicBool>>::new()));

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
                thread::spawn(move || {
                    let job_id = job.id.clone();
                    match execute_transcription_job(job, &settings, auto_export.as_ref(), cancel.clone(), &evt) {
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
                });
            }
            WorkerCommand::TranscribeRecordedAudio {
                title,
                samples,
                settings,
                diarize,
                speaker_count,
            } => {
                let evt = evt_tx.clone();
                let job_id = uuid::Uuid::new_v4().to_string();
                let cancel = Arc::new(AtomicBool::new(false));
                job_cancels.lock().insert(job_id.clone(), cancel.clone());
                let cancels_ref = job_cancels.clone();
                thread::spawn(move || {
                    let tag = Utc::now().format("%Y%m%d-%H%M%S").to_string();
                    let folder = projects_dir().join(format!("rec-{tag}"));
                    let wav_path = folder.join("audio.wav");
                    if let Err(e) = write_wav_16k(&wav_path, &samples) {
                        let _ = evt.send(WorkerEvent::JobFailed {
                            job_id: job_id.clone(),
                            canceled: false,
                            error: e.to_string(),
                        });
                        cancels_ref.lock().remove(&job_id);
                        return;
                    }
                    let mut job = TranscriptionJobRecord::new(
                        title,
                        wav_path.to_string_lossy().to_string(),
                        &settings,
                    );
                    job.id = job_id.clone();
                    job.diarize = diarize;
                    job.speaker_count = speaker_count;
                    match execute_transcription_job(job, &settings, None, cancel.clone(), &evt) {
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
                    match execute_recluster(project, new_speaker_count, threads, gpu) {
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
            WorkerCommand::LiveTranscribeChunk { samples, settings } => {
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
                    let cfg = TranscriptionConfig {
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
                        let _ = evt.send(WorkerEvent::LiveTranscriptUpdated { text });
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

fn cache_path(folder: &Path, source: &str) -> PathBuf {
    if source == "audio" {
        folder.join("diarize_cache.json")
    } else {
        folder.join(format!("{source}.diarize_cache.json"))
    }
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

    let src = PathBuf::from(&job.source_path);
    if !src.exists() {
        return Err(anyhow!("Source file does not exist: {}", src.display()));
    }

    let tracks = track_plan(&job)?;
    let tag = Utc::now().format("%Y%m%d-%H%M%S").to_string();
    let safe_stem: String = job
        .title
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .take(40)
        .collect();
    let project_folder = projects_dir().join(format!("{tag}_{safe_stem}_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
    std::fs::create_dir_all(&project_folder)?;

    let mut project = Project::new_empty(job.title.clone());
    // append_track creates the first speaker, including the mic when selected.
    project.names.clear();
    let mut duration_secs = 0.0_f64;
    let cfg = TranscriptionConfig {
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
        duration_secs = duration_secs.max(samples.len() as f64 / TARGET_SAMPLE_RATE as f64);
        project.audio_sources.insert(source.clone(), wav);
        let identify = job.diarize && source != "mic";
        let weight = if identify { 0.55 } else { 0.9 };
        let out = transcribe_audio(&samples, &cfg, cancel.clone(), |p, s| {
            progress(0.1 + p * weight, s)
        })?;
        project.model_name = Some(out.model_label);
        if project.language.is_none() || source != "mic" && position == 1 && job.mic_track.is_some() {
            project.language = out.detected_language;
        }
        let words: Vec<WordTiming> = out.segments.iter().flat_map(|s| {
            if s.words.is_empty() {
                crate::engines::whisper::estimate_word_timings(&s.text, s.start, s.end)
            } else {
                s.words.clone()
            }
        }).collect();
        std::fs::write(project_folder.join(format!("{source}.words.json")), serde_json::to_vec(&words)?)?;

        let rows = if identify && !words.is_empty() {
            let count = if job.mic_track.is_some() && job.audio_tracks.len() == 1 && job.speaker_count > 1 {
                job.speaker_count - 1
            } else {
                job.speaker_count
            };
            let detailed = job.separation == crate::compute::Separation::Detailed;
            let (spans, cache) = diarize_audio(&samples, count, settings.cpu_threads, settings.use_gpu, cancel.clone(),
                |p, s| progress(0.65 + p * if detailed {0.15} else {0.35}, s))?;
            if detailed {
                let repairs = crate::separation::refine(&samples, &spans, &cfg, cancel.clone(),
                    |p,s| progress(0.80 + 0.2 * p,s))?;
                std::fs::write(project_folder.join(format!("{source}.overlap.json")),serde_json::to_vec(&repairs)?)?;
            }
            std::fs::write(cache_path(&project_folder, source), serde_json::to_vec(&cache)?)?;
            crate::separation::rows(&project_folder, source, &words, &spans, 0)?
        } else {
            out.segments.into_iter().map(|s| TranscriptRow {
                start: s.start, end: s.end, text: s.text, speaker: 0,
                source: source.clone(), needs_review: false, words: s.words,
            }).collect()
        };
        append_track(&mut project, source, &job.mic_label, rows);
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
    project.path = Some(project_path.clone());
    project.save()?;

    // Handle Folder Watch auto-export if triggered by watcher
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
                let mut opts = ExportOptions::default();
                opts.format = fmt;
                let dest = out_dir.join(format!("{stem}.{}", fmt.extension()));
                let _ = export_project(&project, &dest, &opts);
            }
        }
    }

    job.status = JobStatus::Completed;
    job.progress = 1.0;
    job.stage = "Completed".to_string();
    job.project_path = Some(project_path.to_string_lossy().to_string());
    job.finished_at = Some(Utc::now());
    Ok((job, project_path))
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
    if project.audio_sources.contains_key("mic") {
        let mic = old_rows.iter().filter(|r| r.source == "mic").cloned().collect();
        let name = old_names.first().map(String::as_str).unwrap_or("Me");
        append_track(&mut project, "mic", name, mic);
    }
    for number in project.numbered_tracks() {
        let source = format!("track_{number}");
        let cache_file = cache_path(dir, &source);
        let words: Vec<WordTiming> = serde_json::from_slice(
            &std::fs::read(dir.join(format!("{source}.words.json")))?
        )?;
        let rows = if words.is_empty() {
            Vec::new()
        } else {
            let spans = if cache_file.exists() {
                let cache = serde_json::from_slice(&std::fs::read(&cache_file)?)?;
                cluster_from_cache(&cache, count, 0.55)?
            } else {
                let path = project.resolve_audio_path(&source)
                    .ok_or_else(|| anyhow!("Could not find audio for track {number}"))?;
                let samples = crate::audio::decode_wav_to_16k_mono(&path)?;
                let (spans, cache) = diarize_audio(&samples, count, threads, gpu,
                    Arc::new(AtomicBool::new(false)), |_, _| {})?;
                std::fs::write(cache_file, serde_json::to_vec(&cache)?)?;
                spans
            };
            crate::separation::rows(dir, &source, &words, &spans, 0)?
        };
        let offset = project.names.len();
        append_track(&mut project, &source, "", rows);
        let mut previous: Vec<_> = old_rows.iter()
            .filter(|r| r.source == source).map(|r| r.speaker).collect();
        previous.sort_unstable();
        previous.dedup();
        for (name, old) in project.names[offset..].iter_mut().zip(previous) {
            if let Some(custom) = old_names.get(old) {
                if !custom.starts_with(&format!("Track {number}")) {
                    name.clone_from(custom);
                }
            }
        }
    }
    project.rows.sort_by(|a, b| a.start.total_cmp(&b.start));
    project.expected_speakers = project.names.len();
    project.save()?;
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
    let has_mic = dir.join("mic.words.json").exists() || legacy_mic.is_some();
    let call_speakers = if has_mic && new_speaker_count > 1 {
        new_speaker_count - 1
    } else {
        new_speaker_count
    };

    let spans = if cache_path.exists() {
        let cache: DiarizeCache = serde_json::from_str(&std::fs::read_to_string(&cache_path)?)?;
        cluster_from_cache(&cache, call_speakers, 0.55)?
    } else {
        // Run diarization fresh on the project's primary audio track and cache it!
        let audio_path = project
            .resolve_audio_path("audio")
            .or_else(|| project.resolve_audio_path("discord"))
            .ok_or_else(|| anyhow!("Could not locate project audio WAV for re-clustering"))?;
        let samples = crate::audio::decode_wav_to_16k_mono(&audio_path)?;
        let (spans, cache) = diarize_audio(
            &samples,
            call_speakers,
            threads,
            gpu,
            Arc::new(AtomicBool::new(false)),
            |_, _| {},
        )?;
        let _ = std::fs::write(&cache_path, serde_json::to_string(&cache)?);
        spans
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
    let mut rows = crate::separation::rows(&dir, primary_src, &words, &spans, offset)?;

    if dir.join("mic.words.json").exists() {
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
    project.save()?;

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
