pub mod add_audio;
pub mod components;
pub mod dialogs;
pub mod export_view;
mod logos;
mod model_picker;
pub mod models_view;
pub mod queue;
pub mod recorder_view;
pub mod settings_view;
mod setup;
mod tracks;
pub mod wordpacks_view;
pub mod workbench;

use crate::audio::player::AudioPlayer;
use crate::audio::recorder::LiveRecorder;
use crate::models::download::DownloadProgress;
use crate::models::models_dir;
use crate::project::export::ExportOptions;
use crate::project::Project;
use crate::storage::{AppSettings, JobStatus, Storage, TranscriptionJobRecord};
use crate::theme::{
    self, install_fonts_and_theme, muted, BG, INK, MUTED, PURPLE,
};
use crate::ui::add_audio::{show_add_audio_view, AddAudioAction};
use crate::ui::dialogs::{NewTranscriptionDialog, UrlImportDialog, VoiceCountDialog};
use crate::ui::export_view::{show_export_view, ExportViewAction};
use crate::ui::models_view::{show_models_view, ModelsAction, NvidiaStatus};
use crate::ui::queue::{show_queue_view, QueueAction};
use crate::ui::recorder_view::{RecorderAction, RecorderViewState};
use crate::ui::settings_view::show_settings_view;
use crate::ui::setup::{Setup, SetupAction};
use crate::ui::workbench::{WorkbenchAction, WorkbenchState};
use crate::worker::{is_supported_media, WorkerCommand, WorkerEvent, WorkerHandle};
use eframe::egui;
use egui::{
    Align, CentralPanel, Color32, Context, FontFamily, FontId, Key, Layout, Margin,
    RichText, Stroke, TopBottomPanel, Vec2,
};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

/// Copies a custom Whisper model into `dest_dir` through a temporary file, so a
/// failed copy never shows up as a usable model. Never replaces an existing one.
fn import_custom_model(src: &std::path::Path, dest_dir: &std::path::Path) -> anyhow::Result<PathBuf> {
    let name = src.file_name().ok_or_else(|| anyhow::anyhow!("Choose a model file"))?;
    std::fs::create_dir_all(dest_dir)?;
    let dest = dest_dir.join(name);
    // Custom models are listed by name without extension, so same.bin and same.gguf would clash.
    let stem = src.file_stem().map(|s| s.to_string_lossy().to_lowercase());
    let same_name = std::fs::read_dir(dest_dir).into_iter().flatten().flatten().any(|e| {
        let p = e.path();
        p.file_stem().map(|s| s.to_string_lossy().to_lowercase()) == stem
            && p.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("bin") || x.eq_ignore_ascii_case("gguf"))
    });
    if dest.exists() || same_name {
        anyhow::bail!(
            "A custom model named {} is already imported. Delete or rename it first.",
            name.to_string_lossy()
        );
    }
    let part = dest_dir.join(format!("{}.part", name.to_string_lossy()));
    let copied = std::fs::copy(src, &part).and_then(|_| {
        // Copying keeps a read-only flag, which would block the flush below and later deletes.
        let mut perms = std::fs::metadata(&part)?.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        std::fs::set_permissions(&part, perms)?;
        // Flushing needs write access on Windows.
        std::fs::OpenOptions::new().write(true).open(&part)?.sync_all()?;
        std::fs::rename(&part, &dest)
    });
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&part);
        return Err(e.into());
    }
    Ok(dest)
}

#[test]
fn custom_model_import_never_replaces_or_leaves_partial_files() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let src = dir.path().join("my-model.bin");
    std::fs::write(&src, vec![7u8; 4096])?;
    let dest_dir = dir.path().join("custom");
    let dest = import_custom_model(&src, &dest_dir)?;
    assert_eq!(std::fs::read(&dest)?, vec![7u8; 4096]);
    std::fs::write(&src, vec![9u8; 4096])?;
    assert!(import_custom_model(&src, &dest_dir).is_err());
    assert_eq!(std::fs::read(&dest)?, vec![7u8; 4096]);
    assert!(import_custom_model(&dir.path().join("missing.bin"), &dest_dir).is_err());
    // Same name with the other extension would list as a second "custom:my-model".
    let gguf = dir.path().join("My-Model.gguf");
    std::fs::write(&gguf, b"gguf")?;
    assert!(import_custom_model(&gguf, &dest_dir).is_err());
    let names: Vec<_> = std::fs::read_dir(&dest_dir)?.flatten().map(|e| e.file_name()).collect();
    assert_eq!(names, vec![std::ffi::OsString::from("my-model.bin")]);
    // A read-only source still imports, and the copy can be deleted later.
    let ro = dir.path().join("locked.bin");
    std::fs::write(&ro, b"ro")?;
    let mut perms = std::fs::metadata(&ro)?.permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&ro, perms)?;
    let copy = import_custom_model(&ro, &dest_dir)?;
    assert!(!std::fs::metadata(&copy)?.permissions().readonly());
    Ok(())
}

/// Whether the default engine can run: no model chosen (the last one was
/// deleted) is not ready, and custom models are checked on disk.
fn default_model_ready(settings: &AppSettings) -> bool {
    use crate::models::AsrBackend;
    if settings.default_backend == AsrBackend::OpenAiApi {
        return true;
    }
    !settings.default_model_id.is_empty()
        && match crate::models::find_spec(&settings.default_model_id) {
            Some(spec) => crate::models::is_model_installed(&spec),
            None => crate::models::model_ready(settings.default_backend, &settings.default_model_id),
        }
}

#[test]
fn status_bar_never_calls_a_missing_model_ready() {
    let mut s = AppSettings::default();
    s.default_backend = crate::models::AsrBackend::WhisperCpp;
    s.default_model_id.clear();
    assert!(!default_model_ready(&s));
    s.default_model_id = "custom:no-such-model-9f3a".into();
    assert!(!default_model_ready(&s));
    s.default_backend = crate::models::AsrBackend::OpenAiApi;
    assert!(default_model_ready(&s));
}

/// What to do about a job whose model is gone. Models lists only what it still offers.
fn missing_model_message(model_id: &str) -> String {
    match crate::models::find_spec(model_id) {
        Some(spec) if spec.is_offered() => format!("{} first.", models_view::install_hint(spec.name)),
        Some(spec) => format!(
            "{} is no longer offered. Add the file again in New Project and choose another model.",
            models_view::display_name(&spec)
        ),
        None => "This job's model is missing. Add the file again in New Project and choose another model.".into(),
    }
}

#[test]
fn a_missing_model_message_never_sends_people_to_an_unlisted_model() {
    let offered = missing_model_message(crate::models::RECOMMENDED_ASR_ID);
    assert_eq!(offered, "Download Parakeet TDT 0.6B v2 in Models first.");
    for id in ["whisper-small", "custom:gone"] {
        let text = missing_model_message(id);
        assert!(text.contains("New Project") && !text.contains("in Models"), "{text}");
    }
}

