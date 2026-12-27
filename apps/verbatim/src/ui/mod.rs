pub mod add_audio;
pub(crate) mod bars;
mod closing;
pub mod components;
mod damaged;
mod deleting;
pub mod dialogs;
pub mod export_view;
pub mod known_voices;
#[doc(hidden)]
pub mod follow;
#[doc(hidden)]
pub mod later;
mod logos;
#[cfg(test)]
mod look;
mod model_picker;
mod opening;
pub mod page;
pub mod models_view;
pub mod queue;
pub mod recorder_view;
pub mod search_view;
mod recovery;
#[doc(hidden)]
pub mod rules;
pub mod settings_view;
mod setup;
pub(crate) mod short;
mod tracks;
mod versions;
#[cfg(test)]
mod setup_tests;
#[cfg(test)]
mod update_tests;
pub mod wordpacks_view;
pub mod workbench;

use crate::focus::{self, Following};
use crate::audio::player::AudioPlayer;
use crate::audio::recorder::LiveRecorder;
use crate::ext::{Extension, Host, HostRequest, NavItem, NewTranscription, KNOWN_VOICES, SEARCH};
use crate::models::download::DownloadProgress;
use crate::models::models_dir;
use crate::project::export::ExportOptions;
use crate::project::{Project, TranscriptRow};
use crate::spec::{app_name, spec};
use crate::storage::{AppSettings, JobStatus, Storage, TranscriptionJobRecord};
use crate::theme::{
    self, install_fonts_and_theme, muted, BG, INK, MUTED, accent,
};
use crate::ui::add_audio::{show_add_audio_view, AddAudioAction};
use speech_core::errors::explain;
use crate::ui::dialogs::{NewTranscriptionDialog, UrlImportDialog, VoiceCountDialog};
use crate::ui::known_voices::KnownVoices;
use crate::ui::export_view::{show_export_view, ExportViewAction};
use crate::ui::models_view::{show_models_view, ModelsAction, NvidiaStatus};
use crate::ui::queue::{show_queue_view, QueueAction};
use crate::ui::search_view::Search;
use crate::ui::recorder_view::{RecorderAction, RecorderViewState};
use crate::ui::settings_view::show_settings_view;
use crate::ui::setup::{Setup, SetupAction};
use crate::ui::workbench::{WorkbenchAction, WorkbenchState};
use crate::worker::{is_supported_media, WorkerCommand, WorkerEvent, WorkerHandle};
use eframe::egui;
use egui::{
    Align, CentralPanel, Color32, Context, FontFamily, FontId, Key, Layout, Margin,
    RichText, Stroke, Vec2,
};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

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
        return settings.active_profile().is_some();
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
    s.active_api_profile = crate::storage::NO_PROFILE;
    assert!(!default_model_ready(&s));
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
        (0, [one]) => format!("{} can't open {}. Drop audio, video or a project file.", app_name(), name(one)),
        (0, many) => format!("None of the {} could be opened.", components::count(many.len(), "item")),
        (_, [one]) => format!("Skipped {}, which isn't an audio or video file.", name(one)),
        (_, many) => format!("Skipped {} that are missing or unsupported.", components::count(many.len(), "item")),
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
    Search,
    KnownVoices,
    WordPacks,
    Models,
    Settings,
    /// A page of the app's [`Extension`], by its id.
    Extension(&'static str),
}

impl From<&'static str> for ActiveTab {
    /// By the id of an extension's page, or of a built-in one that an extension can open.
    fn from(id: &'static str) -> Self {
        match id {
            SEARCH => Self::Search,
            KNOWN_VOICES => Self::KnownVoices,
            id => Self::Extension(id),
        }
    }
}

pub struct VerbatimApp {
    tab: ActiveTab,
    storage: Storage,
    settings: AppSettings,
    jobs: Vec<TranscriptionJobRecord>,
    worker: WorkerHandle,
    /// Why the watched folder can't be reached.
    watch_problem: Option<String>,
    /// How many recordings came into the watched folder while the app was closed.
    arrived: usize,
    /// About a crash of the last run, until someone answers.
    crash_report: Option<PathBuf>,
    crash_rx: Option<std::sync::mpsc::Receiver<Option<PathBuf>>>,
    /// Which page is open, for a report about a crash of this run.
    page: crate::crash::Doing,
    bars: bars::Bars,
    player: AudioPlayer,
    recorder: LiveRecorder,

    workbench: WorkbenchState,
    recorder_view: RecorderViewState,
    recovery: recovery::Recovery,
    closing: closing::Closing,
    export_opts: ExportOptions,

    active_downloads: HashMap<String, DownloadProgress>,
    /// Why the last download of a model failed, until it is tried again.
    download_errors: HashMap<String, String>,
    setup: Setup,
    word_packs: wordpacks_view::WordPacksView,
    /// Reads the projects behind the window from the start. `None` only in tests without it.
    search: Option<Search>,
    known_voices: KnownVoices,
    settings_page: settings_view::SettingsPage,
    recent: add_audio::Recent,

    // Dialogs
    new_job_dialogs: VecDeque<NewTranscriptionDialog>,
    next_open_check: std::time::Instant,
    file_watch: versions::Watch,
    voice_count_dialog: VoiceCountDialog,
    url_dialog: UrlImportDialog,
    /// A URL import downloading in the background.
    url_import_rx: Option<std::sync::mpsc::Receiver<crate::url_import::ImportResult>>,
    url_import: std::sync::Arc<crate::url_import::Import>,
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
    /// The same, when it would be for good.
    delete_for_good: Option<deleting::DeleteForGood>,
    damaged: Option<damaged::Damaged>,
    /// Work on other threads, each with what the app does after it.
    behind: Vec<opening::Behind>,
    opening: Option<opening::Opening>,
    /// How many projects were asked for.
    openings: u64,
    /// Files of a project are on their way to the Recycle Bin.
    deleting: bool,
    update_rx: Option<std::sync::mpsc::Receiver<crate::update::UpdateInfo>>,
    /// Background NVIDIA GPU detection, started once at launch.
    nvidia_rx: Option<std::sync::mpsc::Receiver<Option<crate::models::gpu_pack::NvidiaGpu>>>,
    nvidia_gpu: Option<crate::models::gpu_pack::NvidiaGpu>,
    nvidia_dialog: crate::ui::dialogs::NvidiaPackDialog,
    update_available: Option<crate::update::UpdateInfo>,
    update_state: UpdateState,
    /// SHA-256 of the downloaded installer.
    update_hash: String,
    /// Why the update can't be installed yet, and when to try again.
    update_waits: Option<(String, std::time::Instant)>,
    update_download_rx: Option<std::sync::mpsc::Receiver<crate::update::InstallProgress>>,
    /// The taskbar-sized window icon is set on the first frame.
    native_icons_set: bool,
    /// Extra pages from the app's spec. Taken out while one of its methods runs.
    extension: Option<Box<dyn Extension>>,
}

fn download_name(id: &str) -> String {
    crate::models::find_spec(id).map_or_else(|| id.to_string(), |m| models_view::display_name(&m).to_string())
}

/// What the delete confirmation will act on.
struct PendingDelete {
    title: String,
    /// The project file, if the job has one.
    file: Option<PathBuf>,
    /// What moves to the Recycle Bin: the file and what belongs to it, or its whole folder.
    paths: Vec<PathBuf>,
    /// What doesn't, though it looks like a part of it.
    stays: crate::project::Staying,
    /// Set when asked from a Transcribe row, which can also just leave the list.
    job_id: Option<String>,
    /// The job saved a transcript that has since been moved or deleted.
    file_missing: bool,
    /// The recording it was made from goes too.
    recording: bool,
    /// Its whole folder goes.
    folder: bool,
}

