pub mod add_audio;
pub mod dialogs;
pub mod export_view;
mod model_picker;
pub mod models_view;
pub mod queue;
pub mod recorder_view;
pub mod settings_view;
mod setup;
mod tracks;
pub mod workbench;

use crate::audio::player::AudioPlayer;
use crate::audio::recorder::LiveRecorder;
use crate::models::download::DownloadProgress;
use crate::models::models_dir;
use crate::project::export::ExportOptions;
use crate::project::Project;
use crate::storage::{AppSettings, JobStatus, Storage, TranscriptionJobRecord};
use crate::theme::{
    self, brand_text, install_fonts_and_theme, muted, BG, BORDER, CONTROL, INK, MUTED, PANEL,
    PURPLE,
};
use crate::ui::add_audio::{show_add_audio_view, AddAudioAction, AddAudioMode};
use crate::ui::dialogs::{NewTranscriptionDialog, UrlImportDialog, VoiceCountDialog};
use crate::ui::export_view::{show_export_view, ExportViewAction};
use crate::ui::models_view::{show_models_view, ModelsAction};
use crate::ui::queue::{show_queue_view, QueueAction};
use crate::ui::recorder_view::{RecorderAction, RecorderViewState};
use crate::ui::settings_view::show_settings_view;
use crate::ui::setup::{Setup, SetupAction};
use crate::ui::workbench::{WorkbenchAction, WorkbenchState};
use crate::worker::{is_supported_media, WorkerCommand, WorkerEvent, WorkerHandle};
use eframe::egui;
use egui::{
    Align, CentralPanel, Color32, Context, CornerRadius, FontFamily, FontId, Key, Layout, Margin,
    RichText, Stroke, TopBottomPanel, Vec2,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    AddAudio,
    Transcribe,
    Review,
    Export,
    Models,
    Settings,
}

impl ActiveTab {
    fn label(&self) -> &'static str {
        match self {
            ActiveTab::AddAudio => "1. Add Audio",
            ActiveTab::Transcribe => "2. Transcribe",
            ActiveTab::Review => "3. Review",
            ActiveTab::Export => "4. Export",
            ActiveTab::Models => "Models",
            ActiveTab::Settings => "Settings",
        }
    }
}

pub struct VerbatimApp {
    tab: ActiveTab,
    add_audio_mode: AddAudioMode,
    storage: Storage,
    settings: AppSettings,
    jobs: Vec<TranscriptionJobRecord>,
    worker: WorkerHandle,
    player: AudioPlayer,
    recorder: LiveRecorder,

    workbench: WorkbenchState,
    recorder_view: RecorderViewState,
    export_opts: ExportOptions,

    active_downloads: HashMap<String, DownloadProgress>,
    setup: Setup,

    // Dialogs
    new_job_dialog: Option<NewTranscriptionDialog>,
    voice_count_dialog: VoiceCountDialog,
    url_dialog: UrlImportDialog,

    // Status footer
    status_line: String,
    reclustering: bool,
    screenshot_path: Option<PathBuf>,
    screenshot_frames: u32,

    /// Shows the delete confirmation for the open project.
    confirm_delete_project: bool,
    update_rx: Option<std::sync::mpsc::Receiver<crate::update::UpdateInfo>>,
    update_available: Option<crate::update::UpdateInfo>,
    update_state: UpdateState,
    update_download_rx: Option<std::sync::mpsc::Receiver<crate::update::InstallProgress>>,
    /// The taskbar-sized window icon is set on the first frame.
    native_icons_set: bool,
}

/// Progress of the in-app update offered in the banner.
enum UpdateState {
    Offered,
    Downloading(Option<f32>),
    /// Verified installer waiting for running work to finish.
    Ready(PathBuf),
    Failed(String),
}