/// Status text after a drop, naming what Verbatim couldn't open.
fn drop_message(media: &[PathBuf], skipped: &[PathBuf]) -> String {
    let name = |p: &PathBuf| p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned();
    match (media.len(), skipped) {
        (_, []) => String::new(),
        (_, [one]) if !one.exists() => format!("File not found: {}", name(one)),
        (0, [one]) if one.is_dir() => format!(
            "{} is a folder. Drop the audio or video files inside it, or use Folder Watch in Settings.",
            name(one)
        ),
        (0, [one]) => format!("Verbatim can't open {}. Drop audio, video or a project file.", name(one)),
        (0, many) => format!("None of the {} items could be opened.", many.len()),
        (_, [one]) => format!("Skipped {}, which isn't an audio or video file.", name(one)),
        (_, many) => format!("Skipped {} items that are missing or unsupported.", many.len()),
    }
}

#[test]
fn drops_explain_what_was_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let clip = PathBuf::from("a.mp3");
    let missing = dir.path().join("missing.wav");
    assert!(drop_message(&[], &[missing.clone()]).contains("not found"));
    assert!(drop_message(&[clip.clone()], &[missing]).contains("not found"));
    let notes = dir.path().join("notes.txt");
    std::fs::write(&notes, "").unwrap();
    assert_eq!(drop_message(&[clip.clone()], &[]), "");
    assert!(drop_message(&[], &[notes.clone()]).contains("can't open notes.txt"));
    assert!(drop_message(&[], &[dir.path().to_path_buf()]).contains("is a folder"));
    assert!(drop_message(&[], &[notes.clone(), notes.clone()]).contains("None of the 2"));
    assert!(drop_message(&[clip.clone()], &[notes.clone()]).contains("Skipped notes.txt"));
    assert!(drop_message(&[clip], &[notes.clone(), notes]).contains("Skipped 2 items"));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    AddAudio,
    Record,
    Transcribe,
    Review,
    Export,
    WordPacks,
    Models,
    Settings,
}

pub struct VerbatimApp {
    tab: ActiveTab,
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
    /// Why the last download of a model failed, until it is tried again.
    download_errors: HashMap<String, String>,
    setup: Setup,
    word_packs: wordpacks_view::WordPacksView,

    // Dialogs
    new_job_dialogs: VecDeque<NewTranscriptionDialog>,
    submitted_downloads: HashMap<String, PathBuf>,
    next_open_check: std::time::Instant,
    voice_count_dialog: VoiceCountDialog,
    url_dialog: UrlImportDialog,
    /// A URL import downloading in the background.
    url_import_rx: Option<std::sync::mpsc::Receiver<crate::url_import::ImportResult>>,
    /// A custom Whisper model being copied into the models folder.
    custom_import_rx: Option<std::sync::mpsc::Receiver<Result<PathBuf, String>>>,

    // Status footer
    status_line: String,
    notice: Notice,
    reclustering: Option<(PathBuf, Vec<u8>)>,
    screenshot_path: Option<PathBuf>,
    screenshot_frames: u32,

    /// A project or job waiting for the user to confirm its deletion.
    confirm_delete: Option<PendingDelete>,
    update_rx: Option<std::sync::mpsc::Receiver<crate::update::UpdateInfo>>,
    /// Background NVIDIA GPU detection, started once at launch.
    nvidia_rx: Option<std::sync::mpsc::Receiver<Option<crate::models::gpu_pack::NvidiaGpu>>>,
    nvidia_gpu: Option<crate::models::gpu_pack::NvidiaGpu>,
    nvidia_dialog: crate::ui::dialogs::NvidiaPackDialog,
    update_available: Option<crate::update::UpdateInfo>,
    update_state: UpdateState,
    update_download_rx: Option<std::sync::mpsc::Receiver<crate::update::InstallProgress>>,
    /// The taskbar-sized window icon is set on the first frame.
    native_icons_set: bool,
}

fn download_name(id: &str) -> String {
    crate::models::find_spec(id).map_or_else(|| id.to_string(), |m| models_view::display_name(&m).to_string())
}

/// What the delete confirmation will act on.
struct PendingDelete {
    title: String,
    /// The project file and what moves to the Recycle Bin (the file or its whole folder).
    project: Option<(PathBuf, PathBuf)>,
    /// Set when asked from a Transcribe row, which can also just leave the list.
    job_id: Option<String>,
    /// The job saved a transcript that has since been moved or deleted.
    file_missing: bool,
}

/// Progress of the in-app update offered in the banner.
enum UpdateState {
    Offered,
    Downloading(Option<f32>),
    /// Verified installer waiting for running work to finish.
    Ready(PathBuf),
    /// The installer has started; Verbatim is closing.
    Installing,
    Failed(String),
}

/// A download that ends without a result (its thread died) must not leave the
/// bar on "Downloading" with no buttons; offer Try Again instead.
fn settle_ended_download(state: &mut UpdateState) {
    if matches!(state, UpdateState::Downloading(_)) {
        *state = UpdateState::Failed("The download stopped unexpectedly.".into());
    }
}