impl PendingDelete {
    /// Looks at the disk for what goes with the project or the job.
    fn look(title: String, file: Option<PathBuf>, job_id: Option<String>, listing: &deleting::Listing) -> anyhow::Result<Self> {
        let asked = file.is_some();
        // From the Review page the project is open, whatever became of its file.
        let file = file.filter(|p| job_id.is_none() || p.is_file());
        let paths = listing.files_to_delete(file.as_deref(), job_id.as_deref())?;
        Ok(Self {
            stays: file.as_ref().map(|f| crate::project::staying_files(f, &paths)).unwrap_or_default(),
            file_missing: file.is_none() && asked,
            recording: listing.recording_of(file.as_deref(), job_id.as_deref()).is_some(),
            folder: paths.first().is_some_and(|p| p.is_dir()),
            title, file, paths, job_id,
        })
    }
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

/// New voice groups of the open project, and the project as it was when that began.
struct Regrouped {
    project: Project,
    message: String,
    original: Option<(PathBuf, Vec<u8>)>,
}

impl VerbatimApp {
    /// For tests: the whole app without a window, audio devices, update check, GPU
    /// detection or command line. Call [`crate::spec::install`] first and point the
    /// spec's `data_dir_env` at a temporary folder; without it this panics, so a test
    /// never opens real data.
    pub fn headless(ctx: &Context) -> Self {
        assert!(!crate::this_pc::is_the_app() && spec().data_dir_override().is_some(), "set {} to a temporary folder", spec().data_dir_env);
        speech_core::program::no_error_windows();
        crate::recycle::stand_in();
        crate::models::set_models_dir(spec().models_dir());
        Self::new(&eframe::CreationContext::_new_kittest(ctx.clone()))
    }

    /// For tests: draws one frame of a [`headless`](Self::headless) app.
    pub fn headless_frame(&mut self, ctx: &Context, input: egui::RawInput) -> egui::FullOutput {
        let mut output = self.headless_output(ctx, input);
        // Nothing paints here, and egui panics over textures nobody took.
        output.textures_delta.clear();
        output
    }
    /// Like [`headless_frame`](Self::headless_frame), with the textures needed to paint it.
    pub fn headless_output(&mut self, ctx: &Context, input: egui::RawInput) -> egui::FullOutput {
        let mut frame = eframe::Frame::_new_kittest();
        ctx.run_ui(input, |ui| {
            eframe::App::logic(self, ui.ctx(), &mut frame);
            eframe::App::ui(self, ui, &mut frame);
        })
    }

    /// For tests: the queue. Read from the disk, unfinished jobs look interrupted.
    #[doc(hidden)]
    pub fn headless_jobs(&self) -> &[TranscriptionJobRecord] {
        &self.jobs
    }

    /// For tests: presses Retry on a job.
    #[doc(hidden)]
    pub fn headless_retry(&mut self, id: &str) {
        self.retry(id);
    }

    pub fn tab(&self) -> ActiveTab {
        self.tab
    }

    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let headless = !crate::this_pc::is_the_app();
        let args: Vec<std::ffi::OsString> = if headless { Vec::new() } else { std::env::args_os().skip(1).collect() };
        install_fonts_and_theme(&cc.egui_ctx);

        let storage = Storage::open().expect("Failed to open local SQLite storage");
        let mut settings = storage.load_settings();
        model_picker::select_installed(
            &mut settings.default_backend,
            &mut settings.default_model_id,
            &crate::models::installed_models(),
        );
        let jobs = storage.load_jobs();
        if !headless {
            let needed: Vec<&Path> = jobs.iter().filter(|j| j.status != JobStatus::Completed).map(|j| Path::new(&j.source_path)).collect();
            crate::url_import::remove_leftovers(&spec().url_import_dir(), &needed);
        }
        let mut worker = WorkerHandle::spawn();
        worker.watch_memory = Some(Storage::db_path().with_file_name("folder-watch.json"));
        worker.configure_folder_watch(&settings.folder_watch);

        let player = AudioPlayer::new(settings.playback_speed);
        let mut status_line = "Ready".to_string();
        let last_project = settings.last_project_path.as_ref().map(PathBuf::from);