impl VerbatimApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts_and_theme(&cc.egui_ctx);

        let storage = Storage::open().expect("Failed to open local SQLite storage");
        let mut settings = storage.load_settings();
        model_picker::select_installed(
            &mut settings.default_backend,
            &mut settings.default_model_id,
            &crate::models::installed_models(),
        );
        let jobs = storage.load_jobs();
        let mut worker = WorkerHandle::spawn();
        worker.configure_folder_watch(&settings.folder_watch);

        let mut player = AudioPlayer::new(settings.playback_speed);
        let mut workbench = WorkbenchState::default();
        let mut status_line = "Ready".to_string();
        let candidate_path = settings
            .last_project_path
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| p.exists());

        if let Some(p) = candidate_path {
            if let Ok(proj) = Project::load(&p) {
                status_line = format!("Project  /  {}", p.display());
                workbench.load_project(proj, &mut player);
            }
        }

        // Optional CLI `--tab=...` and `--screenshot=PATH` for pixel-perfect visual verification
        let mut initial_tab = ActiveTab::AddAudio;
        let mut screenshot_path = None;
        for arg in std::env::args().skip(1) {
            if let Some(t) = arg.strip_prefix("--tab=") {
                initial_tab = match t {
                    "transcribe" => ActiveTab::Transcribe,
                    "review" if workbench.project.is_some() => ActiveTab::Review,
                    "export" if workbench.project.is_some() => ActiveTab::Export,
                    "models" => ActiveTab::Models,
                    "settings" => ActiveTab::Settings,
                    _ => ActiveTab::AddAudio,
                };
            } else if let Some(p) = arg.strip_prefix("--screenshot=") {
                screenshot_path = Some(PathBuf::from(p));
            }
        }

        // Opt-out: on by default. The installer's checkbox applies once; Settings changes it later.
        if let Some(choice) = crate::update::take_installer_choice() {
            settings.check_for_updates = choice;
            let _ = storage.save_settings(&settings);
        }
        // Skipped for screenshot runs.
        let update_rx = (settings.check_for_updates && screenshot_path.is_none())
            .then(|| crate::update::spawn_check(cc.egui_ctx.clone()));

        Self {
            tab: initial_tab,
            add_audio_mode: AddAudioMode::ImportFiles,
            storage,
            settings,
            jobs,
            worker,
            player,
            recorder: LiveRecorder::new(),
            workbench,
            recorder_view: RecorderViewState::default(),
            export_opts: ExportOptions::default(),
            active_downloads: HashMap::new(),
            setup: Setup::default(),
            new_job_dialog: None,
            voice_count_dialog: VoiceCountDialog::default(),
            url_dialog: UrlImportDialog::default(),
            status_line,
            reclustering: false,
            screenshot_path,
            screenshot_frames: 0,
            confirm_delete_project: false,
            update_rx,
            update_available: None,
            update_state: UpdateState::Offered,
            update_download_rx: None,
            native_icons_set: false,
        }
    }

    fn show_delete_confirmation(&mut self, ctx: &Context) {
        let Some(proj) = self.workbench.project.as_ref() else {
            self.confirm_delete_project = false;
            return;
        };
        let target = proj
            .path
            .as_ref()
            .and_then(|p| crate::project::deletion_target(p, &crate::models::projects_dir()).ok());
        let detail = match &target {
            Some(t) if t.is_dir() => "Its folder, including the transcript and the audio Verbatim copied, moves to the Recycle Bin.".to_string(),
            Some(t) => format!(
                "{} moves to the Recycle Bin. Other files in its folder, including your audio, stay where they are.",
                t.file_name().and_then(|n| n.to_str()).unwrap_or("The project file")
            ),
            None => "This project hasn't been saved to a file.".to_string(),
        };
        let title = proj.title.clone();

        ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::new("delete_backdrop")))
            .rect_filled(ctx.screen_rect(), 0.0, Color32::from_rgba_unmultiplied(5, 6, 11, 189));
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        let mut confirmed = false;
        egui::Window::new("Delete Project")
            .order(egui::Order::Foreground)
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .fixed_size(Vec2::new(440.0, 0.0))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x39, 0x3a, 0x46)))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                ui.label(theme::section_title(&format!("Delete “{title}”?")));
                ui.add_space(8.0);
                ui.label(RichText::new(detail).color(INK));
                ui.add_space(4.0);
                ui.label(muted("You can restore it from the Recycle Bin."));
                ui.add_space(16.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if target.is_some()
                        && ui
                            .add(theme::danger_button("Delete").min_size(Vec2::new(96.0, 36.0)))
                            .clicked()
                    {
                        confirmed = true;
                    }
                    if ui
                        .add(theme::secondary_button("Cancel").min_size(Vec2::new(86.0, 36.0)))
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
        if confirmed {
            self.confirm_delete_project = false;
            self.delete_open_project();
        } else if close {
            self.confirm_delete_project = false;
        }
    }

    /// Saves and closes the open project. Returns false if saving failed.
    fn close_project(&mut self) -> bool {
        if !self.workbench.save_project() {
            self.status_line = format!(
                "Couldn't save the project, so it's still open: {}",
                self.workbench.save_status
            );
            return false;
        }
        self.player.stop();
        self.workbench = WorkbenchState::default();
        self.settings.last_project_path = None;
        let _ = self.storage.save_settings(&self.settings);
        if matches!(self.tab, ActiveTab::Review | ActiveTab::Export) {
            self.tab = ActiveTab::AddAudio;
        }
        true
    }

    fn delete_open_project(&mut self) {
        let Some(project_file) = self.workbench.project.as_ref().and_then(|p| p.path.clone())
        else {
            self.status_line = "This project hasn't been saved, so there's nothing to delete.".into();
            return;
        };
        let target = match crate::project::deletion_target(&project_file, &crate::models::projects_dir()) {
            Ok(t) => t,
            Err(e) => {
                self.status_line = format!("Couldn't delete the project: {e}");
                return;
            }
        };
        // Release the audio and the project before Windows moves their files.
        self.player.stop();
        self.workbench = WorkbenchState::default();
        match crate::project::move_to_recycle_bin(&target) {
            Ok(()) => {
                let removed: Vec<String> = self
                    .jobs
                    .iter()
                    .filter(|j| j.project_path.as_deref().map(PathBuf::from).as_ref() == Some(&project_file))
                    .map(|j| j.id.clone())
                    .collect();
                for id in &removed {
                    let _ = self.storage.delete_job(id);
                }
                self.jobs.retain(|j| !removed.contains(&j.id));
                self.settings.last_project_path = None;
                let _ = self.storage.save_settings(&self.settings);
                self.tab = ActiveTab::AddAudio;
                self.status_line = "Moved the project to the Recycle Bin.".into();
            }
            Err(e) => {
                // Nothing was removed, so reopen it.
                if let Ok(proj) = Project::load(&project_file) {
                    self.workbench.load_project(proj, &mut self.player);
                }
                self.status_line = format!("Couldn't delete the project: {e}");
            }
        }
    }

    fn open_project_path(&mut self, path: PathBuf) {
        match Project::load(&path) {
            Ok(proj) => {
                self.workbench.load_project(proj, &mut self.player);
                self.settings.last_project_path = Some(path.to_string_lossy().to_string());
                let _ = self.storage.save_settings(&self.settings);
                self.status_line = format!("Project  /  {}", path.display());
                self.tab = ActiveTab::Review;
            }
            Err(e) => {
                self.status_line = format!("Could not open project: {e}");
            }
        }
    }

    fn open_file_picker_for_new_recording(&mut self) {
        if let Some(files) = rfd::FileDialog::new()
            .set_title("Import Audio or Video")
            .add_filter(
                "Media Files",
                &[
                    "mp4", "mkv", "wav", "mp3", "m4a", "flac", "ogg", "aac", "opus", "webm",
                    "mov", "avi",
                ],
            )
            .pick_files()
        {
            if !files.is_empty() {
                self.new_job_dialog =
                    Some(NewTranscriptionDialog::open_for_files(files, &self.settings));
            }
        }
    }

    fn open_project_file_dialog(&mut self) {
        if let Some(file) = rfd::FileDialog::new()
            .set_title("Open Project")
            .add_filter("Verbatim / VoiceDesk Project", &["json", "vdesk"])
            .pick_file()
        {
            self.open_project_path(file);
        }
    }

    fn refresh_default_model(&mut self) {
        model_picker::select_installed(
            &mut self.settings.default_backend,
            &mut self.settings.default_model_id,
            &crate::models::installed_models(),
        );
        let _ = self.storage.save_settings(&self.settings);
    }

    fn enqueue_jobs(&mut self, jobs: Vec<TranscriptionJobRecord>, from_watch: bool) {
        for mut job in jobs {
            if !crate::models::model_ready(job.backend, &job.model_id) {
                self.status_line = "Install the selected transcription model in Models before retrying.".into();
                return;
            }
            job.status = JobStatus::Running;
            job.stage = "Starting...".to_string();
            let _ = self.storage.upsert_job(&job);
            let auto_export = if from_watch {
                Some(self.settings.folder_watch.clone())
            } else {
                None
            };
            let _ = self.worker.cmd_tx.send(WorkerCommand::RunJob {
                job: job.clone(),
                settings: self.settings.clone(),
                auto_export,
            });
            self.jobs.insert(0, job);
        }
        self.tab = ActiveTab::Transcribe;
        self.status_line = "Started transcription job in background.".to_string();
    }

    fn start_setup(&mut self, include_ffmpeg: bool) {
        self.setup.start(include_ffmpeg);
        if let Some(model) = self.setup.queue.front() {
            self.start_download(model.id);
        }
    }

    fn start_download(&mut self, id: &str) {
        // A download started on the Models tab may already be part of setup.
        if self.active_downloads.contains_key(id) {
            return;
        }
        let Some(model) = crate::models::find_spec(id) else {
            return;
        };
        let model_id = id.to_owned();
        let command = WorkerCommand::DownloadModel {
            model_id: model_id.clone(),
        };
        if self.worker.cmd_tx.send(command).is_err() {
            self.status_line = "Could not start the download. Restart Verbatim and try again.".into();
            self.setup.queue.clear();
            return;
        }
        self.status_line = format!("Downloading {}…", model.name);
        // Mark it busy before the first network response so another click cannot start it twice.
        self.active_downloads.insert(
            model_id.clone(),
            DownloadProgress {
                model_id,
                file_index: 1,
                file_count: model.files.len(),
                bytes_done: 0,
                bytes_total: None,
                speed_mb_s: 0.0,
            },
        );
    }

    fn poll_worker_events(&mut self, ctx: &Context) {
        let mut received = false;
        while let Ok(evt) = self.worker.evt_rx.try_recv() {
            received = true;
            match evt {
                WorkerEvent::JobProgress {
                    job_id,
                    progress,
                    stage,
                } => {
                    if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job_id) {
                        j.status = JobStatus::Running;
                        j.progress = progress;
                        j.stage = stage.clone();
                    }
                    self.status_line = format!("Processing  /  {stage}");
                }
                WorkerEvent::JobFinished { job, project_path } => {
                    let _ = self.storage.upsert_job(&job);
                    if let Some(existing) = self.jobs.iter_mut().find(|j| j.id == job.id) {
                        *existing = job.clone();
                    } else {
                        self.jobs.insert(0, job.clone());
                    }
                    self.status_line = format!("Finished '{}' -> {}", job.title, project_path.display());
                    // Auto-open in Review if no project is open
                    if self.workbench.project.is_none() {
                        self.open_project_path(project_path);
                    }
                }
                WorkerEvent::JobFailed {
                    job_id,
                    canceled,
                    error,
                } => {
                    if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job_id) {
                        j.status = if canceled {
                            JobStatus::Canceled
                        } else {
                            JobStatus::Failed
                        };
                        j.stage = if canceled {
                            "Canceled".to_string()
                        } else {
                            "Failed".to_string()
                        };
                        j.error = if canceled { None } else { Some(error.clone()) };
                        let _ = self.storage.upsert_job(j);
                    }
                    self.status_line = if canceled {
                        "Transcription canceled safely.".to_string()
                    } else {
                        format!("Transcription failed: {error}")
                    };
                }
                WorkerEvent::ReclusterFinished { project, message } => {
                    self.reclustering = false;
                    self.workbench.load_project(project, &mut self.player);
                    self.status_line = message;
                }
                WorkerEvent::ReclusterFailed { error } => {
                    self.reclustering = false;
                    self.status_line = format!("Voice clustering failed: {error}");
                }
                WorkerEvent::DownloadProgress(p) => {
                    self.active_downloads.insert(p.model_id.clone(), p);
                }
                WorkerEvent::DownloadFinished { model_id } => {
                    self.active_downloads.remove(&model_id);
                    self.refresh_default_model();
                    if self.setup.queue.front().is_some_and(|m| m.id == model_id) {
                        self.setup.queue.pop_front();
                        if let Some(next) = self.setup.queue.front() {
                            self.start_download(next.id);
                        } else {
                            self.setup = Setup::default();
                            self.status_line = "Setup complete. Ready to transcribe.".into();
                        }
                    } else {
                        self.status_line = format!("Downloaded '{model_id}'.");
                    }
                }
                WorkerEvent::DownloadFailed { model_id, error } => {
                    self.active_downloads.remove(&model_id);
                    if self.setup.queue.front().is_some_and(|m| m.id == model_id) {
                        self.setup.stop(&self.settings);
                        self.setup.error = Some(format!("{error}. Choose a download option to resume."));
                    }
                    self.status_line = format!("Download failed for '{model_id}': {error}");
                }
                WorkerEvent::LiveTranscriptUpdated { text } => {
                    if !text.trim().is_empty() {
                        self.recorder_view.live_preview_text = text;
                    }
                }
                WorkerEvent::FolderWatchFileDetected { path } => {
                    let title = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Watched File")
                        .to_string();
                    let job = TranscriptionJobRecord::new(
                        title,
                        path.to_string_lossy().to_string(),
                        &self.settings,
                    );
                    self.enqueue_jobs(vec![job], true);
                    self.status_line = format!("Folder Watch queued: {}", path.display());
                }
            }
        }
        if received
            || !self.active_downloads.is_empty()
            || self.jobs.iter().any(|j| j.status == JobStatus::Running)
            || self.reclustering
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }
    }

    fn handle_url_import(&mut self, url: String) {
        let dest_dir = std::env::temp_dir().join("verbatim_url_imports");
        let _ = std::fs::create_dir_all(&dest_dir);
        let id = uuid::Uuid::new_v4().to_string();

        // Try yt-dlp if installed on PATH for YouTube/Twitch/etc., otherwise direct HTTP download
        let has_ytdlp = Command::new("where")
            .arg("yt-dlp")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);

        if has_ytdlp && (url.contains("youtube.com") || url.contains("youtu.be") || url.contains("twitch.tv")) {
            let out_tpl = dest_dir.join(format!("{id}.%(ext)s"));
            self.status_line = "Downloading media via yt-dlp...".to_string();
            let status = Command::new("yt-dlp")
                .args(["-x", "--audio-format", "wav", "-o"])
                .arg(&out_tpl)
                .arg(&url)
                .status();
            let wav = dest_dir.join(format!("{id}.wav"));
            if status.map(|s| s.success()).unwrap_or(false) && wav.exists() {
                self.new_job_dialog = Some(NewTranscriptionDialog::open_for_files(
                    vec![wav],
                    &self.settings,
                ));
                return;
            }
        }

        // Direct HTTP download
        match reqwest::blocking::get(&url) {
            Ok(resp) if resp.status().is_success() => {
                let ext = url
                    .split('?')
                    .next()
                    .and_then(|u| u.rsplit('.').next())
                    .filter(|e| e.len() <= 5)
                    .unwrap_or("mp3");
                let target = dest_dir.join(format!("download_{id}.{ext}"));
                match resp.bytes() {
                    Ok(bytes) => {
                        if std::fs::write(&target, &bytes).is_ok() {
                            self.new_job_dialog = Some(NewTranscriptionDialog::open_for_files(
                                vec![target],
                                &self.settings,
                            ));
                        }
                    }
                    Err(e) => self.status_line = format!("Failed reading URL body: {e}"),
                }
            }
            Ok(resp) => self.status_line = format!("URL returned HTTP {}", resp.status()),
            Err(e) => self.status_line = format!("URL download failed: {e}"),
        }
    }
}