#[test]
fn a_download_that_dies_offers_try_again() {
    let mut state = UpdateState::Downloading(Some(0.4));
    settle_ended_download(&mut state);
    assert!(matches!(state, UpdateState::Failed(_)));
    let mut ready = UpdateState::Ready(PathBuf::from("setup.exe"));
    settle_ended_download(&mut ready);
    assert!(matches!(ready, UpdateState::Ready(_)));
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
                    "record" => ActiveTab::Record,
                    "transcribe" => ActiveTab::Transcribe,
                    "review" if workbench.project.is_some() => ActiveTab::Review,
                    "export" if workbench.project.is_some() => ActiveTab::Export,
                    "word-packs" | "word-packs-open" => ActiveTab::WordPacks,
                    "models" => ActiveTab::Models,
                    "settings" => ActiveTab::Settings,
                    _ => ActiveTab::AddAudio,
                };
            } else if let Some(p) = arg.strip_prefix("--screenshot=") {
                screenshot_path = Some(PathBuf::from(p));
            }
        }

        // Opt-out: on by default. The installer's checkbox applies once; Settings changes it later.
        // A test copy with its own data folder leaves the installed app's choice for it to take.
        let installer_choice = if crate::models::data_dir_override().is_some() {
            None
        } else {
            crate::update::take_installer_choice()
        };
        if let Some(choice) = installer_choice {
            settings.check_for_updates = choice;
            let _ = storage.save_settings(&settings);
        }
        // Skipped for screenshot runs.
        let update_rx = (settings.check_for_updates && screenshot_path.is_none())
            .then(|| crate::update::spawn_check(cc.egui_ctx.clone()));
        // Screenshots detect inline (a few milliseconds) and never show the install prompt.
        let nvidia_gpu = screenshot_path.is_some().then(crate::models::gpu_pack::detect_nvidia_gpu).flatten();
        let nvidia_rx = screenshot_path.is_none().then(|| {
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = cc.egui_ctx.clone();
            let _ = std::thread::Builder::new().name("gpu-detect".into()).spawn(move || {
                let _ = tx.send(crate::models::gpu_pack::detect_nvidia_gpu());
                ctx.request_repaint();
            });
            rx
        });

        let mut app = Self {
            tab: initial_tab,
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
            download_errors: HashMap::new(),
            setup: Setup::default(),
            word_packs: wordpacks_view::WordPacksView::new(std::env::args().any(|a| a == "--tab=word-packs-open")),
            new_job_dialogs: VecDeque::new(),
            submitted_downloads: HashMap::new(),
            next_open_check: std::time::Instant::now(),
            voice_count_dialog: VoiceCountDialog::default(),
            url_dialog: UrlImportDialog::default(),
            url_import_rx: None,
            custom_import_rx: None,
            status_line,
            notice: Notice::default(),
            reclustering: None,
            screenshot_path,
            screenshot_frames: 0,
            confirm_delete: None,
            update_rx,
            nvidia_rx,
            nvidia_gpu,
            nvidia_dialog: Default::default(),
            update_available: None,
            update_state: UpdateState::Offered,
            update_download_rx: None,
            native_icons_set: false,
        };
        // A double-clicked project or recording, passed by Explorer.
        app.open_paths(crate::launch_paths(std::env::args().skip(1)));
        app
    }

    fn request_project_deletion(&mut self) {
        let Some(proj) = self.workbench.project.as_ref() else { return };
        let Some(file) = proj.path.clone() else {
            self.status_line = "This project has no saved file.".into();
            return;
        };
        match crate::project::deletion_target(&file, &crate::models::projects_dir()) {
            Ok(target) => {
                self.confirm_delete = Some(PendingDelete { title: proj.title.clone(), project: Some((file, target)), job_id: None, file_missing: false })
            }
            Err(e) => self.status_line = format!("Could not check the project file: {e}"),
        }
    }

    /// A row's Delete on the Projects page. Running jobs are canceled first, in the row.
    fn request_job_deletion(&mut self, id: &str) {
        let Some(job) = self.jobs.iter().find(|j| j.id == id) else { return };
        let file = job.project_path.as_ref().map(PathBuf::from).filter(|p| p.is_file());
        let project = match file.map(|f| crate::project::deletion_target(&f, &crate::models::projects_dir()).map(|t| (f, t))) {
            Some(Ok(pair)) => Some(pair),
            Some(Err(e)) => {
                self.status_line = format!("Could not check the project file: {e}");
                return;
            }
            None => None,
        };
        let file_missing = project.is_none() && job.project_path.is_some();
        self.confirm_delete = Some(PendingDelete { title: job.title.clone(), project, job_id: Some(id.to_string()), file_missing });
    }

    fn show_delete_confirmation(&mut self, ctx: &Context) {
        let Some(pending) = self.confirm_delete.as_ref() else { return };
        let title = pending.title.clone();
        let from_list = pending.job_id.is_some();
        let nothing_on_disk = if pending.file_missing {
            "Its project file was moved or deleted, so nothing on disk changes."
        } else {
            "No transcript was saved for it, so nothing on disk changes."
        };
        let detail = match &pending.project {
            Some((file, target)) if target == &std::path::absolute(file).unwrap_or_else(|_| file.clone()) => Some(format!(
                "Only {} moves to the Recycle Bin. Other files in its folder stay where they are.",
                file.file_name().unwrap_or_default().to_string_lossy()
            )),
            Some(_) => Some("Its folder, including the transcript and the audio Verbatim copied, moves to the Recycle Bin.".to_string()),
            None => None,
        };

        #[derive(PartialEq)]
        enum Choice { Delete, ListOnly, Cancel }
        let mut choice = None;
        let has_files = detail.is_some();
        let close = components::modal_shell(
            ctx,
            if has_files { "Delete Project" } else { "Remove Transcription" },
            &if has_files { format!("Delete “{title}”?") } else { format!("Remove “{title}” from the list?") },
            None,
            460.0,
            |ui| {
                match &detail {
                    Some(d) => {
                        ui.label(RichText::new(d).color(INK));
                        ui.add_space(4.0);
                        ui.label(muted("You can restore it from the Recycle Bin."));
                    }
                    None => {
                        ui.label(RichText::new(nothing_on_disk).color(INK));
                    }
                }
                components::modal_footer(ui, |ui| {
                    let label = if has_files { "Delete" } else { "Remove" };
                    if ui.add(theme::danger_button(label).min_size(Vec2::new(96.0, 36.0))).clicked() {
                        choice = Some(Choice::Delete);
                    }
                    if ui.add(theme::secondary_button("Cancel").min_size(Vec2::new(86.0, 36.0))).clicked() {
                        choice = Some(Choice::Cancel);
                    }
                    if has_files && from_list {
                        ui.add_space(8.0);
                        if ui
                            .add(components::ghost_button("Remove from List Only", MUTED))
                            .on_hover_text("Keep the project files and hide this row")
                            .clicked()
                        {
                            choice = Some(Choice::ListOnly);
                        }
                    }
                });
            },
        );
        if close || choice == Some(Choice::Cancel) {
            self.confirm_delete = None;
            return;
        }
        let Some(choice) = choice else { return };
        let Some(pending) = self.confirm_delete.take() else { return };
        match (choice, pending.project) {
            (Choice::Delete, Some((file, target))) => self.delete_project(file, target),
            (_, _) => {
                if let Some(id) = pending.job_id {
                    self.remove_job(&id);
                    self.status_line = format!("Removed “{title}” from the list.");
                }
            }
        }
    }

    /// Drops a job from the list and the database; a waiting job is canceled so it never runs unseen.
    fn remove_job(&mut self, id: &str) {
        if self.jobs.iter().any(|j| j.id == id && j.status == JobStatus::Queued) {
            let _ = self.worker.cmd_tx.send(WorkerCommand::CancelJob(id.to_string()));
        }
        self.jobs.retain(|j| j.id != id);
        let _ = self.storage.delete_job(id);
    }

    /// Saves and closes the open project. Returns false if saving failed.
    fn close_project(&mut self) -> bool {
        if !self.workbench.save_before_leaving() {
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

    /// Moves a project to the Recycle Bin, closing it first if it is open.
    fn delete_project(&mut self, project_file: PathBuf, target: PathBuf) {
        let current = crate::project::deletion_target(&project_file, &crate::models::projects_dir());
        if current.as_ref().ok() != Some(&target) {
            self.status_line = "Project files changed. Check the folder and try again.".into();
            return;
        }
        let is_open = self.workbench.project.as_ref().and_then(|p| p.path.as_ref()) == Some(&project_file);
        // Release the audio first, but keep the editor and undo history if Windows refuses the move.
        if is_open {
            self.player.stop();
        }
        match crate::project::move_to_recycle_bin(&target) {
            Ok(()) => {
                if is_open {
                    self.workbench = WorkbenchState::default();
                    self.settings.last_project_path = None;
                    let _ = self.storage.save_settings(&self.settings);
                    if matches!(self.tab, ActiveTab::Review | ActiveTab::Export) {
                        self.tab = ActiveTab::AddAudio;
                    }
                }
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
                self.status_line = "Moved the project to the Recycle Bin.".into();
            }
            Err(e) => {
                self.status_line = format!("Couldn't delete the project: {e}");
            }
        }
    }

    /// Dropped files, files passed at launch, and files opened while already running.
    fn open_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let is_project = |p: &PathBuf| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("vdesk") || e.eq_ignore_ascii_case("json"))
        };
        let (projects, others): (Vec<_>, Vec<_>) = paths.into_iter().partition(is_project);
        let (media, skipped): (Vec<PathBuf>, Vec<PathBuf>) =
            others.into_iter().partition(|p| p.is_file() && is_supported_media(p));
        let message = drop_message(&media, &skipped);
        if !message.is_empty() {
            self.status_line = message;
        }
        if !media.is_empty() {
            self.new_job_dialogs.push_back(NewTranscriptionDialog::open_for_files(media, &self.settings));
        }
        match projects.as_slice() {
            [] => {}
            [one] => self.open_project_path(one.clone()),
            _ => self.status_line = "Open one project at a time.".into(),
        }
    }

    fn open_project_path(&mut self, path: PathBuf) {
        if !self.workbench.save_before_leaving() {
            self.status_line = format!("Could not switch projects. {}", self.workbench.save_status);
            return;
        }
        match Project::open_or_import(&path) {
            Ok(proj) => {
                let path = proj.path.clone().unwrap_or(path);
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
                crate::worker::MEDIA_EXTENSIONS,
            )
            .pick_files()
        {
            if !files.is_empty() {
                self.new_job_dialogs.push_back(NewTranscriptionDialog::open_for_files(files, &self.settings));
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
                self.status_line = missing_model_message(&job.model_id);
                return;
            }
            // The worker runs one transcription at a time; progress marks it Running.
            job.status = JobStatus::Queued;
            job.stage = "Waiting for earlier jobs...".to_string();
            let auto_export = if from_watch {
                Some(self.settings.folder_watch.clone())
            } else {
                None
            };
            let command = WorkerCommand::RunJob {
                job: job.clone(),
                settings: self.settings.clone(),
                auto_export,
            };
            self.start_job(job, command, !from_watch);
        }
    }

    fn start_job(&mut self, mut job: TranscriptionJobRecord, command: WorkerCommand, show_queue: bool) {
        self.status_line = if self.worker.cmd_tx.send(command).is_ok() {
            format!("Queued transcription: {}", job.title)
        } else {
            job.status = JobStatus::Failed;
            job.stage = "Failed".into();
            job.finished_at = Some(chrono::Utc::now());
            job.error = Some("Transcription worker unavailable".into());
            "Transcription worker unavailable".into()
        };
        if let Err(e) = self.storage.upsert_job(&job) {
            self.status_line = format!("Could not save queue entry: {e}");
        }
        self.jobs.insert(0, job);
        // Folder Watch must not pull the user away from a transcript they are editing.
        if show_queue {
            self.tab = ActiveTab::Transcribe;
        }
    }

    fn start_setup(&mut self, include_ffmpeg: bool) {
        self.setup.start(include_ffmpeg);
        if let Some(model) = self.setup.queue.front() {
            self.start_download(model.id);
        }
    }

    /// Asks about the NVIDIA GPU pack once, when a supported GPU is found and the
    /// pack is neither installed nor downloading.
    fn poll_nvidia_detection(&mut self) {
        let Some(rx) = &self.nvidia_rx else { return };
        let Ok(gpu) = rx.try_recv() else { return };
        self.nvidia_rx = None;
        self.nvidia_gpu = gpu.clone();
        let Some(gpu) = gpu else { return };
        let pack_id = crate::models::NVIDIA_PACK_ID;
        let installed = crate::models::gpu_pack::is_installed();
        if gpu.supported()
            && !installed
            // A "yes" whose download never finished is asked again.
            && self.settings.nvidia_pack_choice != Some(false)
            && !self.active_downloads.contains_key(pack_id)
        {
            self.nvidia_dialog.gpu = Some(gpu);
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
        self.download_errors.remove(id);
        self.status_line = format!("Downloading {}…", models_view::display_name(&model));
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
                    if let Some(path) = self.submitted_downloads.remove(&job.id) {
                        crate::url_import::finish_download(&path);
                    }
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
                    // Keep the file on disk for this job's Retry action.
                    self.submitted_downloads.remove(&job_id);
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
                        j.finished_at = Some(chrono::Utc::now());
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
                    let original = self.reclustering.take();
                    let current = self.workbench.project.as_ref().and_then(|p| p.revision().ok());
                    if original.is_none() || original != current || self.workbench.editing_row.is_some() {
                        self.status_line = "Project changed. Kept your edits and skipped regrouping.".into();
                    } else if let Err(e) = project.save() {
                        self.status_line = format!("Could not save new voice groups: {e}");
                    } else {
                        // Regrouping replaces every line; keep one undo step back to the old groups.
                        let before = self.workbench.project.as_ref().map(|p| (p.rows.clone(), p.names.clone()));
                        self.workbench.load_project(project, &mut self.player);
                        if let Some((rows, names)) = before {
                            crate::ui::workbench::push_undo(&mut self.workbench.undo_stack, crate::project::EditAction::ReplaceProject {
                                rows,
                                names,
                                active: self.workbench.active_speaker,
                                assign: self.workbench.assign_speaker,
                                filter: None,
                            });
                        }
                        self.status_line = format!("{message} Undo restores the previous groups.");
                    }
                }
                WorkerEvent::ReclusterFailed { error } => {
                    self.reclustering = None;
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
                        self.status_line = format!("Installed {}.", download_name(&model_id));
                    }
                }
                WorkerEvent::DownloadFailed { model_id, error } => {
                    self.active_downloads.remove(&model_id);
                    if self.setup.queue.front().is_some_and(|m| m.id == model_id) {
                        self.setup.stop(&self.settings);
                        self.setup.error = Some(format!("{}. Choose a download option to resume.", error.trim_end_matches('.')));
                    }
                    self.status_line = format!("Couldn't download {}: {error}", download_name(&model_id));
                    // Canceling is a choice, not a failure to report on the row.
                    if !error.to_ascii_lowercase().contains("cancel") {
                        self.download_errors.insert(model_id, error);
                    }
                }
                WorkerEvent::LiveTranscriptUpdated { session, text } => {
                    if self.recorder.active && self.recorder.session == session
                        && self.recorder_view.live_transcribe && !text.trim().is_empty()
                    {
                        self.recorder_view.live_preview_text = text;
                    }
                }
                WorkerEvent::WatchError { generation, error } => {
                    if generation == self.worker.watch_generation {
                        self.status_line = format!("Folder Watch: {error}");
                    }
                }
                WorkerEvent::FolderWatchFileDetected { generation, path } => {
                    if generation != self.worker.watch_generation || !self.settings.folder_watch.enabled {
                        continue;
                    }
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
                }
            }
        }
        if self.settings.folder_watch.enabled {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        if received
            || !self.active_downloads.is_empty()
            || self.jobs.iter().any(|j| matches!(j.status, JobStatus::Running | JobStatus::Queued))
            || self.reclustering.is_some()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }
    }

    fn handle_url_import(&mut self, url: String, ctx: &Context) {
        if self.url_import_rx.is_some() {
            self.status_line = "A URL import is already downloading.".into();
            return;
        }
        self.status_line = "Downloading from URL...".into();
        self.url_import_rx = Some(crate::url_import::spawn(
            url,
            self.settings.ffmpeg_override.clone(),
            ctx.clone(),
        ));
    }

    fn poll_custom_import(&mut self) {
        let Some(rx) = &self.custom_import_rx else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("The import stopped unexpectedly.".into()),
        };
        self.custom_import_rx = None;
        match result {
            Ok(dest) => {
                self.refresh_default_model();
                self.status_line = format!("Imported custom model {}", dest.display());
            }
            Err(e) => self.status_line = format!("Import failed: {e}"),
        }
    }

    fn poll_url_import(&mut self) {
        let Some(rx) = &self.url_import_rx else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("The URL import stopped unexpectedly.".into()),
        };
        self.url_import_rx = None;
        match result {
            Ok(download) => {
                self.status_line = "Download finished. Choose the transcription settings.".into();
                let mut dialog = NewTranscriptionDialog::open_for_files(vec![download.path.clone()], &self.settings);
                dialog.download = Some(download);
                self.new_job_dialogs.push_back(dialog);
            }
            Err(e) => self.status_line = format!("URL import failed: {e}"),
        }
    }
}