        // Optional CLI `--tab=...` and `--screenshot=PATH` for pixel-perfect visual verification
        let mut initial_tab = ActiveTab::AddAudio;
        let mut extension_tab = None;
        let mut screenshot_path = None;
        for arg in args.iter().filter_map(|a| a.to_str()) {
            if let Some(t) = arg.strip_prefix("--tab=") {
                initial_tab = match t {
                    "record" => ActiveTab::Record,
                    "transcribe" => ActiveTab::Transcribe,
                    "review" => ActiveTab::Review,
                    "export" => ActiveTab::Export,
                    "word-packs" | "word-packs-open" => ActiveTab::WordPacks,
                    SEARCH => ActiveTab::Search,
                    KNOWN_VOICES => ActiveTab::KnownVoices,
                    "models" => ActiveTab::Models,
                    "settings" => ActiveTab::Settings,
                    _ => {
                        extension_tab = Some(t.to_string());
                        ActiveTab::AddAudio
                    }
                };
            } else if let Some(p) = arg.strip_prefix("--screenshot=") {
                screenshot_path = Some(crate::from_start_folder(Path::new(p)));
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
        // Both are skipped for screenshot runs.
        let crash_rx = (screenshot_path.is_none() && !headless).then(|| {
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = cc.egui_ctx.clone();
            let _ = std::thread::Builder::new().name("crash-report".into()).spawn(move || {
                let _ = tx.send(crate::crash::unanswered());
                ctx.request_repaint();
            });
            rx
        });
        let update_rx = spec()
            .update_feed
            .filter(|_| settings.check_for_updates && screenshot_path.is_none() && !headless)
            .map(|feed| crate::update::spawn_check(feed, cc.egui_ctx.clone()));
        // Screenshots detect inline (a few milliseconds) and never show the install prompt.
        let nvidia_gpu = screenshot_path.is_some().then(crate::models::gpu_pack::detect_nvidia_gpu).flatten();
        let nvidia_rx = (screenshot_path.is_none() && !headless).then(|| {
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = cc.egui_ctx.clone();
            let _ = std::thread::Builder::new().name("gpu-detect".into()).spawn(move || {
                let _ = tx.send(crate::models::gpu_pack::detect_nvidia_gpu());
                ctx.request_repaint();
            });
            rx
        });

        {
            // Makes the folder, so it is there from now on and not at some later moment.
            let (jobs, projects) = (jobs.clone(), crate::models::projects_dir());
            // Some projects may be on a slow drive.
            let data = Storage::db_path().parent().map(Path::to_path_buf);
            std::thread::spawn(move || {
                // The names in the state of Folder Watch are the user's.
                if let Some(data) = data {
                    crate::safe_file::clean(&data, crate::safe_file::ABANDONED, crate::safe_file::is_name_beside_ours);
                }
                crate::worker::leftovers::clean_up(&projects, &jobs, chrono::Utc::now());
            });
        }
        if settings.default_backend == crate::models::AsrBackend::OpenAiApi && settings.active_profile().is_none() {
            status_line = "No API profile is chosen. Choose one in Settings.".into();
        }
        let recovery = recovery::Recovery::new(&jobs);
        if let Some(message) = recovery.startup_message() {
            status_line = message.into();
        }
        let mut app = Self {
            tab: initial_tab,
            storage,
            settings,
            jobs,
            worker,
            watch_problem: None,
            arrived: 0,
            crash_report: None,
            crash_rx,
            page: crate::crash::doing("Page"),
            bars: Default::default(),
            player,
            recorder: LiveRecorder::new(),
            workbench: WorkbenchState::default(),
            recorder_view: RecorderViewState::default(),
            recovery,
            closing: Default::default(),
            export_opts: ExportOptions::default(),
            active_downloads: HashMap::new(),
            download_errors: HashMap::new(),
            setup: Setup::default(),
            word_packs: wordpacks_view::WordPacksView::new(args.iter().any(|a| a == "--tab=word-packs-open")),
            settings_page: Default::default(),
            recent: Default::default(),
            new_job_dialogs: VecDeque::new(),
            next_open_check: std::time::Instant::now(),
            file_watch: Default::default(),
            voice_count_dialog: VoiceCountDialog::default(),
            url_dialog: UrlImportDialog::default(),
            url_import_rx: None,
            url_import: Default::default(),
            custom_import_rx: None,
            status_line,
            notice: Notice::default(),
            reclustering: None,
            screenshot_path,
            screenshot_frames: 0,
            confirm_delete: None,
            delete_for_good: None,
            damaged: None,
            behind: Vec::new(),
            opening: None,
            openings: 0,
            deleting: false,
            update_rx,
            nvidia_rx,
            nvidia_gpu,
            nvidia_dialog: Default::default(),
            update_available: None,
            update_state: UpdateState::Offered,
            update_hash: String::new(),
            update_waits: None,
            update_download_rx: None,
            native_icons_set: false,
            search: Some(Search::new(&cc.egui_ctx)),
            known_voices: KnownVoices::new(spec().shared_data_dir(), spec().slug()),
            extension: spec().extension.map(|create| create(cc)),
        };
        if let Some(path) = last_project {
            app.open(path, opening::How::AtStart);
        }
        if matches!(app.tab, ActiveTab::Review | ActiveTab::Export) && app.workbench.project.is_none() {
            app.tab = ActiveTab::AddAudio;
        }
        if let Some(id) = extension_tab {
            let items = app.with_extension(|ext, host| ext.nav_items(host)).unwrap_or_default();
            if let Some(item) = items.iter().find(|item| item.id == id) {
                app.tab = item.id.into();
            }
        }
        // A double-clicked project or recording, passed by Explorer.
        app.open_paths(crate::launch_paths(args.into_iter()));
        app
    }

    fn request_project_deletion(&mut self) {
        let Some(proj) = self.workbench.project.as_ref() else { return };
        let Some(file) = proj.path.clone() else {
            self.status_line = "This project has no saved file.".into();
            return;
        };
        let title = proj.title.clone();
        self.ask_to_delete(title, Some(file), None);
    }

    /// Asks once it is known what would go.
    fn ask_to_delete(&mut self, title: String, file: Option<PathBuf>, job_id: Option<String>) {
        let listing = self.listing();
        self.behind(move || PendingDelete::look(title, file, job_id, &listing), |app, found| match found {
            Ok(Ok(pending)) => app.confirm_delete = Some(pending),
            Ok(Err(e)) => app.status_line = format!("Could not check the project file: {}", explain(&e)),
            Err(stopped) => app.status_line = format!("Could not check the project file: {stopped}."),
        });
    }

    /// A row's Delete on the Projects page. Running jobs are canceled first, in the row.
    fn request_job_deletion(&mut self, id: &str) {
        let Some(job) = self.jobs.iter().find(|j| j.id == id) else { return };
        let (title, file) = (job.title.clone(), job.project_path.as_ref().map(PathBuf::from));
        self.ask_to_delete(title, file, Some(id.to_string()));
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
        let (recording, deleting) = (pending.recording, self.deleting);
        let mut detail = match (&pending.file, pending.paths.as_slice()) {
            (Some(file), [_, ..]) if !pending.folder => {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                let audio = pending.paths.iter().any(|p| p.parent() == file.parent() && p.extension().is_some_and(|e| e == "wav"));
                let what = if audio {
                    format!("{name}, its audio and the files {} made for it move", app_name())
                } else if pending.paths.len() > 1 + usize::from(recording) {
                    format!("Only {name} and the files {} made for it move", app_name())
                } else {
                    format!("Only {name} moves")
                };
                Some(format!("{what} to the Recycle Bin. {}", deleting::what_stays(&pending.stays)))
            }
            (Some(_), _) => Some(format!("Its folder, including the transcript and the audio {} copied, moves to the Recycle Bin.", app_name())),
            (None, []) => None,
            (None, _) => Some("It has no transcript. Its recording moves to the Recycle Bin.".into()),
        };
        if let (Some(detail), Some(_), true) = (&mut detail, &pending.file, recording) {
            detail.push_str(" So does the original recording.");
        }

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
                    if deleting {
                        ui.disable();
                    }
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
        if deleting {
            return;
        }
        if close || choice == Some(Choice::Cancel) {
            self.confirm_delete = None;
            return;
        }
        let Some(choice) = choice else { return };
        if choice == Choice::Delete && has_files {
            // The dialog stays until its files are gone.
            let (file, paths, job_id) = (pending.file.clone(), pending.paths.clone(), pending.job_id.clone());
            return self.delete_project(title, file, paths, job_id);
        }
        let Some(pending) = self.confirm_delete.take() else { return };
        if let Some(id) = pending.job_id {
            self.remove_job(&id);
            self.status_line = format!("Removed “{title}” from the list.");
        }
    }

    /// Drops a job from the list and the database; a waiting job is canceled so it never runs unseen.
    fn remove_job(&mut self, id: &str) {
        if self.jobs.iter().any(|j| j.id == id && j.status == JobStatus::Queued) {
            let _ = self.worker.cmd_tx.send(WorkerCommand::CancelJob(id.to_string()));
        }
        let source = self.jobs.iter().find(|j| j.id == id).map(|j| j.source_path.clone());
        self.jobs.retain(|j| j.id != id);
        let _ = self.storage.delete_job(id);
        if let Some(source) = source {
            self.release_download(&source, |j| j.status != JobStatus::Completed);
            self.clean_up_recording(&source);
        }
    }

    /// Once a project has the recording that these jobs transcribe, its own files can go.
    /// Not while another of the jobs still needs them.
    fn clean_up_recording(&mut self, source: &str) {
        let mut jobs = self.jobs.iter().filter(|j| j.source_path == source);
        if jobs.clone().any(|j| matches!(j.status, JobStatus::Queued | JobStatus::Running)) {
            return;
        }
        let project = jobs.find(|j| j.status == JobStatus::Completed).and_then(|j| j.project_path.clone());
        if let Some(project) = project {
            self.recovery.job_finished(source, Path::new(&project));
        }
    }

    /// The project is on disk as it is now.
    fn regroup(&mut self, new_speaker_count: usize) {
        let Some(project) = self.workbench.project.clone() else { return };
        if self.reclustering.is_some() {
            self.status_line = "Voice regrouping is already running.".into();
            return;
        }
        match project.revision() {
            Err(e) => self.status_line = format!("Cannot regroup project: {}", explain(&e)),
            Ok(revision) => {
                let command = WorkerCommand::ReclusterProject {
                    project,
                    new_speaker_count,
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

    /// The same: shows the new voice groups once they are on disk as well.
    fn take_regrouped(&mut self) {
        let Some(Regrouped { mut project, message, original }) = self.closing.regrouped.take() else { return };
        // The file is as this copy saved it last, whatever was saved since the start.
        project.known = self.workbench.project.as_ref().and_then(|p| p.known.clone());
        let revision = |app: &Self| app.workbench.project.as_ref().and_then(|p| p.revision().ok());
        let current = revision(self);
        let edited = "Project changed. Kept your edits and skipped regrouping.";
        if original.is_none() || original != current || self.workbench.editing_row.is_some() {
            self.status_line = edited.into();
            return;
        }
        let same_voices = project.revision().ok() == current;
        let write = move || {
            let saved = if same_voices { None } else { Some(project.save()) };
            // The same voices: only what makes the next time faster is new.
            let voices = if matches!(saved, Some(Err(_))) { Ok(()) } else { project.save_voices() };
            (project, saved, voices)
        };
        self.write_and_wait(write, move |app, done| {
            let (project, did, voices) = match done {
                Ok((_, None, _)) => return app.status_line = message,
                Ok((project, Some(Ok(did)), voices)) => (project, did, voices),
                Ok((_, Some(Err(e)), _)) => return app.status_line = format!("Could not save new voice groups: {}", explain(&e)),
                Err(e) => return app.status_line = format!("Could not save new voice groups: {e}."),
            };
            // Someone who didn't wait for it went on with the old groups.
            if revision(app) != current || app.workbench.editing_row.is_some() {
                return app.status_line = edited.into();
            }
            // Regrouping replaces every line; keep one undo step back to the old groups.
            // Going back would also take back what someone else saved in this moment.
            let undo = did == crate::project::Saved::Written;
            app.workbench.show_regrouped(project, undo, &mut app.player);
            app.status_line = if undo { format!("{message} Undo restores the previous groups.") } else { message };
            if let Err(e) = voices {
                app.status_line = format!("Regrouped, but could not save when each voice speaks: {}", explain(&e));
            }
            app.extension_project_opened();
        });
    }

    /// Saves and closes the open project. Returns false if saving failed.
    fn close_project(&mut self) -> bool {
        if let Err(unsaved) = self.project_is_saved() {
            self.closing.ask(unsaved, closing::Then::CloseProject);
            return false;
        }
        self.forget_project();
        true
    }

    /// Closes the open project without saving it.
    fn forget_project(&mut self) {
        self.player.stop();
        self.workbench = WorkbenchState::default();
        self.settings.last_project_path = None;
        let _ = self.storage.save_settings(&self.settings);
        if matches!(self.tab, ActiveTab::Review | ActiveTab::Export) {
            self.tab = ActiveTab::AddAudio;
        }
    }

    /// Moves a project to the Recycle Bin, closing it first if it is open.
    fn delete_project(&mut self, title: String, file: Option<PathBuf>, paths: Vec<PathBuf>, job_id: Option<String>) {
        let doomed = deleting::Doomed::Project { file: file.clone(), paths: paths.clone(), job_id: job_id.clone() };
        let a_project = file.is_some();
        self.delete_files(file, paths, job_id, crate::recycle::recycle, move |app, result| {
            app.confirm_delete = None;
            match result {
                Some(Ok(())) => app.status_line = format!("Moved the {} to the Recycle Bin.", if a_project { "project" } else { "recording" }),
                Some(Err(e)) => app.delete_failed(&e, &title, doomed),
                None => {}
            }
        });
    }

    /// A finished job's saved recording is gone, because its project has the audio. Retrying
    /// an older attempt at the same recording then uses that.
    fn retry(&mut self, id: &str) {
        let Some(job) = self.jobs.iter().find(|j| j.id == id).cloned() else { return };
        // Two recordings can have had the same name.
        let same = |j: &&TranscriptionJobRecord| match (&j.recording, &job.recording) {
            (Some(a), Some(b)) => a.is(b),
            (a, b) => a.is_none() && b.is_none() && j.source_path == job.source_path,
        };
        let projects: Vec<(PathBuf, String)> =
            self.jobs.iter().filter(same).filter_map(|j| Some((j.project_path.as_ref()?.into(), j.stored_track_for(&job)?))).collect();
        let find = move || {
            let mut retry = job.retry();
            let source = Path::new(&job.source_path);
            if !job.recording.as_ref().map_or(source.exists(), |r| r.find(source).is_some()) {
                let stored = projects.iter().find_map(|(p, track)| Project::load(p).ok()?.resolve_audio_path(track));
                if let Some(audio) = stored {
                    retry.source_path = audio.to_string_lossy().into_owned();
                    retry.recording = None;
                    // It holds that one track.
                    retry.mic_track = retry.mic_track.map(|_| 0);
                    retry.audio_tracks.iter_mut().for_each(|track| *track = 0);
                }
            }
            retry
        };
        self.behind(find, |app, retry| match retry {
            Ok(retry) => app.retry_job(retry),
            Err(stopped) => app.status_line = format!("Could not start it again: {stopped}."),
        });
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
        self.new_transcription(NewTranscription { files: others, ..Default::default() });
        match projects.as_slice() {
            [] => {}
            [one] => {
                self.open_project_path(one.clone());
            }
            _ => self.status_line = "Open one project at a time.".into(),
        }
    }

    /// Opens the New Transcription dialog for the files that can be transcribed.
    fn new_transcription(&mut self, mut choices: NewTranscription) {
        let files = std::mem::take(&mut choices.files);
        if files.is_empty() {
            return;
        }
        let sort = move || {
            let (media, skipped): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|p| p.is_file() && is_supported_media(p));
            let message = drop_message(&media, &skipped);
            (media, message)
        };
        self.behind(sort, |app, sorted| {
            let Ok((media, message)) = sorted else { return };
            if !message.is_empty() {
                app.status_line = message;
            }
            if !media.is_empty() {
                choices.files = media;
                app.new_job_dialogs.push_back(NewTranscriptionDialog::open_with(choices, &app.settings));
            }
        });
    }

    fn show_opened(&mut self, proj: Project) {
        let path = proj.path.clone().unwrap_or_default();
        self.workbench.load_project(proj, &mut self.player);
        self.settings.last_project_path = Some(path.to_string_lossy().to_string());
        let _ = self.storage.save_settings(&self.settings);
        self.status_line = format!("Project  /  {}", path.display());
        self.tab = ActiveTab::Review;
        self.extension_project_opened();
    }

    fn open_file_picker_for_new_recording(&mut self) {
        if let Some(files) = crate::file_dialog()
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
        if let Some(file) = crate::file_dialog()
            .set_title("Open Project")
            .add_filter(format!("{} / VoiceDesk Project", app_name()), &["json", "vdesk"])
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

    /// Runs a job again, with the current default model if its own is gone.
    fn retry_job(&mut self, mut job: TranscriptionJobRecord) {
        let mut note = None;
        if !crate::models::model_ready(job.backend, &job.model_id)
            && crate::models::model_ready(self.settings.default_backend, &self.settings.default_model_id)
        {
            job.backend = self.settings.default_backend;
            job.model_id = self.settings.default_model_id.clone();
            note = Some(format!("Queued '{}' with your default model. Its own model is not installed.", job.title));
        }
        // A file from the watched folder still gets its exports.
        let watch = &self.settings.folder_watch;
        let watched = watch.enabled && Path::new(&job.source_path).parent() == Some(Path::new(watch.input_dir.trim()));
        let id = job.id.clone();
        self.enqueue(vec![job], watched, true);
        if let (Some(note), true) = (note, self.jobs.iter().any(|j| j.id == id)) {
            self.status_line = note;
        }
    }

    fn enqueue_jobs(&mut self, jobs: Vec<TranscriptionJobRecord>, from_watch: bool) {
        self.enqueue(jobs, from_watch, !from_watch);
    }

    fn enqueue(&mut self, jobs: Vec<TranscriptionJobRecord>, from_watch: bool, show_queue: bool) {
        for mut job in jobs {
            if !crate::models::model_ready(job.backend, &job.model_id) {
                self.status_line = missing_model_message(&job.model_id);
                // Nobody is there to add a watched file again, so it waits in Projects.
                if from_watch && !show_queue {
                    job.status = JobStatus::Failed;
                    job.stage = "Failed".into();
                    job.finished_at = Some(chrono::Utc::now());
                    let error = match crate::models::find_spec(&job.model_id) {
                        Some(spec) if spec.is_offered() => format!("{}, then press Retry.", models_view::install_hint(spec.name)),
                        _ => "Choose an installed model in Models, then press Retry.".into(),
                    };
                    self.status_line = format!("'{}' was not transcribed. {error}", job.title);
                    job.error = Some(error);
                    self.add_job(job);
                }
                continue;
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
            self.start_job(job, command, show_queue);
        }
    }

    fn add_job(&mut self, job: TranscriptionJobRecord) {
        if let Err(e) = self.storage.upsert_job(&job) {
            self.status_line = format!("Could not save queue entry: {e}");
        }
        self.jobs.insert(0, job);
    }

    fn start_job(&mut self, mut job: TranscriptionJobRecord, command: WorkerCommand, show_queue: bool) {
        self.workbench.save_typed();
        self.status_line = if self.worker.cmd_tx.send(command).is_ok() {
            format!("Queued transcription: {}", job.title)
        } else {
            job.status = JobStatus::Failed;
            job.stage = "Failed".into();
            job.finished_at = Some(chrono::Utc::now());
            job.error = Some("Transcription worker unavailable".into());
            "Transcription worker unavailable".into()
        };
        self.add_job(job);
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
            self.status_line = format!("Could not start the download. Restart {} and try again.", app_name());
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
                    let _ = self.storage.upsert_job(&job);
                    if let Some(existing) = self.jobs.iter_mut().find(|j| j.id == job.id) {
                        *existing = job.clone();
                    } else {
                        self.jobs.insert(0, job.clone());
                    }
                    self.clean_up_recording(&job.source_path);
                    // An attempt at other tracks still needs it for Retry.
                    self.release_download(&job.source_path, |j| match j.status {
                        JobStatus::Queued | JobStatus::Running => true,
                        JobStatus::Completed => false,
                        _ => !job.has_tracks_of(j),
                    });
                    self.status_line = format!("Finished '{}' -> {}", job.title, project_path.display());
                    // Auto-open in Review if no project is open
                    if self.workbench.project.is_none() && self.opening.is_none() {
                        self.open_project_path(project_path);
                    }
                    // Review may cover the queue, where the warning stays.
                    if let Some(warning) = job.error {
                        self.when_open(|app| app.status_line = warning);
                    }
                }
                WorkerEvent::JobFailed {
                    job_id,
                    canceled,
                    error,
                } => {
                    // A downloaded source stays on disk for this job's Retry action.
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
                        self.recovery.job_failed(&j.source_path);
                        let source = j.source_path.clone();
                        self.clean_up_recording(&source);
                    }
                    self.status_line = if canceled {
                        "Transcription canceled safely.".to_string()
                    } else {
                        format!("Transcription failed: {error}")
                    };
                }
                WorkerEvent::ReclusterFinished { project, message } => {
                    self.closing.regrouped = Some(Regrouped { project, message, original: self.reclustering.take() });
                    // Someone else may have changed it meanwhile.
                    self.when_saved(ctx, closing::Then::ShowRegrouped);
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
                        // The Models page can have installed the next ones meanwhile.
                        while self.setup.queue.front().is_some_and(crate::models::is_model_installed) {
                            self.setup.queue.pop_front();
                        }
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
                        self.setup.error = Some(format!("{}. Choose a download option to try again.", error.trim_end_matches('.')));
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
                WorkerEvent::WatchError { generation, error, lost } => {
                    if generation == self.worker.watch_generation {
                        self.status_line = format!("Folder Watch: {error}");
                        if lost {
                            self.watch_problem = Some(error);
                        }
                    }
                }
                WorkerEvent::WatchRestored { generation } => {
                    if generation == self.worker.watch_generation {
                        self.watch_problem = None;
                        self.status_line = "Folder Watch: The folder is back.".into();
                    }
                }
                WorkerEvent::FolderWatchFileDetected { generation, path, recording, again } => {
                    if generation != self.worker.watch_generation || !self.settings.folder_watch.enabled {
                        continue;
                    }
                    if again && self.jobs.iter().any(|j| j.recording.as_ref().is_some_and(|r| r.is(&recording))) {
                        self.worker.watched_job_saved(&recording);
                    } else {
                        self.worker.prepare_watched(path, recording, self.settings.clone());
                    }
                }
                WorkerEvent::WatchedFilesArrived { generation, count } => {
                    if generation == self.worker.watch_generation {
                        self.arrived = count;
                    }
                }
                // Waiting and failed jobs find the file again, also after a restart.
                WorkerEvent::WatchedFileRenamed { from, to, recording } => {
                    self.worker.rename_waiting(&from, &to, &recording);
                    for job in self.jobs.iter_mut().filter(|j| Path::new(&j.source_path) == from) {
                        job.rename_source(&from, &to, &recording);
                        if let Err(e) = self.storage.upsert_job(job) {
                            self.status_line = format!("Could not save queue entry: {}", explain(&e));
                        }
                    }
                }
                WorkerEvent::WatchedJobReady { generation, mut job } => {
                    if generation != self.worker.watch_generation || !self.settings.folder_watch.enabled {
                        continue;
                    }
                    let recording = job.recording.clone();
                    match self.jobs.iter_mut().find(|j| j.id == job.id) {
                        // It got the recording that overwrote its own.
                        Some(waiting) if waiting.status == JobStatus::Queued => {
                            job.stage = waiting.stage.clone();
                            *waiting = job;
                            if let Err(e) = self.storage.upsert_job(waiting) {
                                self.status_line = format!("Could not save queue entry: {}", explain(&e));
                            }
                        }
                        taken => {
                            if taken.is_some() || self.worker.is_waiting(&job.id) {
                                job = job.retry();
                            }
                            self.enqueue_jobs(vec![job], true);
                        }
                    }
                    if let Some(recording) = recording {
                        self.worker.watched_job_saved(&recording);
                    }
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
        self.url_import = Default::default();
        self.url_import_rx = Some(crate::url_import::spawn(
            url,
            self.settings.ffmpeg_override.clone(),
            self.url_import.clone(),
            ctx.clone(),
        ));
    }

    /// Deletes a job's source once nothing needs it, if it came from a link.
    fn release_download(&self, source: &str, needs_it: impl Fn(&TranscriptionJobRecord) -> bool) {
        let path = Path::new(source);
        if crate::url_import::is_download(path) && !self.jobs.iter().any(|j| j.source_path == source && needs_it(j)) {
            crate::url_import::finish_download(path);
        }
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
        // A finished link import lives only in its open dialog.
        self.app_busy() || !self.new_job_dialogs.is_empty() || self.known_voices.busy() || self.extension.as_ref().is_some_and(|ext| ext.busy())
    }

    /// Runs `f` on the app's extension, if it has one, then does what it asked for.
    fn with_extension<R>(&mut self, f: impl FnOnce(&mut dyn Extension, &mut Host<'_>) -> R) -> Option<R> {
        let app_busy = self.app_busy();
        let open_line = self.workbench.open_line();
        let mut ext = self.extension.take()?;
        let mut host = Host::new(
            self.workbench.project.as_mut(),
            &self.settings,
            &mut self.player,
            crate::models::app_data_dir(),
            &mut self.status_line,
        );
        host.app_busy = app_busy;
        host.jobs = &self.jobs;
        host.voices = Some(&mut self.known_voices);
        let result = f(ext.as_mut(), &mut host);
        let requests = host.requests;
        self.extension = Some(ext);
        self.apply_host_requests(requests, open_line);
        Some(result)
    }

    /// The same for the Search page.
    fn with_search(&mut self, f: impl FnOnce(&mut Search, &mut Host<'_>)) {
        let app_busy = self.app_busy();
        let open_line = self.workbench.open_line();
        let Some(search) = self.search.as_mut() else { return };
        let mut host = Host::new(
            self.workbench.project.as_mut(),
            &self.settings,
            &mut self.player,
            crate::models::app_data_dir(),
            &mut self.status_line,
        );
        host.app_busy = app_busy;
        host.jobs = &self.jobs;
        f(search, &mut host);
        let requests = host.requests;
        self.apply_host_requests(requests, open_line);
    }

    /// The same for Known Voices, which changes the open project like an extension does.
    fn with_known_voices<R>(&mut self, f: impl FnOnce(&mut KnownVoices, &mut Host<'_>, Option<&mut dyn Extension>) -> R) -> R {
        let app_busy = self.app_busy();
        let open_line = self.workbench.open_line();
        let mut host = Host::new(
            self.workbench.project.as_mut(),
            &self.settings,
            &mut self.player,
            crate::models::app_data_dir(),
            &mut self.status_line,
        );
        host.app_busy = app_busy;
        host.jobs = &self.jobs;
        let result = f(&mut self.known_voices, &mut host, self.extension.as_mut().map(|ext| &mut **ext as &mut dyn Extension));
        let requests = host.requests;
        self.apply_host_requests(requests, open_line);
        result
    }

    fn poll_known_voices(&mut self, ctx: &Context) {
        if self.known_voices.asks_for_places() {
            let ours = crate::models::projects_dir();
            let open = self.workbench.project.as_ref().and_then(|p| p.path.clone());
            let elsewhere = open.into_iter().chain(self.jobs.iter().filter_map(|j| j.project_path.as_ref()).map(PathBuf::from));
            let elsewhere = elsewhere.filter(|p| !p.starts_with(&ours)).filter_map(|p| Some(p.parent()?.to_path_buf()));
            let projects = elsewhere.chain([ours.clone()]).collect();
            let more = self.extension.as_ref().map_or(Some(Default::default()), |ext| ext.folders_with_projects());
            self.known_voices.tell_places(projects, more.and_then(|more| with_folders_of_search(more, &spec().shared_data_dir())));
        }
        self.with_known_voices(|voices, host, _| voices.poll(ctx, host));
    }

    fn extension_project_opened(&mut self) {
        if self.workbench.project.is_some() {
            self.with_extension(|ext, host| ext.project_opened(host));
        }
    }

    /// What someone changed on the Settings page holds from now on.
    fn settings_changed(&mut self, mut settings: AppSettings) {
        // Not part of the page: an extension card may just have opened a project.
        settings.last_project_path = self.settings.last_project_path.take();
        self.settings = settings;
        self.settings.playback_speed = self.player.speed;
        let _ = self.storage.save_settings(&self.settings);
        let watch = self.worker.watch_generation;
        self.worker
            .configure_folder_watch(&self.settings.folder_watch);
        if self.worker.watch_generation != watch {
            self.arrived = 0;
            self.watch_problem = None;
        }
    }

    fn import_word_packs(&mut self, files: Vec<PathBuf>) {
        let import = move || files.into_iter().map(|src| {
            crate::wordpacks::import(&src).map_err(|e| format!("{}: {e:#}", src.file_name().unwrap_or_default().to_string_lossy()))
        }).collect::<Vec<_>>();
        self.write_behind(import, |app, imported| {
            let mut notes = Vec::new();
            for done in imported.unwrap_or_else(|stopped| vec![Err(format!("Import failed: {stopped}."))]) {
                notes.push(done.map_or_else(|why| why, |(id, name)| {
                    wordpacks_view::set_active(&mut app.settings.word_packs, &id, true);
                    format!("Imported '{name}'.")
                }));
            }
            let _ = app.storage.save_settings(&app.settings);
            app.status_line = notes.join(" ");
            app.word_packs.read_again();
        });
    }

    fn delete_word_pack(&mut self, pack: crate::wordpacks::PackFile) {
        let path = pack.path.clone();
        self.write_behind(move || crate::project::move_to_recycle_bin(&path), move |app, moved| {
            match moved.map_err(Into::into).and_then(|moved| moved) {
                Ok(()) => {
                    wordpacks_view::set_active(&mut app.settings.word_packs, &pack.id, false);
                    let _ = app.storage.save_settings(&app.settings);
                    app.status_line = format!("Moved '{}' to the Recycle Bin.", pack.name());
                }
                Err(e) => app.delete_failed(&e, pack.name(), deleting::Doomed::WordPack(pack.path.clone())),
            }
            app.word_packs.read_again();
        });
    }

    fn save_export(&mut self, dest: PathBuf) {
        let Some(project) = self.workbench.project.clone() else { return };
        let (opts, lines) = (self.export_opts.clone(), components::count(project.rows.len(), "line"));
        let to = dest.display().to_string();
        self.write_behind(move || crate::project::export::export_project(&project, &dest, &opts), move |app, exported| {
            app.status_line = match exported.map_err(Into::into).and_then(|exported| exported) {
                Ok(()) => format!("Exported {lines} -> {to}"),
                Err(e) => format!("Export failed: {}", explain(&e)),
            };
        });
    }

    /// Before another page is shown: what was typed on this one holds.
    fn finish_page(&mut self) {
        self.finish_review();
        if self.tab != ActiveTab::Settings {
            let mut settings = self.settings.clone();
            if self.settings_page.leave(&mut settings) {
                self.settings_changed(settings);
            }
        }
    }

    /// What was typed in Review is part of the project.
    fn finish_review(&mut self) {
        if self.tab != ActiveTab::Review {
            // Export must include a line left open in Review.
            if let Some(message) = self.workbench.leave_review() {
                self.status_line = message;
            }
            // So must what an extension's page reads from the disk. A save that just failed is
            // tried again by itself after a while.
            let reads = matches!(self.tab, ActiveTab::Export | ActiveTab::Search | ActiveTab::KnownVoices | ActiveTab::Extension(_));
            if reads && self.workbench.save_ok && self.workbench.save_pending() {
                self.workbench.save_typed();
            }
        }
    }

    fn apply_host_requests(&mut self, requests: Vec<HostRequest>, open_line: Option<TranscriptRow>) {
        // Going on to a page is about the project that was to be opened first.
        let mut opened = true;
        for request in requests {
            match request {
                HostRequest::Navigate(_) if !opened => {}
                // Once it is open, which goes to Review by itself.
                HostRequest::Navigate(tab) if self.opening.is_some() => self.when_open(move |app| app.tab = tab),
                HostRequest::Navigate(ActiveTab::Review | ActiveTab::Export) if self.workbench.project.is_none() => {}
                HostRequest::Navigate(tab) => self.tab = tab,
                HostRequest::OpenProject(path) => opened = self.open_project_path(path),
                HostRequest::OpenProjectAtLine { path, line, play } => self.open_in_review(path, move |app| {
                    if let Some(message) = app.workbench.show_line(&line, play, &mut app.player) {
                        app.status_line = message;
                    }
                }),
                HostRequest::OpenProjectAt { path, seconds, play } => self.open_in_review(path, move |app| {
                    if let Some(message) = app.workbench.show_moment(seconds, play, &mut app.player) {
                        app.status_line = message;
                    }
                }),
                HostRequest::OpenFiles(paths) => self.open_paths(paths),
                HostRequest::NewTranscription(choices) => self.new_transcription(choices),
                HostRequest::ProjectEdited { rows, names } => {
                    self.workbench.project_edited(rows, names, open_line.as_ref());
                    if !self.workbench.save_ok {
                        self.status_line = self.workbench.save_status.clone();
                    }
                }
            }
        }
    }

    /// The app's own running work, without the extension's.
    fn app_busy(&self) -> bool {
        self.jobs.iter().any(|j| matches!(j.status, JobStatus::Running | JobStatus::Queued))
            || self.reclustering.is_some()
            || self.recorder.active
            || self.recovery.busy()
            || !self.active_downloads.is_empty()
            || self.url_import_rx.is_some()
            || self.custom_import_rx.is_some()
            || self.is_writing()
    }

    fn poll_update_download(&mut self, ctx: &Context) {
        if let Some(rx) = &self.update_download_rx {
            loop {
                match rx.try_recv() {
                    Ok(crate::update::InstallProgress::Downloading(f)) => {
                        self.update_state = UpdateState::Downloading(f);
                    }
                    Ok(crate::update::InstallProgress::Ready(path, hash)) => {
                        self.update_hash = hash;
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
            let path = path.clone();
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
            if self.busy_for_update() {
                self.update_waits = None;
                return;
            }
            if self.update_waits.as_ref().is_some_and(|(_, next)| std::time::Instant::now() < *next) {
                return;
            }
            // The installer closes the app, so everything has to be saved first.
            self.update_waits = self.safe_to_close().err()
                .map(|unsaved| (unsaved.short(), std::time::Instant::now() + std::time::Duration::from_secs(5)));
            if self.update_waits.is_none() {
                match crate::update::run_installer(&path, &self.update_hash) {
                    Ok(()) => {
                        self.update_state = UpdateState::Installing;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    Err(e) => {
                        self.update_state = UpdateState::Failed(format!("Could not start the installer: {}", explain(&e)))
                    }
                }
            }
        }
    }
}

/// The line between a panel and the page is drawn beside the panel's own margin.
const PANEL_LINE: i8 = 1;

impl VerbatimApp {
    /// What is chosen in the sidebar.
    fn show_page(&mut self, ui: &mut egui::Ui, show_setup: bool) {
        match self.tab {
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
                    self.watch_problem.as_deref(),
                    self.opening.as_ref().map(|o| o.path.as_path()),
                    &mut self.recent,
                ) {
                    AddAudioAction::None => {}
                    AddAudioAction::PickFiles => self.open_file_picker_for_new_recording(),
                    AddAudioAction::OpenUrlImport => self.url_dialog.open = true,
                    AddAudioAction::OpenProjectFile => self.open_project_file_dialog(),
                    AddAudioAction::OpenPath(p) => {
                        self.open_project_path(p);
                    }
                    AddAudioAction::GoToModels => self.tab = ActiveTab::Models,
                }
            }
            ActiveTab::Record => match self.show_record_page(ui) {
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
                                format!("Could not start recording: {}", explain(&e));
                        }
                    }
                }
                RecorderAction::StopAndTranscribe {
                    title,
                    samples,
                    diarize,
                    speaker_count,
                } => {
                    let file = self.recorder.take_file();
                    self.transcribe_recording(title, samples, diarize, speaker_count, file);
                }
                RecorderAction::StatusMessage(m) => self.status_line = m,
            },
            ActiveTab::Transcribe => {
                match show_queue_view(ui, &self.jobs) {
                    QueueAction::None => {}
                    QueueAction::OpenNewRecording => self.open_file_picker_for_new_recording(),
                    QueueAction::OpenPath(p) => {
                        self.open_project_path(p);
                    }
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
                    QueueAction::RetryJob(id) => self.retry(&id),
                    QueueAction::DeleteJob(id) => self.request_job_deletion(&id),
                }
            }
            ActiveTab::Review => match self.workbench.show(ui, &mut self.player, &|name| self.known_voices.knows(name)) {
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
                    ExportViewAction::Save(dest) => self.save_export(dest),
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
                        } else if let Some(src) = crate::file_dialog()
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
            ActiveTab::Search => self.with_search(|search, host| search.show(ui, host)),
            ActiveTab::KnownVoices => {
                self.with_known_voices(|voices, host, ext| voices.show(ui, host, ext));
                // So it looks at its list again, which other apps change too.
                ui.ctx().request_repaint_after(follow::EVERY);
            }
            ActiveTab::WordPacks => {
                let outcome = self.word_packs.show(ui, &mut self.settings.word_packs);
                if outcome.changed {
                    let _ = self.storage.save_settings(&self.settings);
                }
                if let Some(message) = outcome.message {
                    self.status_line = message;
                }
                if let Some(files) = outcome.import {
                    self.import_word_packs(files);
                }
                if let Some(pack) = outcome.delete {
                    self.delete_word_pack(pack);
                }
            }
            ActiveTab::Settings => {
                // The extension reads the settings while the page edits a copy of them.
                let mut settings = self.settings.clone();
                let watch_problem = self.watch_problem.clone();
                let mut page = std::mem::take(&mut self.settings_page);
                page.sending = self.jobs.iter().any(|j| j.backend == crate::models::AsrBackend::OpenAiApi && matches!(j.status, JobStatus::Queued | JobStatus::Running));
                let changed = show_settings_view(ui, &mut page, &mut settings, watch_problem.as_deref(), |ui| {
                    self.with_extension(|ext, host| ext.show_settings(ui, host));
                });
                self.settings_page = page;
                if changed {
                    self.settings_changed(settings);
                }
            }
            ActiveTab::Extension(id) => {
                self.with_extension(|ext, host| ext.show(id, ui, host));
            }
        }
    }
}

impl eframe::App for VerbatimApp {
    /// Everything that must go on while the window is minimized or covered: egui then draws
    /// nothing and only calls this. Key presses and dropped files belong in `ui`, because
    /// here they would still be those of the last drawn frame.
    fn logic(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        if !self.native_icons_set {
            crate::set_native_window_icons(frame);
            closing::watch_shutdown(frame);
            self.native_icons_set = true;
        }
        self.page.step(&format!("{:?}{}", self.tab, if self.recorder.active { ", recording" } else { "" }));
        if let Some(Ok(report)) = self.crash_rx.as_ref().map(|rx| rx.try_recv()) {
            self.crash_rx = None;
            self.crash_report = report;
        }
        self.poll_worker_events(ctx);
        self.poll_behind(Some(ctx));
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
        self.poll_recovery();
        // While files are being deleted, nothing may look for them or write them again.
        if !self.deleting {
            self.follow_changes_elsewhere();
        }
        self.workbench.follow_player(&mut self.player);
        if let Some(why) = self.player.poll(ctx) {
            self.status_line = why;
        }
        // An extension saves beside the project as well, as with the review of a recording.
        if !self.deleting {
            self.with_search(|search, host| search.poll(ctx, host));
            self.poll_known_voices(ctx);
            self.with_extension(|ext, host| ext.poll(ctx, host));
            self.workbench.save_when_due(ctx);
        }
        if self.tab == ActiveTab::Record {
            if let Some(samples) = self.recorder_view.next_live_chunk(ctx, &mut self.recorder) {
                let _ = self.worker.cmd_tx.send(WorkerCommand::LiveTranscribeChunk {
                    session: self.recorder.session,
                    samples,
                    settings: self.settings.clone(),
                });
            }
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
        // Closed from the taskbar while minimized, only this runs. `ui` checks again once the
        // frame's typing has arrived.
        self.check_closing(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = &ui.ctx().clone();
        self.finish_page();

        // Global shortcuts
        if !ctx.text_edit_focused() && !focus::dialog_open(ctx) {
            if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::S)) {
                self.workbench.save_at_once();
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
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.open_paths(dropped);
        }
        let has_project = self.workbench.project.is_some();
        // Setup never covers the controls of a running recording.
        let setup_tab = self.tab == ActiveTab::AddAudio || (self.tab == ActiveTab::Record && !self.recorder.active);
        let show_setup = setup_tab && self.setup.visible(&self.settings);

        // Left Studio Sidebar (Linear / Descript style, 220px wide, sunken surface)
        egui::Panel::left("verbatim_sidebar")
            .resizable(false)
            .exact_size(220.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::SURFACE_SUNKEN)
                    .stroke(Stroke::NONE)
                    .inner_margin(Margin { left: 14, right: 14 - PANEL_LINE, top: 16, bottom: 16 }),
            )
            .show(ui, |ui| {
                // Brand header
                ui.horizontal(|ui| {
                    (spec().brand_mark)(ui);
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(app_name())
                            .font(FontId::new(21.0, FontFamily::Name(theme::BRAND_FONT.into())))
                            .color(INK),
                    );
                });

                ui.add_space(18.0);
                let extra = self
                    .with_extension(|ext, host| (ext.section(), ext.nav_items(host)))
                    .filter(|(_, items)| !items.is_empty());
                let library = vec![
                    (ActiveTab::Search, "Search", true, None),
                    (ActiveTab::KnownVoices, "Known Voices", true, self.known_voices.badge(self.workbench.project.as_ref())),
                    (ActiveTab::WordPacks, "Word Packs", true, None),
                ];
                let mut sections = vec![("LIBRARY", library)];
                sections.extend(extra.map(|(section, items)| {
                    (section, items.into_iter().map(|NavItem { id, label, enabled, badge }| (ActiveTab::Extension(id), label, enabled, badge)).collect())
                }));
                let (section_count, extra_rows) = (sections.len(), sections.iter().map(|(_, items)| items.len()).sum::<usize>());
                let rows = |ui: &mut egui::Ui, section_gap: f32, heading_gap: f32| {
                    ui.label(
                        RichText::new("WORKFLOW")
                            .font(FontId::new(10.5, FontFamily::Name(theme::SEMIBOLD_FONT.into())))
                            .color(theme::INK_3),
                    );
                    ui.add_space(heading_gap);

                    let running_cnt = self
                        .jobs
                        .iter()
                        .filter(|j| j.status == JobStatus::Running)
                        .count();
                    let dl_cnt = self.active_downloads.len();

                    let nav_items: [(ActiveTab, &str, bool, Option<usize>); 5] = [
                        (ActiveTab::Record, "Record", true, Some(self.recovery.count()).filter(|&n| n > 0)),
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
                        if sidebar_nav_item(ui, tab, label, self.tab == tab, enabled, badge, None).clicked()
                            && enabled
                        {
                            self.tab = tab;
                        }
                        ui.add_space(2.0);
                    }

                    for (section, items) in sections {
                        ui.add_space(section_gap);
                        ui.label(
                            RichText::new(section)
                                .font(FontId::new(10.5, FontFamily::Name(theme::SEMIBOLD_FONT.into())))
                                .color(theme::INK_3),
                        );
                        ui.add_space(heading_gap);
                        for (tab, label, enabled, badge) in items {
                            let row = sidebar_nav_item(ui, tab, label, self.tab == tab, enabled, badge, self.extension.as_deref());
                            if row.clicked() && enabled {
                                self.tab = tab;
                            }
                            ui.add_space(2.0);
                        }
                    }

                    ui.add_space(section_gap);
                    ui.label(
                        RichText::new("SYSTEM")
                            .font(FontId::new(10.5, FontFamily::Name(theme::SEMIBOLD_FONT.into())))
                            .color(theme::INK_3),
                    );
                    ui.add_space(heading_gap);

                    let sys_items: [(ActiveTab, &str, Option<usize>); 2] = [
                        (ActiveTab::Models, "Models", (dl_cnt > 0).then_some(dl_cnt)),
                        (ActiveTab::Settings, "Settings", None),
                    ];
                    for (tab, label, badge) in sys_items {
                        if sidebar_nav_item(ui, tab, label, self.tab == tab, true, badge, None).clicked() {
                            self.tab = tab;
                        }
                        ui.add_space(2.0);
                    }
                };
                // They may not fit a short window: tighten, then scroll.
                let room = ui.available_height() - ENGINE_ROW_H - 16.0;
                let (roomy, squeeze) = sidebar_roominess(room, 7 + extra_rows, 2 + section_count);
                let (section_gap, heading_gap) = ((8.0 + 8.0 * roomy).floor(), (4.0 + 2.0 * roomy).floor());
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = (8.0 * roomy).floor();
                    ui.spacing_mut().interact_size.y = (28.0 + 6.0 * roomy).floor() - squeeze;
                    egui::ScrollArea::vertical().id_salt("sidebar_rows").max_height(room).show_following(ui, |ui| rows(ui, section_gap, heading_gap));
                });

                // Pinned bottom: Engine Status Card
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    let (model_display, hw, on_gpu) = model_picker::engine_summary(&self.settings);
                    let model_ready = default_model_ready(&self.settings);
                    let dot = if !model_ready {
                        theme::YELLOW
                    } else if on_gpu {
                        theme::GREEN
                    } else {
                        accent()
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

        // Docked Bottom Studio Transport & Status Bar
        egui::Panel::bottom("verbatim_studio_bar")
            .frame(
                egui::Frame::new()
                    .fill(theme::SURFACE_SUNKEN)
                    .stroke(Stroke::NONE)
                    .inner_margin(Margin { left: 20, right: 20, top: 8 - PANEL_LINE, bottom: 8 }),
            )
            .show(ui, |ui| {
                focus::later(ui, "status bar", |ui| ui.horizontal(|ui| {
                    if let Some(proj) = self.workbench.project.as_ref() {
                        let n = proj.names.len().max(1);
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if crate::paint::vector_icon_button(
                            ui,
                            "Previous Voice",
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
                            "Stop Playback",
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
                                self.status_line = format!("Replay failed: {}", explain(&e));
                            }
                        }
                        if ui
                            .add(
                                theme::secondary_button(&format!("{:.2}x", self.player.speed))
                                    // As wide as the widest speed.
                                    .min_size(Vec2::new(64.0, 30.0)),
                            )
                            .on_hover_text("Cycle playback speed")
                            .accessible_name(format!("Playback Speed {:.2}x", self.player.speed))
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
                                theme::mono(ui, format!(
                                    "{dot} {}",
                                    crate::project::format_timestamp(meta.start_secs)
                                ), 12.0)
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
                                        .fill(theme::accent()),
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

                        // Right: Project breadcrumb, where the text before it leaves room.
                        let proj_title = self
                            .workbench
                            .project
                            .as_ref()
                            .map(|p| p.title.clone())
                            .unwrap_or_default();
                        if ui.available_width() >= 120.0 {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let text = RichText::new(format!("Project  ›  {proj_title}")).size(12.0).color(theme::INK_3);
                                ui.add(egui::Label::new(text).truncate());
                            });
                        }
                    } else {
                        ui.label(muted(ellipsize_middle(&self.status_line, 90)))
                            .on_hover_text(&self.status_line);
                    }
                }));
            });

        // Full-Bleed Studio Workspace
        // A click in the sidebar shows the other page in this same frame.
        self.finish_page();
        self.show_page_and_bar(ui, show_setup);

        // Drag-and-drop visual overlay
        let hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovering_files {
            let screen = ctx.content_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::unique("drop_overlay"),
            ));
            painter.rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(14, 15, 20, 210));
            painter.rect_stroke(
                screen.shrink(28.0),
                18.0,
                Stroke::new(2.0_f32, accent()),
                egui::StrokeKind::Inside,
            );
            let text = painter.layout_no_wrap(
                "Drop Audio, Video, or Project File to Open".into(),
                FontId::new(22.0, FontFamily::Name(theme::BOLD_FONT.into())),
                INK,
            );
            // On a plate, so the page doesn't run through the words.
            let plate = egui::Rect::from_center_size(screen.center(), text.size() + Vec2::new(56.0, 40.0));
            painter.rect(plate, egui::CornerRadius::same(theme::PANEL_RADIUS), theme::PANEL, Stroke::new(1.0_f32, theme::BORDER), egui::StrokeKind::Inside);
            painter.galley(plate.min + Vec2::new(28.0, 20.0), text, INK);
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
                        download.submit();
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
            self.when_saved(ctx, closing::Then::Regroup(new_count));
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
        self.show_delete_for_good(ctx);
        self.show_damaged(ctx);
        self.show_closing_dialog(ctx);
        // Again, for what was typed in this frame.
        self.check_closing(ctx);

        // Pixel-perfect native GPU screenshot capture when invoked with `--screenshot=PATH`
        if let Some(out_path) = self.screenshot_path.clone() {
            self.screenshot_frames += 1;
            // Late enough for dialogs to finish fading in.
            if self.screenshot_frames < 60 {
                ctx.request_repaint();
            } else if self.screenshot_frames == 60 {
                let window = ctx.clone();
                ctx.request_screenshot(move |img| {
                    let [w, h] = img.resolution();
                    let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                    if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, rgba) {
                        let _ = buf.save(out_path);
                    }
                    window.send_viewport_cmd(egui::ViewportCommand::Close);
                    window.request_repaint();
                });
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(ext) = &mut self.extension {
            ext.on_exit();
        }
        if let Some(search) = &mut self.search {
            search.on_exit();
        }
        self.known_voices.on_exit();
        self.player.stop();
        self.recorder.stop();
        self.finish_behind(std::time::Duration::from_secs(30));
        // It is on disk already, or someone chose to lose it. A last try, but not for long.
        let began = std::time::Instant::now();
        while self.workbench.saved_before_leaving().is_none() && began.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(later::SOON);
        }
        self.settings.playback_speed = self.player.speed;
        let _ = self.storage.save_settings(&self.settings);
    }
}

/// What Search reads, forgetting a voice has to reach as well. `None` while its list can't be read.
fn with_folders_of_search(mut places: known_voices::Places, data_dir: &std::path::Path) -> Option<known_voices::Places> {
    let folders = crate::search::read_folders(data_dir).ok()?;
    places.projects.extend(folders.of_apps(data_dir));
    places.whole.extend(folders.added);
    Some(places)
}

/// How far a sidebar with this many rows and headings can keep its usual spacing in `room`
/// points of height: 1 is the usual layout, 0 the tightest (28 px rows, 2 px apart). If a little is
/// still missing then, also how much lower each row has to be. If more is, the rows scroll.
fn sidebar_roominess(room: f32, rows: usize, headings: usize) -> (f32, f32) {
    let height = |row: f32, item: f32, section: f32, heading: f32| {
        // Headings are up to 14 px high; all but the first follow a section gap.
        rows as f32 * (row + item + 2.0) + headings as f32 * (14.0 + item + heading) + (headings - 1) as f32 * section
    };
    let (tight, usual) = (height(28.0, 0.0, 8.0, 4.0), height(34.0, 8.0, 16.0, 6.0));
    let missing = ((tight - room) / rows as f32).ceil().max(0.0);
    (((room - tight) / (usual - tight)).clamp(0.0, 1.0), if missing <= 4.0 { missing } else { 0.0 })
}

fn sidebar_nav_item(
    ui: &mut egui::Ui,
    tab: ActiveTab,
    label: &str,
    active: bool,
    enabled: bool,
    badge: Option<usize>,
    extension: Option<&dyn Extension>,
) -> egui::Response {
    let w = ui.available_width();
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, ui.spacing().interact_size.y), sense);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Tab, enabled, badge.map_or(label.to_owned(), |n| format!("{label}, {n}"))));
    ui.ctx().accesskit_node_builder(resp.id, |node| node.set_selected(active));
    let p = ui.painter();
    let hovered = enabled && resp.hovered();