impl VerbatimApp {
    /// Work that closing the app would interrupt.
    fn busy_for_update(&self) -> bool {
        self.jobs.iter().any(|j| j.status == JobStatus::Running)
            || self.reclustering
            || self.recorder.active
            || !self.active_downloads.is_empty()
    }

    fn poll_update_download(&mut self, ctx: &Context) {
        if let Some(rx) = &self.update_download_rx {
            loop {
                match rx.try_recv() {
                    Ok(crate::update::InstallProgress::Downloading(f)) => {
                        self.update_state = UpdateState::Downloading(f);
                    }
                    Ok(crate::update::InstallProgress::Ready(path)) => {
                        self.update_state = UpdateState::Ready(path);
                    }
                    Ok(crate::update::InstallProgress::Failed(e)) => {
                        self.update_state = UpdateState::Failed(e);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.update_download_rx = None;
                        break;
                    }
                }
            }
        }
        // Install as soon as nothing would be interrupted; the installer reopens Verbatim.
        if let UpdateState::Ready(path) = &self.update_state {
            if !self.busy_for_update() {
                match crate::update::run_installer(path) {
                    Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(e) => {
                        self.update_state = UpdateState::Failed(format!("Could not start the installer: {e}"))
                    }
                }
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(500));
            }
        }
    }
}