impl VerbatimApp {
    /// Work that closing the app would interrupt.
    fn busy_for_update(&self) -> bool {
        self.jobs.iter().any(|j| matches!(j.status, JobStatus::Running | JobStatus::Queued))
            || self.reclustering.is_some()
            || self.recorder.active
            || !self.active_downloads.is_empty()
            || self.url_import_rx.is_some()
            || self.custom_import_rx.is_some()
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
                        settle_ended_download(&mut self.update_state);
                        break;
                    }
                }
            }
        }
        // Install as soon as nothing would be interrupted; the installer reopens Verbatim.
        if let UpdateState::Ready(path) = &self.update_state {
            if !self.busy_for_update() {
                match crate::update::run_installer(path) {
                    Ok(()) => {
                        self.update_state = UpdateState::Installing;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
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
        self.poll_nvidia_detection();
        self.poll_url_import();
        self.poll_custom_import();
        if self.tab != ActiveTab::Review {
            // Export must include a line left open in Review.
            self.workbench.commit_edit();
        }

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
            self.open_paths(dropped);
        }
        // Files double-clicked while this copy was already running.
        let now = std::time::Instant::now();
        if now >= self.next_open_check {
            self.next_open_check = now + std::time::Duration::from_millis(500);
            if let Some(paths) = crate::take_open_request() {
                self.open_paths(paths);
            }
        }
        ctx.request_repaint_after(self.next_open_check.saturating_duration_since(now));

        let has_project = self.workbench.project.is_some();
        // Setup never covers the controls of a running recording.
        let setup_tab = self.tab == ActiveTab::AddAudio || (self.tab == ActiveTab::Record && !self.recorder.active);
        let show_setup = setup_tab && self.setup.visible(&self.settings);

        // Left Studio Sidebar (Linear / Descript style, 220px wide, sunken surface)
        egui::SidePanel::left("verbatim_sidebar")
            .resizable(false)
            .exact_width(220.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::SURFACE_SUNKEN)
                    .stroke(Stroke::NONE)
                    .inner_margin(Margin::symmetric(14, 16)),
            )
            .show(ctx, |ui| {
                // Brand header
                ui.horizontal(|ui| {
                    crate::paint::brand_mark(ui);
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Verbatim")
                            .font(FontId::new(21.0, FontFamily::Name(theme::BRAND_FONT.into())))
                            .color(INK),
                    );
                });

                ui.add_space(18.0);
                ui.label(
                    RichText::new("WORKFLOW")
                        .font(FontId::new(10.5, FontFamily::Name(theme::SEMIBOLD_FONT.into())))
                        .color(theme::INK_3),
                );
                ui.add_space(6.0);

                let running_cnt = self
                    .jobs
                    .iter()
                    .filter(|j| j.status == JobStatus::Running)
                    .count();
                let dl_cnt = self.active_downloads.len();

                let nav_items: [(ActiveTab, &str, bool, Option<usize>); 5] = [
                    (ActiveTab::Record, "Record", true, None),
                    (ActiveTab::AddAudio, "New Project", true, None),
                    (
                        ActiveTab::Transcribe,
                        "Projects",
                        true,
                        (running_cnt > 0).then_some(running_cnt),
                    ),
                    (ActiveTab::Review, "Review", has_project, None),
                    (ActiveTab::Export, "Export", has_project, None),
                ];

                for (tab, label, enabled, badge) in nav_items {
                    if sidebar_nav_item(ui, tab, label, self.tab == tab, enabled, badge).clicked()
                        && enabled
                    {
                        self.tab = tab;
                    }
                    ui.add_space(2.0);
                }

                ui.add_space(16.0);
                ui.label(
                    RichText::new("SYSTEM")
                        .font(FontId::new(10.5, FontFamily::Name(theme::SEMIBOLD_FONT.into())))
                        .color(theme::INK_3),
                );
                ui.add_space(6.0);

                let sys_items: [(ActiveTab, &str, Option<usize>); 3] = [
                    (ActiveTab::WordPacks, "Word Packs", None),
                    (ActiveTab::Models, "Models", (dl_cnt > 0).then_some(dl_cnt)),
                    (ActiveTab::Settings, "Settings", None),
                ];
                for (tab, label, badge) in sys_items {
                    if sidebar_nav_item(ui, tab, label, self.tab == tab, true, badge).clicked() {
                        self.tab = tab;
                    }
                    ui.add_space(2.0);
                }

                // Pinned bottom: Engine Status Card
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    let (model_display, hw, on_gpu) = model_picker::engine_summary(&self.settings);
                    let model_ready = default_model_ready(&self.settings);
                    let dot = if !model_ready {
                        theme::YELLOW
                    } else if on_gpu {
                        theme::GREEN
                    } else {
                        PURPLE
                    };
                    let (sub, sub_color) = if model_ready {
                        (hw.as_str(), theme::INK_3)
                    } else {
                        ("Model not installed", theme::YELLOW)
                    };
                    let card_resp = sidebar_engine_row(ui, &model_display, sub, sub_color, dot).on_hover_text("Open Models");
                    if card_resp.clicked() {
                        self.tab = ActiveTab::Models;
                    }
                });
            });

        // New version banner
        if let Some(info) = self.update_available.clone() {
            TopBottomPanel::top("update_banner")
                .frame(
                    egui::Frame::new()
                        .fill(theme::ACCENT_TINT_BG)
                        .inner_margin(Margin::symmetric(20, 8)),
                )
                .show(ctx, |ui| {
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
                            UpdateState::Installing => format!("Installing Verbatim {}…", info.version),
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
                                UpdateState::Downloading(_) | UpdateState::Ready(_) | UpdateState::Installing => {}
                            }
                        });
                    });
                });
        }

        // Docked Bottom Studio Transport & Status Bar
        TopBottomPanel::bottom("verbatim_studio_bar")
            .frame(
                egui::Frame::new()
                    .fill(theme::SURFACE_SUNKEN)
                    .stroke(Stroke::NONE)
                    .inner_margin(Margin::symmetric(20, 8)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(proj) = self.workbench.project.as_ref() {
                        let n = proj.names.len().max(1);
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if crate::paint::vector_icon_button(
                            ui,
                            Vec2::new(30.0, 30.0),
                            theme::CONTROL,
                            theme::HOVER,
                            Stroke::new(1.0_f32, theme::CONTROL_BORDER),
                            |p, c, hov| {
                                crate::paint::paint_prev(p, c, 9.0, if hov { INK } else { MUTED })
                            },
                        )
                        .on_hover_text("Previous Voice")
                        .clicked()
                        {
                            let prev = (self.workbench.active_speaker + n - 1) % n;
                            if let Some(msg) = self.workbench.play_sample(prev, &mut self.player) {
                                self.status_line = msg;
                            }
                        }
                        if crate::paint::vector_icon_button(
                            ui,
                            Vec2::new(30.0, 30.0),
                            theme::CONTROL,
                            theme::HOVER,
                            Stroke::new(1.0_f32, theme::CONTROL_BORDER),
                            |p, c, hov| {
                                crate::paint::paint_stop(p, c, 9.0, if hov { INK } else { MUTED })
                            },
                        )
                        .on_hover_text("Stop Playback (Space)")
                        .clicked()
                        {
                            self.player.stop();
                        }
                        if ui
                            .add(theme::secondary_button("Replay").min_size(Vec2::new(58.0, 30.0)))
                            .clicked()
                        {
                            if let Err(e) = self.player.replay() {
                                self.status_line = format!("Replay failed: {e}");
                            }
                        }
                        if ui
                            .add(
                                theme::secondary_button(&format!("{:.2}x", self.player.speed))
                                    .min_size(Vec2::new(48.0, 30.0)),
                            )
                            .on_hover_text("Cycle playback speed")
                            .clicked()
                        {
                            let next_speed = if (self.player.speed - 1.0).abs() < 0.05 {
                                1.25
                            } else if (self.player.speed - 1.25).abs() < 0.05 {
                                1.5
                            } else if (self.player.speed - 1.5).abs() < 0.05 {
                                0.75
                            } else {
                                1.0
                            };
                            self.player.set_speed(next_speed);
                        }
                        if ui
                            .add(theme::primary_button("Next Voice").min_size(Vec2::new(92.0, 30.0)))
                            .clicked()
                        {
                            let next = (self.workbench.active_speaker + 1) % n;
                            if let Some(msg) = self.workbench.play_sample(next, &mut self.player) {
                                self.status_line = msg;
                            }
                        }

                        ui.add_space(10.0);
                        // Center: Now Playing or idle hint
                        let notice = self.notice.recent(&self.status_line, ui.input(|i| i.time)).filter(|_| !self.player.is_playing());
                        if let Some(notice) = notice {
                            ui.add(egui::Label::new(muted(notice)).truncate()).on_hover_text(notice);
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
                        } else if let Some(meta) = &self.player.last_meta {
                            let dot = if self.player.is_playing() { "●" } else { "○" };
                            ui.label(
                                RichText::new(format!(
                                    "{dot} {}",
                                    crate::project::format_timestamp(meta.start_secs)
                                ))
                                .monospace()
                                .size(12.0)
                                .color(if self.player.is_playing() {
                                    theme::GREEN
                                } else {
                                    MUTED
                                }),
                            );
                            // Before the preview text, which truncates into all remaining width.
                            if self.player.is_playing() {
                                ui.add(
                                    egui::ProgressBar::new(self.player.progress())
                                        .desired_width(120.0)
                                        .desired_height(2.0)
                                        .fill(theme::PURPLE),
                                );
                                ui.ctx().request_repaint();
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&meta.text_preview).size(12.5).color(INK),
                                )
                                .truncate(),
                            );
                        } else {
                            ui.label(muted("Press Space to play selected line or ▶ beside a voice"));
                        }

                        // Right: Project breadcrumb
                        let proj_title = self
                            .workbench
                            .project
                            .as_ref()
                            .map(|p| p.title.clone())
                            .unwrap_or_default();
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("Project  ›  {proj_title}"))
                                    .size(12.0)
                                    .color(theme::INK_3),
                            );
                        });
                    } else {
                        ui.label(muted(ellipsize_middle(&self.status_line, 90)))
                            .on_hover_text(&self.status_line);
                    }
                });
            });

        // Full-Bleed Studio Workspace
        CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(24, 20)),
            )
            .show(ctx, |ui| match self.tab {
                ActiveTab::AddAudio | ActiveTab::Record if show_setup => {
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
                        &self.settings,
                        last_title.as_deref(),
                        last_path.as_ref(),
                        &self.jobs,
                    ) {
                        AddAudioAction::None => {}
                        AddAudioAction::PickFiles => self.open_file_picker_for_new_recording(),
                        AddAudioAction::OpenUrlImport => self.url_dialog.open = true,
                        AddAudioAction::OpenProjectFile => self.open_project_file_dialog(),
                        AddAudioAction::OpenPath(p) => self.open_project_path(p),
                        AddAudioAction::GoToModels => self.tab = ActiveTab::Models,
                    }
                }
                ActiveTab::Record => match self.recorder_view.show(ui, &self.settings, &mut self.recorder) {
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
                        let mut job = TranscriptionJobRecord::new(title, String::new(), &self.settings);
                        job.source_path = crate::models::projects_dir()
                            .join(format!("rec-{}", job.id)).join("audio.wav")
                            .to_string_lossy().into_owned();
                        job.diarize = diarize;
                        job.speaker_count = speaker_count;
                        job.status = JobStatus::Queued;
                        job.stage = "Saving recording...".into();
                        let command = WorkerCommand::TranscribeRecordedAudio {
                            job: job.clone(),
                            samples,
                            settings: self.settings.clone(),
                        };
                        self.start_job(job, command, true);
                    }
                    RecorderAction::TriggerLiveChunk(samples) => {
                        let _ = self.worker.cmd_tx.send(
                            WorkerCommand::LiveTranscribeChunk {
                                session: self.recorder.session,
                                samples,
                                settings: self.settings.clone(),
                            },
                        );
                    }
                    RecorderAction::StatusMessage(m) => self.status_line = m,
                },
                ActiveTab::Transcribe => {
                    match show_queue_view(ui, &self.jobs) {
                        QueueAction::None => {}
                        QueueAction::OpenNewRecording => self.open_file_picker_for_new_recording(),
                        QueueAction::OpenPath(p) => self.open_project_path(p),
                        QueueAction::CancelJob(id) => {
                            let _ = self.worker.cmd_tx.send(WorkerCommand::CancelJob(id.clone()));
                            self.status_line = "Canceling transcription...".to_string();
                            // A waiting job never started; the worker skips it when its turn comes.
                            if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id && j.status == JobStatus::Queued) {
                                j.status = JobStatus::Canceled;
                                j.stage = "Canceled".into();
                                j.finished_at = Some(chrono::Utc::now());
                                let _ = self.storage.upsert_job(j);
                                self.status_line = "Removed the waiting transcription from the queue.".into();
                            }
                        }
                        QueueAction::RetryJob(id) => {
                            if let Some(job) = self.jobs.iter().find(|j| j.id == id).cloned() {
                                self.enqueue_jobs(vec![job.retry()], false);
                            }
                        }
                        QueueAction::DeleteJob(id) => self.request_job_deletion(&id),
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
                    WorkbenchAction::CloseProject => {
                        if self.close_project() {
                            self.status_line = "Closed the project.".into();
                        }
                    }
                    WorkbenchAction::DeleteProject => self.request_project_deletion(),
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
                    let nvidia = match (&self.nvidia_rx, &self.nvidia_gpu) {
                        (Some(_), _) => NvidiaStatus::Detecting,
                        (None, Some(gpu)) => NvidiaStatus::Found(gpu),
                        (None, None) => NvidiaStatus::None,
                    };
                    match show_models_view(
                        ui,
                        &self.settings,
                        &self.active_downloads,
                        &self.download_errors,
                        !self.setup.queue.is_empty(),
                        nvidia,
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
                            if self.custom_import_rx.is_some() {
                                self.status_line = "A custom model is already being imported.".into();
                            } else if let Some(src) = rfd::FileDialog::new()
                                .set_title("Import Custom Whisper GGML Model")
                                .add_filter("GGML Model", &["bin", "gguf"])
                                .pick_file()
                            {
                                // Models are gigabytes, so copy off the UI thread.
                                let (tx, rx) = std::sync::mpsc::channel();
                                let ctx = ui.ctx().clone();
                                let dest_dir = models_dir().join("custom");
                                std::thread::spawn(move || {
                                    let _ = tx.send(import_custom_model(&src, &dest_dir).map_err(|e| format!("{e:#}")));
                                    ctx.request_repaint();
                                });
                                self.custom_import_rx = Some(rx);
                                self.status_line = "Importing custom model...".into();
                            }
                        }
                        ModelsAction::SetDefaultModel { backend, model_id } => {
                            self.settings.default_backend = backend;
                            self.settings.default_model_id = model_id.clone();
                            let _ = self.storage.save_settings(&self.settings);
                            self.status_line = format!("Default model set to '{model_id}'.");
                        }
                        ModelsAction::Deleted { model_id, message } => {
                            self.refresh_default_model();
                            self.status_line = message;
                            // Removing the pack by hand answers the startup question too.
                            if model_id == crate::models::NVIDIA_PACK_ID {
                                self.settings.nvidia_pack_choice = Some(false);
                                let _ = self.storage.save_settings(&self.settings);
                            }
                        }
                    }
                }
                ActiveTab::WordPacks => {
                    let outcome = self.word_packs.show(ui, &mut self.settings.word_packs);
                    if outcome.changed {
                        let _ = self.storage.save_settings(&self.settings);
                    }
                    if let Some(message) = outcome.message {
                        self.status_line = message;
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
                Stroke::new(2.0_f32, PURPLE),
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
        if let Some(mut dlg) = self.new_job_dialogs.pop_front() {
            if let Some(jobs) = dlg.show(ctx, &self.settings) {
                dlg.remember_tracks(&mut self.settings);
                let _ = self.storage.save_settings(&self.settings);
                let id = jobs.first().map(|job| job.id.clone());
                self.enqueue_jobs(jobs, false);
                if let (Some(id), Some(download)) = (id, dlg.download.take()) {
                    if self.jobs.iter().any(|job| job.id == id) {
                        self.submitted_downloads.insert(id, download.submit());
                    }
                }
            }
            if dlg.open {
                self.new_job_dialogs.push_front(dlg);
            } else if !self.new_job_dialogs.is_empty() {
                ctx.request_repaint();
            }
        }

        if let Some(new_count) = self.voice_count_dialog.show(ctx) {
            if let Some(proj) = self.workbench.project.clone() {
                if self.reclustering.is_some() {
                    self.status_line = "Voice regrouping is already running.".into();
                } else {
                    match proj.revision() {
                        Err(e) => self.status_line = format!("Cannot regroup project: {e}"),
                        Ok(revision) => {
                            let command = WorkerCommand::ReclusterProject {
                                project: proj,
                                new_speaker_count: new_count,
                                threads: self.settings.cpu_threads,
                                gpu: self.settings.use_gpu,
                            };
                            if self.worker.cmd_tx.send(command).is_ok() {
                                self.reclustering = Some(revision);
                                self.status_line = "Rebuilding voice groups in background...".into();
                            } else {
                                self.status_line = "Voice regrouping worker unavailable.".into();
                            }
                        }
                    }
                }
            }
        }

        if let Some(url) = self.url_dialog.show(ctx) {
            self.handle_url_import(url, ctx);
        }

        if let Some(choice) = self.nvidia_dialog.show(ctx) {
            use crate::ui::dialogs::NvidiaPackChoice;
            let install = matches!(choice, NvidiaPackChoice::Install);
            self.settings.nvidia_pack_choice = Some(install);
            let _ = self.storage.save_settings(&self.settings);
            if install {
                self.start_download(crate::models::NVIDIA_PACK_ID);
                self.tab = ActiveTab::Models;
            } else {
                self.status_line = "You can install the NVIDIA GPU Pack later in Models.".into();
            }
        }

        if self.confirm_delete.is_some() {
            self.show_delete_confirmation(ctx);
        }

        // Pixel-perfect native GPU screenshot capture when invoked with `--screenshot=PATH`
        if let Some(ref out_path) = self.screenshot_path.clone() {
            self.screenshot_frames += 1;
            // Late enough for dialogs to finish fading in.
            if self.screenshot_frames == 60 {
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
        self.workbench.save_before_leaving();
        self.settings.playback_speed = self.player.speed;
        let _ = self.storage.save_settings(&self.settings);
    }
}

fn sidebar_nav_item(
    ui: &mut egui::Ui,
    tab: ActiveTab,
    label: &str,
    active: bool,
    enabled: bool,
    badge: Option<usize>,
) -> egui::Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 34.0), egui::Sense::click());
    let p = ui.painter();
    let hovered = enabled && resp.hovered();

    let (fill, stroke) = if active {
        (theme::ACCENT_TINT_BG, Stroke::new(1.0_f32, theme::ACTIVE_STROKE))
    } else if hovered {
        (theme::HOVER, Stroke::NONE)
    } else {
        (Color32::TRANSPARENT, Stroke::NONE)
    };
    p.rect(rect, 8.0, fill, stroke, egui::StrokeKind::Inside);

    if active {
        let bar = egui::Rect::from_min_size(
            egui::pos2(rect.left(), rect.top() + 7.0),
            Vec2::new(3.0, rect.height() - 14.0),
        );
        p.rect_filled(bar, 1.5, PURPLE);
    }

    let icon_col = if active {
        PURPLE
    } else if enabled {
        MUTED
    } else {
        theme::INK_4
    };
    let icon_c = egui::pos2(rect.left() + 18.0, rect.center().y);
    match tab {
        ActiveTab::AddAudio => crate::paint::paint_nav_plus(p, icon_c, 13.0, icon_col),
        ActiveTab::Record => crate::paint::paint_nav_record(p, icon_c, 13.0, icon_col),
        ActiveTab::Transcribe => crate::paint::paint_nav_queue(p, icon_c, 13.0, icon_col),
        ActiveTab::Review => crate::paint::paint_nav_review(p, icon_c, 13.0, icon_col),
        ActiveTab::Export => crate::paint::paint_nav_export(p, icon_c, 13.0, icon_col),
        ActiveTab::WordPacks => crate::paint::paint_nav_words(p, icon_c, 13.0, icon_col),
        ActiveTab::Models => crate::paint::paint_nav_models(p, icon_c, 13.0, icon_col),
        ActiveTab::Settings => crate::paint::paint_nav_settings(p, icon_c, 13.0, icon_col),
    }

    let text_col = if active {
        INK
    } else if enabled {
        MUTED
    } else {
        theme::INK_4
    };
    p.text(
        egui::pos2(rect.left() + 34.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::new(13.5, FontFamily::Name(theme::SEMIBOLD_FONT.into())),
        text_col,
    );

    if let Some(count) = badge {
        let badge_rect = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 16.0, rect.center().y),
            Vec2::new(22.0, 18.0),
        );
        p.rect_filled(badge_rect, 6.0, theme::PRIMARY_BG);
        p.text(
            badge_rect.center(),
            egui::Align2::CENTER_CENTER,
            count.to_string(),
            FontId::monospace(11.0),
            Color32::WHITE,
        );
    }

    resp
}

