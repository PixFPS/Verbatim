//! Another app on this crate, through the public API only: its own name, colors, folders
//! and page, drawn by the real app layout without a window or audio device.
//! One test function, because a process runs one app.

mod common;

use common::Window;
use std::sync::atomic::{AtomicUsize, Ordering};
use verbatim::egui::{self, Color32};
use verbatim::ext::{ActiveTab, HostRequest, JobStatus, NewTranscription, TrackSelection};
use verbatim::project::{Project, TranscriptRow};
use verbatim::storage::{AppSettings, Storage, TranscriptionJobRecord};
use verbatim::ui::VerbatimApp;
use verbatim::{theme, AppSpec, Extension, Host, NavItem, Palette, VERBATIM};

const TEAL: Palette = Palette {
    accent: Color32::from_rgb(0x20, 0xd0, 0xc0),
    primary_bg: Color32::from_rgb(0x10, 0x70, 0x68),
    ..Palette::VIOLET
};

static OPENED: AtomicUsize = AtomicUsize::new(0);
static POLLED: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
struct Notes {
    clicks: usize,
}

impl Extension for Notes {
    fn section(&self) -> &'static str {
        "NOTEBOOK"
    }

    fn nav_items(&self, host: &Host<'_>) -> Vec<NavItem> {
        vec![
            NavItem { id: "notes", label: "Notes", enabled: true, badge: (self.clicks > 0).then_some(self.clicks + 40) },
            NavItem { id: "summary", label: "Summary", enabled: host.project.is_some(), badge: None },
        ]
    }

    fn show(&mut self, id: &str, ui: &mut egui::Ui, host: &mut Host<'_>) {
        verbatim::ui::components::page_header(ui, &format!("Page {id}"), None, |_| {});
        if ui.button("Rename Voice").clicked() {
            self.clicks += 1;
            host.edit_project(|project| project.names[0] = "Renamed".into());
            *host.status = "Renamed a voice.".into();
        }
        if ui.button("Go to Settings").clicked() {
            host.navigate(ActiveTab::Settings);
        }
        if ui.button("Open Call").clicked() {
            let path = host.data_dir.join("call.verbatim.json");
            host.open_project(path);
            host.navigate("summary");
        }
        for job in host.jobs {
            ui.label(format!("{} is {:?}", job.title, job.status));
        }
        if ui.button("Transcribe Call").clicked() {
            let file = host.data_dir.join("call.wav");
            host.new_transcription(NewTranscription {
                files: vec![file],
                title: Some("Monday Call".into()),
                tracks: Some(TrackSelection { checked: vec![0], mic: Some(0) }),
                mic_label: Some("Cleo".into()),
                separate_speakers: Some(true),
                speaker_count: Some(7),
            });
        }
        if ui.button("Jump").clicked() {
            let path = host.project_path.clone().unwrap();
            host.open_project_at(path, 5.5, false);
        }
    }

    fn show_settings(&mut self, ui: &mut egui::Ui, _host: &mut Host<'_>) {
        verbatim::ui::settings_view::section_card(ui, "Notebook Options", |ui| {
            ui.label("One card");
        });
    }

    fn poll(&mut self, _ctx: &egui::Context, _host: &mut Host<'_>) {
        POLLED.fetch_add(1, Ordering::Relaxed);
    }

    fn project_opened(&mut self, host: &mut Host<'_>) {
        assert!(host.project.is_some() && host.project_path.is_some());
        OPENED.fetch_add(1, Ordering::Relaxed);
    }
}

fn studio() -> AppSpec {
    AppSpec {
        name: "Studio",
        window_title: "Studio Window",
        version: "9.8.7",
        data_dirs: ("io", "studio", "Studio"),
        data_dir_env: "STUDIO_LAYOUT_TEST_DATA_DIR",
        instance_name: "Studio.SingleInstance",
        palette: TEAL,
        update_feed: None,
        extension: Some(|_| Box::<Notes>::default()),
        ..VERBATIM
    }
}

fn uses(shapes: &[egui::epaint::ClippedShape], color: Color32) -> bool {
    shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == color))
}