    let (fill, stroke) = if active {
        (theme::accent_tint_bg(), Stroke::new(1.0_f32, theme::active_stroke()))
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
        p.rect_filled(bar, 1.5, accent());
    }

    let icon_col = if active {
        accent()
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
        ActiveTab::Search => search_view::paint_icon(p, icon_c, 13.0, icon_col),
        ActiveTab::KnownVoices => crate::paint::paint_nav_voice(p, icon_c, 13.0, icon_col),
        ActiveTab::WordPacks => crate::paint::paint_nav_words(p, icon_c, 13.0, icon_col),
        ActiveTab::Models => crate::paint::paint_nav_models(p, icon_c, 13.0, icon_col),
        ActiveTab::Settings => crate::paint::paint_nav_settings(p, icon_c, 13.0, icon_col),
        ActiveTab::Extension(id) => {
            if let Some(ext) = extension {
                ext.paint_icon(id, p, icon_c, 13.0, icon_col);
            }
        }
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
        p.rect_filled(badge_rect, 6.0, theme::primary_bg());
        let count = theme::mono_galley(ui, count.to_string(), 11.0, Color32::WHITE);
        let at = egui::Align2::CENTER_CENTER.anchor_size(badge_rect.center(), count.size()).min;
        p.galley(at, count, Color32::WHITE);
    }

    resp
}

const ENGINE_ROW_H: f32 = 48.0;

/// The active model at the foot of the sidebar, on the same grid as the nav items above it.
fn sidebar_engine_row(ui: &mut egui::Ui, name: &str, sub: &str, sub_color: Color32, dot: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ENGINE_ROW_H), egui::Sense::click());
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
    p.galley(egui::pos2(left, top), name.clone(), INK);
    p.galley(egui::pos2(left, sub_top), sub.clone(), sub_color);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Models: {}, {}", name.text(), sub.text())));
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