/// The active model at the foot of the sidebar, on the same grid as the nav items above it.
fn sidebar_engine_row(ui: &mut egui::Ui, name: &str, sub: &str, sub_color: Color32, dot: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 48.0), egui::Sense::click());
    let p = ui.painter();
    p.hline(rect.x_range(), rect.top() - 8.0, Stroke::new(1.0_f32, theme::HAIRLINE));
    if resp.hovered() {
        p.rect_filled(rect, 8.0, theme::HOVER);
    }
    let left = rect.left() + 34.0;
    let line = |text: &str, font: FontId, color: Color32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(rect.right() - 8.0 - left);
        p.layout_job(job)
    };
    let name = line(name, FontId::new(13.0, FontFamily::Name(theme::SEMIBOLD_FONT.into())), INK);
    let sub = line(sub, FontId::proportional(11.5), sub_color);
    let gap = 2.0;
    let top = rect.center().y - (name.size().y + gap + sub.size().y) * 0.5;
    p.circle_filled(egui::pos2(rect.left() + 18.0, top + name.size().y * 0.5), 3.5, dot);
    let sub_top = top + name.size().y + gap;
    p.galley(egui::pos2(left, top), name, INK);
    p.galley(egui::pos2(left, sub_top), sub, sub_color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The status line while a project is open: a result such as a failed regroup replaces the
/// idle hint for a few seconds. Progress and the project path show elsewhere already.
#[derive(Default)]
struct Notice {
    last_line: String,
    text: String,
    since: f64,
}

impl Notice {
    const SECONDS: f64 = 10.0;

    fn recent(&mut self, line: &str, now: f64) -> Option<&str> {
        if self.last_line != line {
            self.last_line = line.to_string();
            // A running job reports progress constantly. That must not hide a result.
            if line != "Ready" && !line.starts_with("Processing  /") && !line.starts_with("Project  /") {
                self.text = line.to_string();
                self.since = now;
            }
        }
        (!self.text.is_empty() && now - self.since < Self::SECONDS).then_some(self.text.as_str())
    }
}

#[test]
fn results_show_for_a_while_over_an_open_project() {
    let mut notice = Notice::default();
    assert_eq!(notice.recent("Project  /  call.verbatim.json", 1.0), None);
    let failed = "Voice clustering failed: no audio";
    assert_eq!(notice.recent(failed, 5.0), Some(failed));
    assert_eq!(notice.recent(failed, 14.0), Some(failed));
    assert_eq!(notice.recent(failed, 15.0), None);
    assert_eq!(notice.recent("Processing  /  40%", 16.0), None);
    assert_eq!(notice.recent(failed, 17.0), Some(failed));
    assert_eq!(notice.recent("Processing  /  41%", 18.0), Some(failed));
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