#[test]
fn another_app_has_its_own_identity_and_pages() {
    // Settings shows where it found FFmpeg, and that folder can have any name.
    std::env::set_var("PATH", "");
    let app = studio();
    std::env::remove_var(app.data_dir_env);
    assert_ne!(app.real_data_dir(), VERBATIM.real_data_dir());
    for real in [AppSpec::data_dir, AppSpec::url_import_dir, AppSpec::models_dir] {
        assert!(std::panic::catch_unwind(|| real(&studio())).is_err(), "only the app gets the real folders");
        std::env::set_var(app.data_dir_env, "");
        assert!(std::panic::catch_unwind(|| real(&studio())).is_err(), "an empty name is none");
        std::env::remove_var(app.data_dir_env);
    }
    assert_eq!(app.mutex_name(), "Local\\Studio.SingleInstance");
    assert_eq!(app.full_title(), "Studio Window");
    assert_eq!(app.user_agent(), "Studio/9.8.7");
    let shared = AppSpec { shared_models_dir: Some(|| "shared-models".into()), ..app };
    assert_eq!(shared.models_dir(), std::path::PathBuf::from("shared-models"));

    let dir = tempfile::tempdir().unwrap();
    std::env::set_var(VERBATIM.data_dir_env, dir.path());
    assert_eq!(app.word_packs_dir(), dir.path().join("wordpacks"), "one list of word packs for every app");
    let own = tempfile::tempdir().unwrap();
    std::env::set_var(app.data_dir_env, own.path());
    assert_eq!(app.word_packs_dir(), own.path().join("wordpacks"), "a test copy keeps its own");
    std::env::set_var(app.data_dir_env, dir.path());
    assert_ne!(app.url_import_dir(), VERBATIM.url_import_dir());
    assert_eq!(shared.models_dir(), dir.path().join("models"), "a test copy never uses the shared models");
    assert!(app.mutex_name().len() > "Local\\Studio.SingleInstance".len());
    assert!(app.full_title().starts_with("Studio Window · Test copy"));

    let mut project = Project::new_empty("Call".into());
    project.names = vec!["Ann".into()].into();
    project.rows = [(0.0, "hello there"), (5.0, "goodbye")].map(|(start, text)| TranscriptRow {
        start, end: start + 1.0, text: text.into(), speaker: 0,
        source: "audio".into(), needs_review: false, words: vec![],
    }).into();
    let file = dir.path().join("call.verbatim.json");
    project.path = Some(file.clone());
    project.save().unwrap();

    verbatim::audio::write_wav_16k(&dir.path().join("call.wav"), &vec![0.1; 16_000]).unwrap();
    let mut job = TranscriptionJobRecord::new("Old Call".into(), "old.wav".into(), &AppSettings::default());
    job.status = JobStatus::Failed;
    

    verbatim::spec::install(app);
    Storage::open().unwrap().upsert_job(&job).unwrap();
    let ctx = egui::Context::default();
    let app = VerbatimApp::headless(&ctx);
    // Tall enough to show all of Settings, whose cards scroll.
    let mut w = Window { ctx, app, size: egui::vec2(1380.0, 1600.0) };

    assert_eq!(theme::accent(), TEAL.accent);
    assert_eq!(verbatim::models::app_data_dir(), dir.path());
    let shapes = w.settle();
    assert!(uses(&shapes, TEAL.accent) && !uses(&shapes, Palette::VIOLET.accent));
    let texts = w.texts();
    assert!(!texts.iter().any(|t| t.contains("Verbatim")), "{texts:?}");
    let at = |wanted: &str| texts.iter().position(|t| t == wanted).unwrap_or_else(|| panic!("{wanted} missing: {texts:?}"));
    assert!(at("Studio") < at("WORKFLOW") && at("Export") < at("NOTEBOOK"));
    assert!(at("NOTEBOOK") < at("Notes") && at("Notes") < at("Summary") && at("Summary") < at("SYSTEM"));

    // Disabled without a project.
    w.click("Summary");
    assert_eq!(w.app.tab(), ActiveTab::AddAudio);
    w.click("Notes");
    assert_eq!(w.app.tab(), ActiveTab::Extension("notes"));
    assert!(w.shows("Page notes"));

    // The page sees the app's transcriptions, and can prepare a new one.
    assert!(w.shows("Old Call is Failed"));
    w.click("Transcribe Call");
    let texts = w.texts();
    for wanted in ["New Transcription", "Monday Call", "Cleo", "7"] {
        assert!(texts.iter().any(|t| t == wanted), "{wanted}: {texts:?}");
    }
    w.click("Cancel");
    assert!(!w.shows("New Transcription"));

    // Requests are applied in order: the project opens, then the page stays the extension's.
    w.click("Open Call");
    assert_eq!(OPENED.load(Ordering::Relaxed), 1);
    assert_eq!(w.app.tab(), ActiveTab::Extension("summary"));
    assert!(w.shows("Page summary"));

    // Edits made by the page are saved and reach Review; its badge shows in the sidebar.
    w.click("Rename Voice");
    assert_eq!(Project::load(&file).unwrap().names, ["Renamed"]);
    assert!(w.shows("41") && w.shows("Renamed a voice."));
    w.click("Jump");
    assert_eq!(w.app.tab(), ActiveTab::Review);
    assert!(w.shows("goodbye"));
    assert_eq!(OPENED.load(Ordering::Relaxed), 1, "the open project is not loaded again");
    // Undo in Review takes the page's edit back.
    let undo = egui::Event::Key { key: egui::Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, w.size)),
        events: vec![egui::Event::ModifiersChanged(egui::Modifiers::COMMAND), undo],
        ..Default::default()
    };
    w.app.headless_frame(&w.ctx, input);
    // Review saves in the background.
    let started = std::time::Instant::now();
    while Project::load(&file).unwrap().names != ["Ann"] {
        assert!(started.elapsed().as_secs() < 10, "{:?}", Project::load(&file).unwrap().names);
        std::thread::sleep(std::time::Duration::from_millis(20));
        w.settle();
    }
    w.click("Notes");
    w.click("Go to Settings");
    let texts = w.texts();
    assert!(texts.iter().any(|t| t == "Notebook Options") && texts.iter().any(|t| t == "One card"));
    assert!(!texts.iter().any(|t| t.contains("Check for updates")), "no update feed, so no update setting");
    assert!(!texts.iter().any(|t| t.contains("Verbatim")), "{texts:?}");
    for page in ["Review", "Export", "Projects", "Word Packs", "Models"] {
        w.click(page);
        let texts = w.texts();
        assert!(!texts.iter().any(|t| t.contains("Verbatim")), "{page}: {texts:?}");
    }
    assert!(POLLED.load(Ordering::Relaxed) > 10);

    // An extension can also be tested on its own.
    let (settings, mut player, mut status) = (Default::default(), verbatim::audio::player::AudioPlayer::silent(), String::new());
    let mut host = Host::new(None, &settings, &mut player, dir.path().into(), &mut status);
    host.navigate("notes");
    assert_eq!(host.requests, [HostRequest::Navigate(ActiveTab::Extension("notes"))]);
}