impl eframe::App for VerbatimApp {
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        if !self.native_icons_set {
            crate::set_native_window_icons(frame);
            self.native_icons_set = true;
        }
        self.poll_worker_events(ctx);
        if let Some(rx) = &self.update_rx {
            match rx.try_recv() {
                Ok(info) => {
                    self.update_available = Some(info);
                    self.update_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.update_rx = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        self.poll_update_download(ctx);

        // Global shortcuts
        if !ctx.wants_keyboard_input() {
            if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::S)) {
                self.workbench.save_project();
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::O)) {
                self.open_project_file_dialog();
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::N)) {
                self.open_file_picker_for_new_recording();
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::E))
                && self.workbench.project.is_some()
            {
                self.tab = ActiveTab::Export;
            }
        }

        // Drag-and-drop audio/video files anywhere onto window
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            if dropped.len() == 1
                && dropped[0]
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("vdesk") || e.eq_ignore_ascii_case("json"))
                    .unwrap_or(false)
            {
                self.open_project_path(dropped[0].clone());
            } else {
                let media: Vec<PathBuf> = dropped
                    .into_iter()
                    .filter(|p| is_supported_media(p))
                    .collect();
                if !media.is_empty() {
                    self.new_job_dialog = Some(NewTranscriptionDialog::open_for_files(
                        media,
                        &self.settings,
                    ));
                }
            }
        }

        // Consistent 1296px cap on Header & Status Bar across ALL tabs so the header never jumps!
        let header_w = 1296.0_f32;
        let max_content_w = if self.tab == ActiveTab::Review {
            1296.0_f32
        } else {
            1296.0_f32
        };
        let has_project = self.workbench.project.is_some();

        // Calm, workflow-ordered Top Bar: Brand Mark + Verbatim | Fixed-Width Vector Step Strip | Ghost Models & Settings
        TopBottomPanel::top("verbatim_top_bar")
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(18, 12)),
            )
            .show(ctx, |ui| {
                theme::centered(ui, header_w, |ui| {
                    ui.horizontal_centered(|ui| {
                        crate::paint::brand_mark(ui);
                        ui.add_space(6.0);
                        ui.label(brand_text("Verbatim"));
                        ui.add_space(18.0);

                        // Fixed-width vector step strip (NEVER shifts width across tabs!)
                        egui::Frame::new()
                            .fill(PANEL)
                            .stroke(Stroke::new(1.0_f32, BORDER))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::same(3))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 2.0;
                                    let running_cnt = self
                                        .jobs
                                        .iter()
                                        .filter(|j| j.status == JobStatus::Running)
                                        .count();
                                    let step_order = |t: ActiveTab| -> usize {
                                        match t {
                                            ActiveTab::AddAudio => 0,
                                            ActiveTab::Transcribe => 1,
                                            ActiveTab::Review => 2,
                                            ActiveTab::Export => 3,
                                            _ => 99,
                                        }
                                    };
                                    let cur_idx = step_order(self.tab);
                                    let steps = [
                                        (ActiveTab::AddAudio, "1", "Add Audio", 112.0_f32),
                                        (ActiveTab::Transcribe, "2", "Transcribe", 116.0_f32),
                                        (ActiveTab::Review, "3", "Review", 96.0_f32),
                                        (ActiveTab::Export, "4", "Export", 92.0_f32),
                                    ];
                                    for (idx, (tab, num, base_lbl, w)) in steps.iter().copied().enumerate() {
                                        let active = self.tab == tab;
                                        let enabled = match tab {
                                            ActiveTab::Review | ActiveTab::Export => has_project,
                                            _ => true,
                                        };
                                        let completed = has_project && cur_idx < 10 && idx < cur_idx;
                                        let label = if tab == ActiveTab::Transcribe && running_cnt > 0 {
                                            format!("Transcribe ({running_cnt})")
                                        } else {
                                            base_lbl.to_string()
                                        };
                                        let resp = crate::paint::step_button(
                                            ui, num, &label, active, completed, enabled, w,
                                        );
                                        if enabled && resp.clicked() {
                                            self.tab = tab;
                                        }
                                        if idx + 1 < steps.len() {
                                            let (chev_rect, _) = ui.allocate_exact_size(
                                                Vec2::new(12.0, 30.0),
                                                egui::Sense::hover(),
                                            );
                                            crate::paint::paint_chevron_right(
                                                ui.painter(),
                                                chev_rect.center(),
                                                8.0,
                                                theme::INK_4,
                                            );
                                        }
                                    }
                                });
                            });

                        // Calm ghost utility tabs on the far right (38px matching step strip)
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            for tab in [ActiveTab::Settings, ActiveTab::Models] {
                                let active = self.tab == tab;
                                let dl_cnt = self.active_downloads.len();
                                let label = if tab == ActiveTab::Models && dl_cnt > 0 {
                                    format!("Models ({dl_cnt})")
                                } else {
                                    tab.label().to_string()
                                };
                                let btn = egui::Button::new(
                                    RichText::new(label)
                                        .font(FontId::new(
                                            13.0,
                                            FontFamily::Name(theme::SEMIBOLD_FONT.into()),
                                        ))
                                        .color(if active { theme::PURPLE } else { MUTED }),
                                )
                                .fill(if active {
                                    theme::ACCENT_TINT_BG
                                } else {
                                    Color32::TRANSPARENT
                                })
                                .stroke(if active {
                                    Stroke::new(1.0_f32, theme::ACTIVE_STROKE)
                                } else {
                                    Stroke::NONE
                                })
                                .corner_radius(CornerRadius::same(9))
                                .min_size(Vec2::new(0.0, 36.0));
                                if ui.add(btn).clicked() {
                                    self.tab = tab;
                                }
                            }
                        });
                    });
                });
            });

        // New version banner
        if let Some(info) = self.update_available.clone() {
            TopBottomPanel::top("update_banner")
                .frame(
                    egui::Frame::new()
                        .fill(theme::ACCENT_TINT_BG)
                        .inner_margin(Margin::symmetric(18, 8)),
                )
                .show(ctx, |ui| {
                    theme::centered(ui, header_w, |ui| {
                        let busy = self.busy_for_update();
                        ui.horizontal(|ui| {
                            let text = match &self.update_state {
                                UpdateState::Offered => format!(
                                    "Verbatim {} is available. You have {}.",
                                    info.version,
                                    env!("CARGO_PKG_VERSION")
                                ),
                                UpdateState::Downloading(Some(f)) => format!(
                                    "Downloading Verbatim {}… {:.0}%",
                                    info.version,
                                    f * 100.0
                                ),
                                UpdateState::Downloading(None) => {
                                    format!("Downloading Verbatim {}…", info.version)
                                }
                                UpdateState::Ready(_) => format!(
                                    "Verbatim {} is ready. It installs when the current work finishes.",
                                    info.version
                                ),
                                UpdateState::Failed(e) => format!("Update failed: {e}"),
                            };
                            ui.label(RichText::new(text).color(INK));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                match &self.update_state {
                                    UpdateState::Offered | UpdateState::Failed(_) => {
                                        if ui.add(theme::secondary_button("Not Now")).clicked() {
                                            self.update_available = None;
                                            self.update_state = UpdateState::Offered;
                                        }
                                        if crate::update::can_self_update() {
                                            let label = if matches!(self.update_state, UpdateState::Failed(_)) {
                                                "Try Again"
                                            } else {
                                                "Update Now"
                                            };
                                            if ui
                                                .add(theme::primary_button(label))
                                                .on_hover_text(if busy {
                                                    "Downloads now and installs when the current work finishes. Verbatim restarts on the new version."
                                                } else {
                                                    "Downloads, installs and restarts Verbatim on the new version."
                                                })
                                                .clicked()
                                            {
                                                self.update_state = UpdateState::Downloading(None);
                                                self.update_download_rx = Some(crate::update::spawn_download(
                                                    info.version.clone(),
                                                    ctx.clone(),
                                                ));
                                            }
                                        } else if ui
                                            .add(theme::primary_button("Open Release Page"))
                                            .on_hover_text("This copy wasn't installed with the Verbatim installer, so it can't update itself.")
                                            .clicked()
                                        {
                                            ctx.open_url(egui::OpenUrl::new_tab(&info.url));
                                            self.update_available = None;
                                        }
                                    }
                                    UpdateState::Downloading(_) | UpdateState::Ready(_) => {}
                                }
                            });
                        });
                    });
                });
        }

        let show_setup = self.tab == ActiveTab::AddAudio && self.setup.visible(&self.settings);
        // Bottom Status Bar (clean project breadcrumb, no legacy names or hash paths)
        TopBottomPanel::bottom("verbatim_status_bar")
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(18, 9)),
            )
            .show(ctx, |ui| {
                theme::centered(ui, max_content_w, |ui| {
                    ui.horizontal(|ui| {
                        let (display_status, tooltip) =
                            if let Some(proj) = self.workbench.project.as_ref() {
                                let clean_name = proj
                                    .title
                                    .split('·')
                                    .next()
                                    .map(|s| s.trim())
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(&proj.title);
                                let full = proj
                                    .path
                                    .as_ref()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_else(|| self.status_line.clone());
                                (format!("Project  ›  {clean_name}"), full)
                            } else {
                                (
                                    ellipsize_middle(&self.status_line, 76),
                                    self.status_line.clone(),
                                )
                            };
                        ui.label(muted(display_status)).on_hover_text(tooltip);
                        if show_setup {
                            return;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let model_spec =
                                crate::models::find_spec(&self.settings.default_model_id);
                            let model_display = model_spec
                                .as_ref()
                                .map(|s| s.name)
                                .unwrap_or(self.settings.default_model_id.as_str());
                            let model_ready = self.settings.default_backend
                                == crate::models::AsrBackend::OpenAiApi
                                || model_spec
                                    .as_ref()
                                    .map(|s| crate::models::is_model_installed(s))
                                    .unwrap_or(true);
                            if model_ready {
                                let accel = if cfg!(feature = "vulkan")
                                    && self.settings.use_gpu
                                    && self.settings.default_backend
                                        == crate::models::AsrBackend::WhisperCpp
                                {
                                    "Whisper.cpp · Vulkan GPU"
                                } else {
                                    self.settings.default_backend.label()
                                };
                                ui.label(muted(format!("{accel} · {model_display}")));
                            } else {
                                ui.label(
                                    RichText::new(format!(
                                        "Model Not Installed · {model_display}"
                                    ))
                                    .size(12.5)
                                    .color(theme::YELLOW),
                                );
                            }
                        });
                    });
                });
            });

        // Main Content Area (consistent 16px top/bottom breathing room across ALL tabs)
        CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(18, 16)),
            )
            .show(ctx, |ui| {
                theme::centered(ui, max_content_w, |ui| match self.tab {
                ActiveTab::AddAudio if show_setup => {
                    match self.setup.show(ui, &self.settings, &self.active_downloads) {
                        SetupAction::None => {}
                        SetupAction::Start { include_ffmpeg } => self.start_setup(include_ffmpeg),
                        SetupAction::Cancel(id) => {
                            let _ = self.worker.cmd_tx.send(WorkerCommand::CancelDownload(id));
                        }
                        SetupAction::OpenProject => self.open_project_file_dialog(),
                    }
                }
                ActiveTab::AddAudio => {
                    let last_title = self.workbench.project.as_ref().map(|p| p.title.clone());
                    let last_path = self
                        .workbench
                        .project
                        .as_ref()
                        .and_then(|p| p.path.clone());
                    match show_add_audio_view(
                        ui,
                        &mut self.add_audio_mode,
                        &self.settings,
                        last_title.as_deref(),
                        last_path.as_ref(),
                        &mut self.recorder_view,
                        &mut self.recorder,
                    ) {
                        AddAudioAction::None => {}
                        AddAudioAction::PickFiles => self.open_file_picker_for_new_recording(),
                        AddAudioAction::OpenUrlImport => self.url_dialog.open = true,
                        AddAudioAction::OpenProjectFile => self.open_project_file_dialog(),
                        AddAudioAction::OpenPath(p) => self.open_project_path(p),
                        AddAudioAction::GoToModels => self.tab = ActiveTab::Models,
                        AddAudioAction::Recorder(rec_act) => match rec_act {
                            RecorderAction::None => {}
                            RecorderAction::StartRecording => {
                                let dev = self
                                    .recorder_view
                                    .devices
                                    .get(self.recorder_view.selected_device);
                                match self.recorder.start(dev) {
                                    Ok(name) => {
                                        self.status_line = format!("Recording from {name}");
                                    }
                                    Err(e) => {
                                        self.status_line =
                                            format!("Could not start recording: {e}");
                                    }
                                }
                            }
                            RecorderAction::StopAndTranscribe {
                                title,
                                samples,
                                diarize,
                                speaker_count,
                            } => {
                                let _ = self.worker.cmd_tx.send(
                                    WorkerCommand::TranscribeRecordedAudio {
                                        title,
                                        samples,
                                        settings: self.settings.clone(),
                                        diarize,
                                        speaker_count,
                                    },
                                );
                                self.status_line = "Transcribing recorded audio...".to_string();
                                self.tab = ActiveTab::Transcribe;
                            }
                            RecorderAction::TriggerLiveChunk(samples) => {
                                let _ = self.worker.cmd_tx.send(
                                    WorkerCommand::LiveTranscribeChunk {
                                        samples,
                                        settings: self.settings.clone(),
                                    },
                                );
                            }
                            RecorderAction::StatusMessage(m) => self.status_line = m,
                        },
                    }
                }
                ActiveTab::Transcribe => {
                    match show_queue_view(ui, &self.jobs) {
                        QueueAction::None => {}
                        QueueAction::OpenNewRecording => self.open_file_picker_for_new_recording(),
                        QueueAction::OpenUrlImport => self.url_dialog.open = true,
                        QueueAction::OpenProjectFile => self.open_project_file_dialog(),
                        QueueAction::OpenPath(p) => self.open_project_path(p),
                        QueueAction::CancelJob(id) => {
                            let _ = self.worker.cmd_tx.send(WorkerCommand::CancelJob(id));
                            self.status_line = "Canceling transcription...".to_string();
                        }
                        QueueAction::RetryJob(id) => {
                            if let Some(job) = self.jobs.iter().find(|j| j.id == id).cloned() {
                                let mut fresh = job;
                                fresh.id = uuid::Uuid::new_v4().to_string();
                                fresh.error = None;
                                fresh.progress = 0.0;
                                self.enqueue_jobs(vec![fresh], false);
                            }
                        }
                        QueueAction::DeleteJob(id) => {
                            self.jobs.retain(|j| j.id != id);
                            let _ = self.storage.delete_job(&id);
                        }
                    }
                }
                ActiveTab::Review => match self.workbench.show(ui, &mut self.player) {
                    WorkbenchAction::None => {}
                    WorkbenchAction::OpenNewRecording => self.open_file_picker_for_new_recording(),
                    WorkbenchAction::OpenProjectDialog => self.open_project_file_dialog(),
                    WorkbenchAction::OpenVoiceCount => {
                        if let Some(project) = &self.workbench.project {
                            let per_track = !project.numbered_tracks().is_empty();
                            self.voice_count_dialog.per_track = per_track;
                            self.voice_count_dialog.count = if per_track { 0 } else { project.expected_speakers };
                        }
                        self.voice_count_dialog.open = true;
                    }
                    WorkbenchAction::OpenExport => {
                        self.tab = ActiveTab::Export;
                    }
                    WorkbenchAction::CloseProject => {
                        if self.close_project() {
                            self.status_line = "Closed the project.".into();
                        }
                    }
                    WorkbenchAction::DeleteProject => self.confirm_delete_project = true,
                    WorkbenchAction::StatusMessage(msg) => {
                        self.status_line = msg;
                    }
                },
                ActiveTab::Export => {
                    match show_export_view(
                        ui,
                        &mut self.export_opts,
                        self.workbench.project.as_ref(),
                    ) {
                        ExportViewAction::None => {}
                        ExportViewAction::GoToAddAudio => self.tab = ActiveTab::AddAudio,
                        ExportViewAction::StatusMessage(msg) => self.status_line = msg,
                    }
                }
                ActiveTab::Models => {
                    match show_models_view(
                        ui,
                        &self.settings,
                        &self.active_downloads,
                        !self.setup.queue.is_empty(),
                    ) {
                        ModelsAction::None => {}
                        ModelsAction::ChooseModel(id) => {
                            self.setup.choose_model(id, &self.settings);
                            self.tab = ActiveTab::AddAudio;
                        }
                        ModelsAction::Download(model_id) => self.start_download(&model_id),
                        ModelsAction::CancelDownload(model_id) => {
                            let _ = self
                                .worker
                                .cmd_tx
                                .send(WorkerCommand::CancelDownload(model_id));
                        }
                        ModelsAction::ImportCustomGgml => {
                            if let Some(src) = rfd::FileDialog::new()
                                .set_title("Import Custom Whisper GGML Model")
                                .add_filter("GGML Model", &["bin", "gguf"])
                                .pick_file()
                            {
                                let dest_dir = models_dir().join("custom");
                                let _ = std::fs::create_dir_all(&dest_dir);
                                if let Some(name) = src.file_name() {
                                    let dest = dest_dir.join(name);
                                    match std::fs::copy(&src, &dest) {
                                        Ok(_) => {
                                            self.refresh_default_model();
                                            self.status_line =
                                                format!("Imported custom model {}", dest.display());
                                        }
                                        Err(e) => {
                                            self.status_line = format!("Import failed: {e}");
                                        }
                                    }
                                }
                            }
                        }
                        ModelsAction::SetDefaultModel { backend, model_id } => {
                            self.settings.default_backend = backend;
                            self.settings.default_model_id = model_id.clone();
                            let _ = self.storage.save_settings(&self.settings);
                            self.status_line = format!("Default model set to '{model_id}'.");
                        }
                        ModelsAction::StatusMessage(m) => {
                            self.refresh_default_model();
                            self.status_line = m;
                        }
                    }
                }
                ActiveTab::Settings => {
                    if show_settings_view(ui, &mut self.settings) {
                        self.settings.playback_speed = self.player.speed;
                        let _ = self.storage.save_settings(&self.settings);
                        self.worker
                            .configure_folder_watch(&self.settings.folder_watch);
                    }
                }
            });
            });

        // Drag-and-drop visual overlay
        let hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovering_files {
            let screen = ctx.screen_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("drop_overlay"),
            ));
            painter.rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(14, 15, 20, 210));
            painter.rect_stroke(
                screen.shrink(28.0),
                18.0,
                Stroke::new(2.0, PURPLE),
                egui::StrokeKind::Inside,
            );
            painter.text(
                screen.center(),
                egui::Align2::CENTER_CENTER,
                "Drop Audio, Video, or Project File to Open",
                FontId::new(22.0, FontFamily::Name(theme::BOLD_FONT.into())),
                INK,
            );
        }

        // Modals
        if let Some(mut dlg) = self.new_job_dialog.take() {
            if let Some(jobs) = dlg.show(ctx, &self.settings) {
                dlg.remember_tracks(&mut self.settings);
                let _ = self.storage.save_settings(&self.settings);
                self.enqueue_jobs(jobs, false);
            }
            if dlg.open {
                self.new_job_dialog = Some(dlg);
            }
        }

        if let Some(new_count) = self.voice_count_dialog.show(ctx) {
            if let Some(proj) = self.workbench.project.clone() {
                self.reclustering = true;
                self.status_line = "Rebuilding voice groups in background...".to_string();
                let _ = self.worker.cmd_tx.send(WorkerCommand::ReclusterProject {
                    project: proj,
                    new_speaker_count: new_count,
                    threads: self.settings.cpu_threads,
                    gpu: self.settings.use_gpu,
                });
            }
        }

        if let Some(url) = self.url_dialog.show(ctx) {
            self.handle_url_import(url);
        }

        if self.confirm_delete_project {
            self.show_delete_confirmation(ctx);
        }

        // Pixel-perfect native GPU screenshot capture when invoked with `--screenshot=PATH`
        if let Some(ref out_path) = self.screenshot_path.clone() {
            self.screenshot_frames += 1;
            if self.screenshot_frames == 4 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
            }
            let captured = ctx.input(|i| {
                i.raw.events.iter().find_map(|e| match e {
                    egui::Event::Screenshot { image, .. } => Some(image.clone()),
                    _ => None,
                })
            });
            if let Some(img) = captured {
                let w = img.size[0] as u32;
                let h = img.size[1] as u32;
                let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                if let Some(buf) = image::RgbaImage::from_raw(w, h, rgba) {
                    let _ = buf.save(out_path);
                }
                self.screenshot_path = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint();
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.player.stop();
        self.recorder.stop();
        self.workbench.save_project();
        self.settings.playback_speed = self.player.speed;
        let _ = self.storage.save_settings(&self.settings);
    }
}

fn ellipsize_middle(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars || max_chars < 10 {
        return s.to_string();
    }
    let keep_head = max_chars / 3;
    let keep_tail = max_chars - keep_head - 1;
    let head: String = chars[..keep_head].iter().collect();
    let tail: String = chars[chars.len() - keep_tail..].iter().collect();
    format!("{head}…{tail}")
}
