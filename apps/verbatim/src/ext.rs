//! Extra pages for an app built on this crate.
//!
//! An [`Extension`] adds a sidebar section between WORKFLOW and SYSTEM, draws the pages
//! behind it, and can add cards to Settings. The rest of the app stays the same.
//! It gets the app's state through [`Host`], and asks for anything that would change
//! that state with a request ([`Host::navigate`] and so on), applied right after the call.
//!
//! What pages are built from: [`crate::theme`] (colors, buttons, text styles),
//! [`crate::paint`] (icons), [`crate::ui::components`] (page headers, dialogs, empty
//! states), [`crate::ui::settings_view::section_card`], [`crate::project`],
//! [`crate::storage`] (settings and job records), [`crate::audio`], [`crate::worker`]
//! and the speech engine, re-exported as [`crate::speech_core`]. `egui` and `eframe` are
//! re-exported too, so an extension always uses matching versions.
//!
//! All methods run on the UI thread. Long work belongs on a thread of the extension's
//! own that calls `egui::Context::request_repaint` when it has news for
//! [`Extension::poll`]. The context is in the `CreationContext` given to
//! [`AppSpec::extension`](crate::AppSpec::extension).
//!
//! To test pages, call [`crate::spec::install`], then draw them with a [`Host::new`] of
//! your own or in the whole app with
//! [`VerbatimApp::headless`](crate::ui::VerbatimApp::headless).

use crate::audio::player::AudioPlayer;
use crate::project::{Project, TranscriptRow};
use crate::storage::{AppSettings, TranscriptionJobRecord};
pub use crate::storage::{JobStatus, TrackSelection};
pub use crate::ui::ActiveTab;
use crate::ui::known_voices::{KnownVoices, Places};
use std::path::PathBuf;

pub use crate::ui::search_view::ID as SEARCH;

/// The built-in page with the people the app can recognize.
pub const KNOWN_VOICES: &str = "voices";

/// One sidebar row. `id` names the page in [`Extension::show`] and `--tab=<id>`.
///
/// With the id of a built-in page, such as [`KNOWN_VOICES`], the page has its row here instead of
/// in the LIBRARY section. The app draws that row and the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavItem {
    pub id: &'static str,
    pub label: &'static str,
    pub enabled: bool,
    pub badge: Option<usize>,
}

impl NavItem {
    /// A place for a built-in page.
    pub fn built_in(id: &'static str) -> Self {
        Self { id, label: "", enabled: true, badge: None }
    }
}

/// See [`Extension::offer`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Offer {
    /// Sentences. What doesn't fit is left out from the end, and pointing at them shows all.
    pub text: String,
    pub button: String,
    /// What pointing at the cross says, such as what stays when someone doesn't want it.
    pub no: String,
}

