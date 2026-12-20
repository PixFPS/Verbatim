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
            } => {
                let evt = evt_tx.clone();
                thread::spawn(move || {
                    match execute_recluster(project, new_speaker_count, threads) {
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

    let tag = Utc::now().format("%Y%m%d-%H%M%S").to_string();
    let safe_stem: String = job
        .title
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .take(40)
        .collect();
    let project_folder = projects_dir().join(format!("{tag}_{safe_stem}"));
    std::fs::create_dir_all(&project_folder)?;

    emit(0.03, "Extracting primary audio track...");
    let main_wav = project_folder.join("audio.wav");
    let main_samples = extract_track_to_wav(&src, job.audio_track, &main_wav, &settings.ffmpeg_override)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(anyhow!("Canceled"));
    }

    let duration_secs = main_samples.len() as f64 / TARGET_SAMPLE_RATE as f64;
    job.duration_secs = Some(duration_secs);

    let mut audio_sources = HashMap::new();
    audio_sources.insert("audio".to_string(), main_wav.clone());

    let mic_samples = if let Some(mic_idx) = job.mic_track {
        emit(0.08, "Extracting separate microphone track...");
        let mic_wav = project_folder.join("mic.wav");
        let s = extract_track_to_wav(&src, mic_idx, &mic_wav, &settings.ffmpeg_override)?;
        audio_sources.insert("mic".to_string(), mic_wav);
        Some(s)
    } else {
        None
    };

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

    // Transcribe main track
    let asr_weight = if job.diarize { 0.55 } else { 0.85 };
    let main_out = transcribe_audio(&main_samples, &cfg, cancel.clone(), |p, s| {
        emit(0.10 + p * asr_weight, s);
    })?;

    let main_words: Vec<WordTiming> = main_out
        .segments
        .iter()
        .flat_map(|s| s.words.clone())
        .collect();

    // Save word cache for instant Voice Count re-clustering!
    let _ = std::fs::write(
        project_folder.join("audio.words.json"),
        serde_json::to_string(&main_words)?,
    );

    // Optional separate mic transcription
    let mic_words = if let Some(ref ms) = mic_samples {
        let mic_out = transcribe_audio(ms, &cfg, cancel.clone(), |p, s| {
            emit(0.10 + asr_weight * 0.7 + p * 0.15, &format!("Mic: {s}"));
        })?;
        let words: Vec<WordTiming> = mic_out
            .segments
            .iter()
            .flat_map(|s| s.words.clone())
            .collect();
        let _ = std::fs::write(
            project_folder.join("mic.words.json"),
            serde_json::to_string(&words)?,
        );
        Some(words)
    } else {
        None
    };

    let mut rows: Vec<TranscriptRow>;
    let names: Vec<String>;
    let expected: usize;

    if job.diarize {
        let call_speakers = if mic_words.is_some() && job.speaker_count > 1 {
            job.speaker_count - 1
        } else {
            job.speaker_count
        };
        let (spans, cache) = diarize_audio(
            &main_samples,
            call_speakers,
            settings.cpu_threads,
            cancel.clone(),
            |p, s| emit(0.66 + p * 0.30, s),
        )?;
        let _ = std::fs::write(
            project_folder.join("diarize_cache.json"),
            serde_json::to_string(&cache)?,
        );

        let offset = if mic_words.is_some() { 1 } else { 0 };
        rows = group_words_with_speakers(&main_words, "audio", Some(&spans), offset);
        if let Some(ref mw) = mic_words {
            rows.extend(group_words_with_speakers(mw, "mic", None, 0));
        }
        rows.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));

        // Normalize speaker indices cleanly to 0..K
        let mut unique_keys: Vec<usize> = rows.iter().map(|r| r.speaker).collect();
        unique_keys.sort_unstable();
        unique_keys.dedup();
        if unique_keys.is_empty() {
            unique_keys.push(0);
        }
        names = unique_keys
            .iter()
            .map(|&k| {
                if k == 0 && mic_words.is_some() {
                    if job.mic_label.trim().is_empty() {
                        "Me".to_string()
                    } else {
                        job.mic_label.trim().to_string()
                    }
                } else {
                    String::new()
                }
            })
            .collect();
        for r in &mut rows {
            if let Some(pos) = unique_keys.iter().position(|&k| k == r.speaker) {
                r.speaker = pos;
            }
        }
        expected = if job.speaker_count > 0 {
            job.speaker_count
        } else {
            names.len()
        };
    } else {
        let offset = if mic_words.is_some() { 1 } else { 0 };
        rows = main_out
            .segments
            .into_iter()
            .map(|s| TranscriptRow {
                start: s.start,
                end: s.end,
                text: s.text,
                speaker: offset,
                source: "audio".to_string(),
                needs_review: false,
                words: s.words,
            })
            .collect();
        if let Some(ref mw) = mic_words {
            rows.extend(group_words_with_speakers(mw, "mic", None, 0));
            rows.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
            names = vec![
                if job.mic_label.trim().is_empty() {
                    "Me".to_string()
                } else {
                    job.mic_label.trim().to_string()
                },
                String::new(),
            ];
            expected = 2;
        } else {
            names = vec![String::new()];
            expected = 1;
        }
    }

    let project_path = project_folder.join(format!("{safe_stem}.verbatim.json"));
    let project = Project {
        title: job.title.clone(),
        expected_speakers: expected,
        names,
        rows,
        model_name: Some(main_out.model_label),
        language: main_out.detected_language,
        duration_secs: Some(duration_secs),
        audio_sources,
        path: Some(project_path.clone()),
        is_vdesk_format: false,
    };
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

fn execute_recluster(
    mut project: Project,
    new_speaker_count: usize,
    threads: usize,
) -> Result<(Project, String)> {
    let dir = project
        .path
        .as_ref()
        .and_then(|p| p.parent())
        .ok_or_else(|| anyhow!("Project has no folder on disk"))?
        .to_path_buf();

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
    let mut rows = group_words_with_speakers(&words, primary_src, Some(&spans), offset);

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

    let msg = format!(
        "Rebuilt voice groups: {} speakers across {} lines.",
        project.names.len(),
        project.rows.len()
    );
    Ok((project, msg))
}