pub trait Extension {
    /// Heading of the sidebar section.
    fn section(&self) -> &'static str {
        "TOOLS"
    }

    /// Asked on every frame, so labels, badges and availability can follow the state.
    fn nav_items(&self, host: &Host<'_>) -> Vec<NavItem>;

    /// Draws a sidebar row's icon. The default is the same small mark for every row.
    fn paint_icon(&self, _id: &str, painter: &egui::Painter, center: egui::Pos2, size: f32, color: egui::Color32) {
        crate::paint::paint_nav_tool(painter, center, size, color);
    }

    /// Draws page `id` in the main area. The id may be one [`nav_items`](Self::nav_items)
    /// has since disabled, or a page without a row that the extension navigated to.
    fn show(&mut self, id: &str, ui: &mut egui::Ui, host: &mut Host<'_>);

    /// Adds buttons to the header of a built-in page, left of its own.
    fn page_buttons(&mut self, _id: &str, _ui: &mut egui::Ui, _host: &mut Host<'_>) {}

    /// Folders with projects that this extension knows of, besides those of the app. Someone who is forgotten in Known Voices is forgotten in there too. `None` if nobody
    /// can tell right now. Asked every second or so.
    fn folders_with_projects(&self) -> Option<Places> {
        Some(Places::default())
    }

    /// Something to offer on page `id`, also a built-in one of the LIBRARY, that nobody asked for, like files of an older version.
    /// It lies over the end of the page and pushes nothing. Asked on every frame that draws the
    /// page; the next one comes after the answer to this one.
    fn offer(&self, _id: &str) -> Option<Offer> {
        None
    }

    /// The answer to [`offer`](Self::offer). Don't offer the same again.
    fn answer_offer(&mut self, _id: &str, _yes: bool, _host: &mut Host<'_>) {}

    /// Adds to the end of the Settings page.
    fn show_settings(&mut self, _ui: &mut egui::Ui, _host: &mut Host<'_>) {}

    /// Called once per frame, whichever page is open, and also while the window is minimized.
    /// Not while the files of a project are being deleted: nothing may be saved beside them.
    /// Key presses belong in [`show`](Self::show): while minimized, `ctx.input` keeps the
    /// values of the last drawn frame.
    fn poll(&mut self, _ctx: &egui::Context, _host: &mut Host<'_>) {}

    /// A project was opened, or the open one was rebuilt by regrouping its voices.
    fn project_opened(&mut self, _host: &mut Host<'_>) {}

    /// The user deleted a project, open or not. Forget what was copied from it.
    fn project_deleted(&mut self) {}

    /// Work that an update must wait for, like a running transcription. As with
    /// transcriptions, closing the window by hand is not blocked: see
    /// [`save_before_closing`](Self::save_before_closing).
    fn busy(&self) -> bool {
        false
    }

    /// Whether something the user made isn't on disk yet. Asked on every frame.
    fn unsaved(&self) -> bool {
        false
    }

    /// The app is about to close, by hand or for an update: save what isn't on disk yet.
    /// An error keeps the app open and is shown to the user, so write it as a sentence.
    fn save_before_closing(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// The app is closing. The open project is saved right after.
    fn on_exit(&mut self) {}
}

/// The app's state during one [`Extension`] call.
pub struct Host<'a> {
    /// The open project. Change it only through [`edit_project`](Self::edit_project).
    pub project: Option<&'a mut Project>,
    pub project_path: Option<PathBuf>,
    pub settings: &'a AppSettings,
    pub player: &'a mut AudioPlayer,
    pub data_dir: PathBuf,
    /// The message at the bottom of the window.
    pub status: &'a mut String,
    /// The app is transcribing, recording or downloading. Heavy GPU work should wait.
    pub app_busy: bool,
    /// The Projects page's transcriptions, newest first, with their live status, progress
    /// and, once completed, project file.
    pub jobs: &'a [TranscriptionJobRecord],
    /// The people the app can recognize. `None` while their own page is drawn, and in tests
    /// that don't set it.
    pub voices: Option<&'a mut KnownVoices>,
    /// Applied in order after the call.
    pub requests: Vec<HostRequest>,
}

/// Choices made ahead for the New Transcription dialog. Whatever is `None` starts as usual,
/// and the user can still change everything before starting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewTranscription {
    pub files: Vec<PathBuf>,
    pub title: Option<String>,
    /// Tracks to transcribe and the one that is the mic, counted from 0. Ignored for a
    /// file that doesn't have all of them.
    pub tracks: Option<TrackSelection>,
    pub mic_label: Option<String>,
    pub separate_speakers: Option<bool>,
    /// 0 is automatic.
    pub speaker_count: Option<usize>,
}

/// A line an extension remembers from when it read the project. The project may have
/// changed since, so the line is found again by what it said and when.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LineRef {
    /// Position in [`Project::rows`](crate::project::Project::rows).
    pub index: usize,
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub speaker: usize,
    /// The audio track.
    pub source: String,
}

/// What an extension asked the app to do. Made by the methods of [`Host`].
#[derive(Debug, Clone, PartialEq)]
pub enum HostRequest {
    Navigate(ActiveTab),
    OpenProject(PathBuf),
    OpenProjectAt { path: PathBuf, seconds: f64, play: bool },
    OpenProjectAtLine { path: PathBuf, line: LineRef, play: bool },
    OpenFiles(Vec<PathBuf>),
    NewTranscription(NewTranscription),
    /// With the lines and names from before the edit.
    ProjectEdited { rows: Vec<TranscriptRow>, names: crate::project::Names },
}

impl<'a> Host<'a> {
    /// For tests. The app makes its own.
    pub fn new(
        project: Option<&'a mut Project>,
        settings: &'a AppSettings,
        player: &'a mut AudioPlayer,
        data_dir: PathBuf,
        status: &'a mut String,
    ) -> Self {
        let project_path = project.as_ref().and_then(|p| p.path.clone());
        Self { project, project_path, settings, player, data_dir, status, app_busy: false, jobs: &[], voices: None, requests: Vec::new() }
    }

    /// Switches page: an extension page id, or a built-in [`ActiveTab`]. Review and
    /// Export need an open project, and are ignored without one.
    pub fn navigate(&mut self, tab: impl Into<ActiveTab>) {
        self.requests.push(HostRequest::Navigate(tab.into()));
    }

    /// Saves the open project, opens this one and shows it in Review. To stay on a page,
    /// [`navigate`](Self::navigate) to it afterwards. That does nothing if the project
    /// couldn't be opened.
    pub fn open_project(&mut self, path: impl Into<PathBuf>) {
        self.requests.push(HostRequest::OpenProject(path.into()));
    }

    /// Opens this project in Review at the line spoken at `seconds`, or the nearest one,
    /// and plays from that moment if `play` is set. If the project is already open, its
    /// undo history stays.
    pub fn open_project_at(&mut self, path: impl Into<PathBuf>, seconds: f64, play: bool) {
        self.requests.push(HostRequest::OpenProjectAt { path: path.into(), seconds, play });
    }

    /// Like [`open_project_at`](Self::open_project_at), for one particular line, also when
    /// someone else talks at the same time. An edited, split, merged or moved line is still
    /// found. If it was deleted, Review shows the nearest line and says so.
    pub fn open_project_at_line(&mut self, path: impl Into<PathBuf>, line: LineRef, play: bool) {
        self.requests.push(HostRequest::OpenProjectAtLine { path: path.into(), line, play });
    }

    /// The same as dropping the files on the window: recordings go to the
    /// New Transcription dialog, a project opens.
    pub fn open_files(&mut self, paths: Vec<PathBuf>) {
        self.requests.push(HostRequest::OpenFiles(paths));
    }

    /// Opens the New Transcription dialog for recordings with some choices made. The job it
    /// starts appears in [`jobs`](Self::jobs) with the recording as its `source_path`.
    pub fn new_transcription(&mut self, choices: NewTranscription) {
        self.requests.push(HostRequest::NewTranscription(choices));
    }

    /// Changes the open project, then saves it and refreshes Review. All changes `edit`
    /// makes to lines and names are one step in Review's undo history. `None` without an
    /// open project.
    pub fn edit_project<R>(&mut self, edit: impl FnOnce(&mut Project) -> R) -> Option<R> {
        let project = self.project.as_deref_mut()?;
        let (rows, names) = (project.rows.clone(), project.names.clone());
        let result = edit(project);
        self.requests.push(HostRequest::ProjectEdited { rows, names });
        Some(result)
    }
}
