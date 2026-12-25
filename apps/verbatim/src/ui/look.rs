//! Draws every page without a window, for comparing the look of two builds.
//!
//! `VERBATIM_LOOK_DIR=<folder> cargo test every_page -- --ignored` writes a PNG and a list of
//! everything painted for each page. All content is made up. Nothing opens an audio device,
//! reads the everyday data folder or goes online.
#[path = "look/copy_tests.rs"]
mod copy_tests;
#[path = "look/found.rs"]
mod found;
#[path = "look/found_v3.rs"]
mod found_v3;
#[path = "look/found_v4.rs"]
mod found_v4;
#[path = "look/found_search.rs"]
mod found_search;
#[path = "look/helper_tests_v3.rs"]
mod helper_tests_v3;
#[path = "look/slow_tests.rs"]
mod slow_tests;
#[path = "look/still_tests.rs"]
mod still_tests;
use super::*;
use crate::project::TranscriptRow;
use crate::storage::ApiProfile;
use egui::{pos2, vec2};
use super::closing::{Then, Unsaved};
use crate::stage::{Session, SIZES};

fn example_project(dir: &std::path::Path) -> Project {
    let lines = [
        "Welcome back to the show. Today we are talking about bread.",
        "I brought three loaves, and only one of them is any good.",
        "Which one?",
        "The rye. It proofed overnight in the fridge, and the crust came out dark and crackly, so please try that one first and tell me honestly what you think about the crumb, the salt and the smell.",
        "Naïve question: does the flour matter? 80% hydration ▶ sticky.",
    ];
    let mut p = Project::new_empty("Bread Hour, Episode 12".into());
    p.names = vec!["Ann".into(), "Bo".into(), String::new(), "ann".into()].into();
    p.language = Some("en".into());
    p.duration_secs = Some(400.0);
    p.rows = (0..40)
        .map(|i| TranscriptRow {
            start: i as f64 * 10.0,
            end: i as f64 * 10.0 + 8.0,
            text: lines[i % lines.len()].into(),
            speaker: i % 4,
            source: "audio".into(),
            needs_review: i % 6 == 2,
            words: vec![],
        })
        .collect();
    p.path = Some(dir.join("bread.verbatim.json"));
    p
}

fn example_jobs(settings: &AppSettings) -> Vec<TranscriptionJobRecord> {
    let day = chrono::DateTime::from_timestamp(1_760_000_000, 0).unwrap();
    let mut jobs = Vec::new();
    for (i, status) in [JobStatus::Running, JobStatus::Queued, JobStatus::Completed, JobStatus::Failed, JobStatus::Canceled]
        .into_iter().enumerate()
    {
        let mut job = TranscriptionJobRecord::new(format!("Bread Hour, Episode {}", 12 - i), "bread.wav".into(), settings);
        job.id = format!("job-{i}");
        job.created_at = day;
        job.status = status;
        job.progress = 0.4;
        job.stage = "Transcribing chunk 3/9 (30%)".into();
        job.duration_secs = (i != 1).then_some(3725.0);
        if status == JobStatus::Completed {
            job.stage = "Completed · 586 words fixed".into();
        }
        job.project_path = (status == JobStatus::Completed).then(|| crate::stage::example("bread.verbatim.json").display().to_string());
        job.error = (status == JobStatus::Failed).then(|| "The audio file could not be read because its header is damaged".into());
        jobs.push(job);
    }
    jobs
}

fn session(dir: &std::path::Path, size: egui::Vec2, scale: f32, tab: ActiveTab, project: bool) -> Session {
    let ctx = Context::default();
    install_fonts_and_theme(&ctx);
    // A cloud engine, because no local model is installed here and setup would cover New Project.
    let mut settings = AppSettings {
        default_backend: crate::models::AsrBackend::OpenAiApi,
        default_mic_name: "Me".into(),
        check_for_updates: false,
        cpu_threads: 4,
        ..Default::default()
    };
    settings.api_profiles = vec![ApiProfile {
        name: "Work".into(),
        base_url: "https://api.example.com/v1".into(),
        api_key: String::new(),
        model: "whisper-1".into(),
    }];
    let mut player = AudioPlayer::silent();
    let mut workbench = WorkbenchState::default();
    if project {
        workbench.load_project(example_project(dir), &mut player);
    }
    let app = VerbatimApp {
        tab,
        storage: Storage::open_at(&dir.join("look.sqlite")).unwrap(),
        jobs: example_jobs(&settings),
        settings,
        worker: WorkerHandle::spawn(),
        player,
        recorder: LiveRecorder::new(),
        workbench,
        recorder_view: RecorderViewState {
            devices: vec![],
            title: "Recording · Example".into(),
            title_typed: true,
            diarize_on_finish: true,
            ..Default::default()
        },
        recovery: recovery::Recovery::new(&[]),
        export_opts: ExportOptions::default(),
        active_downloads: HashMap::new(),
        download_errors: HashMap::new(),
        setup: Setup::default(),
        word_packs: wordpacks_view::WordPacksView::new(true),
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
        status_line: "Ready".into(),
        notice: Notice::default(),
        reclustering: None,
        screenshot_path: None,
        screenshot_frames: 0,
        confirm_delete: None,
        closing: Default::default(),
        delete_for_good: None,
        damaged: None,
        behind: vec![],
        opening: None,
        openings: 0,
        deleting: false,
        watch_problem: None,
        arrived: 0,
        crash_report: None,
        crash_rx: None,
        page: crate::crash::doing("Page"),
        bars: Default::default(),
        update_rx: None,
        nvidia_rx: None,
        nvidia_gpu: None,
        nvidia_dialog: Default::default(),
        update_available: None,
        update_state: UpdateState::Offered,
        update_hash: String::new(),
        update_waits: None,
        update_download_rx: None,
        native_icons_set: false,
        extension: None,
        search: None,
        known_voices: known_voices::KnownVoices::new(dir.to_path_buf(), "look".into()),
    };
    Session::new(ctx, app, size, scale)
}

/// New files are read again every few seconds, which a slow PC shows in the middle of a test.
fn make_old(file: &std::path::Path) {
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 86_400);
    std::fs::File::options().write(true).open(file).unwrap().set_modified(old).unwrap();
}

/// The search page over a few projects in a folder of its own.
fn searching(s: &mut Session, projects: &[(&str, &str)]) {
    let root = tempfile::tempdir().unwrap();
    for (i, (title, who)) in projects.iter().enumerate() {
        let mut p = example_project(root.path());
        p.title = (*title).into();
        p.names = vec![(*who).into(), "Bo".into()].into();
        let file = root.path().join(format!("projects/{i}/{i}.verbatim.json"));
        p.save_to(&file).unwrap();
        make_old(&file);
    }
    s.app.search = Some(Search::at(s.context(), root.path().into()));
    s.keep = Some(Box::new(root));
    s.settle();
    s.wait_for(if projects.is_empty() { "No Projects Yet".into() } else { format!("*lines from {} project", projects.len()) }.as_str());
}

fn found(s: &mut Session) {
    searching(s, &[("2026-11-10 Bread Hour, Episode 12", "Ann"), ("2026-10-02 Kitchen notes", "Cleo")]);
    s.step(vec![egui::Event::Text("loaves".into())], vec![]);
    s.wait_for("Open");
    // Its play buttons are off from then on, as these projects have no audio.
    let start = std::time::Instant::now();
    while !s.app.search.as_ref().unwrap().audio_known() {
        assert!(start.elapsed().as_secs() < 60, "nobody looks for the audio");
        std::thread::sleep(std::time::Duration::from_millis(5));
        s.step(vec![], vec![]);
    }
    s.settle();
}

const TEN: [&str; 8] = ["Cleo", "Dan", "Edith", "Femi", "Gwen", "Hugo", "Ines", "Jo"];

/// These voices are remembered, and Bo's and that of someone else from before. The voice without a
/// name in the project sounds like the first.
fn know(s: &mut Session, names: &[&str]) {
    let k = &mut s.app.known_voices;
    k.change(|v| {
        *v = crate::voices::Voices::from([("Bo".into(), vec![1.0, 0.0]), ("Kim".into(), vec![0.0, 1.0])]);
        names.iter().for_each(|name| v.learn((*name).into(), vec![1.0, 0.0]));
    }).unwrap();
    if let Some(p) = &s.app.workbench.project {
        k.found = Some((known_voices::origin(p), vec![crate::voices::Suggestion { speaker: 2, name: names[0].into(), score: 0.82, clear: false }]));
    }
    s.settle();
}

/// As after a transcription: Bo was recognized and named, and the voice without a name could be
/// this person.
fn recognized(s: &mut Session, maybe: &str) {
    know(s, &[maybe]);
    s.app.known_voices.found = None;
    let p = s.app.workbench.project.as_mut().unwrap();
    for (voice, name, before) in [(1, "Bo", "Track 2 · Voice 1"), (2, maybe, "")] {
        let id = p.names.id(voice).unwrap().to_string();
        p.recognized.insert(id, crate::project::Recognized { name: name.into(), before: before.into() });
    }
    s.settle();
}

#[test]
fn a_recognized_name_can_be_taken_back_and_used_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), vec2(1380.0, 840.0), 1.0, ActiveTab::Review, true);
    recognized(&mut s, "Cleo");
    let names = |s: &Session| s.app.workbench.project.as_ref().unwrap().names.to_vec();
    // Every voice has a note, so all are equally far apart.
    assert_eq!(s.all("Voice not recognized").len(), 1);
    let numbers: Vec<f32> = ["01", "02", "03", "04"].iter().map(|n| s.all(n)[0].y).collect();
    assert!(numbers.windows(3).all(|w| ((w[1] - w[0]) - (w[2] - w[1])).abs() < 0.6), "{numbers:?}");
    // A name from the microphone or typed by hand was never compared, but this person is known.
    let place = s.all("Voice not recognized");
    s.app.workbench.project.as_mut().unwrap().names[0] = "kim".into();
    s.settle();
    // The voice below had the same name as this one before.
    assert_eq!((s.all("Known voice")[0].y, s.all("Voice not recognized").len()), (place[0].y, 1));
    s.app.workbench.project.as_mut().unwrap().names[0] = "Ann".into();
    s.settle();
    // The name is only in its box, so the note says whose voice it could be.
    assert_eq!((s.all("Recognized by voice").len(), s.all("Sounds like Cleo").len()), (1, 1));
    // The other Undo is the one for edits, below the transcript.
    let place = s.all("Undo")[0];
    let boxes = s.places("Use Name");
    s.click(place);
    s.settle();
    assert_eq!(names(&s), ["Ann", "Track 2 · Voice 1", "", "ann"]);
    assert_eq!(s.places("Use Name")[1..], boxes[..], "nothing below moves");
    // The same place takes that back.
    let again = s.all("Use Name")[0];
    s.click(again);
    s.settle();
    assert_eq!(names(&s), ["Ann", "Bo", "", "ann"]);
    s.click_on("Use Name");
    s.settle();
    assert_eq!(names(&s), ["Ann", "Bo", "Cleo", "ann"]);
    assert_eq!(s.all("Recognized by voice").len(), 2);

    // Who is forgotten is never offered again. The name in the transcript stays.
    let ctx = s.context().clone();
    s.app.known_voices.forget("Bo", &ctx).unwrap();
    s.settle();
    assert_eq!(names(&s)[1], "Bo");
    let undo = s.all("Undo")[0];
    s.click(undo);
    s.settle();
    assert_eq!(names(&s)[1], "Track 2 · Voice 1");
    assert!(s.all("Sounds like Bo").is_empty() && s.all("Use Name").is_empty());
}

/// New voices are at the top. Whoever is remembered is in one list: first the people of this
/// project in their colors, then the others by name.
#[test]
fn known_voices_shows_the_people_of_this_project_first() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), vec2(1380.0, 1000.0), 1.0, ActiveTab::KnownVoices, true);
    s.app.workbench.project.as_mut().unwrap().names[0] = "Zed".into();
    know(&mut s, &["Cleo", "Zed", "Dan"]);
    let y = |s: &Session, text: &str| s.find(text).y;
    let order = ["New Voices", "ann", "Remembered", "Zed", "Bo", "Cleo", "Dan", "Kim"].map(|text| y(&s, text));
    assert!(order.is_sorted(), "{order:?}");
    for (name, color) in [("Zed", crate::theme::speaker_color(0)), ("Bo", crate::theme::speaker_color(1)), ("Dan", crate::theme::INK)] {
        assert_eq!((s.all(name).len(), s.color(name)), (1, Some(color)), "{name}");
    }
    // Nobody new: only the list is left.
    let p = s.app.workbench.project.as_mut().unwrap();
    (p.names[2], p.names[3]) = ("Kim".into(), "bo".into());
    s.settle();
    assert!(s.all("New Voices").is_empty() && s.all("Remember Voice").is_empty());
    let order = ["Remembered", "Zed", "Bo", "Kim", "Cleo", "Dan"].map(|text| y(&s, text));
    assert!(order.is_sorted(), "{order:?}");
    assert_eq!(s.all("Bo").len(), 1, "two voices with one name are one person");
}

fn watch_lost(s: &mut Session) {
    s.app.settings.folder_watch.enabled = true;
    s.app.watch_problem = Some("Can't reach C:\\Example\\Incoming. Watching continues as soon as it is back.".into());
    s.settle();
}

#[test]
#[ignore = "writes images; set VERBATIM_LOOK_DIR and VERBATIM_DATA_DIR"]
fn every_page() {
    let out = PathBuf::from(std::env::var_os("VERBATIM_LOOK_DIR").expect("set VERBATIM_LOOK_DIR"));
    let data = crate::models::data_dir_override().expect("set VERBATIM_DATA_DIR to an empty folder");
    speech_core::models::set_models_dir(data.join("models"));
    std::fs::create_dir_all(&out).unwrap();
    on_every_page(&SIZES, |s, name| s.save(&out, name).join().unwrap());
}

/// Runs this on every page and every dialog, in each of these window sizes.
fn on_every_page(sizes: &[(egui::Vec2, f32)], visit: impl Fn(&mut Session, &str) + Sync) {
    use ActiveTab::{AddAudio, Export, KnownVoices, Models, Record, Review, Search, Settings, Transcribe, WordPacks};
    type Act = fn(&mut Session);
    let nothing: Act = |_| {};
    let pages: Vec<(&str, ActiveTab, bool, Act)> = vec![
        ("new-project", AddAudio, false, nothing),
        ("new-project-hover", AddAudio, true, |s| s.point_at(pos2(500.0, 200.0))),
        ("setup", AddAudio, false, |s| {
            s.app.settings.default_backend = crate::models::AsrBackend::ParakeetOnnx;
            s.settle();
        }),
        ("record", Record, false, nothing),
        ("record-unfinished", Record, false, |s| {
            let root = tempfile::tempdir().unwrap();
            for title in ["Bread Hour", "Kitchen notes"] {
                let samples = std::sync::Arc::new(parking_lot::Mutex::new(vec![0.1; 32_000]));
                drop(crate::audio::recording_file::RecordingWriter::start(root.path(), title, samples).finish());
            }
            s.app.recovery.look_in(root.path().into());
            s.keep = Some(Box::new(root));
            s.settle();
        }),
        ("projects", Transcribe, false, nothing),
        ("projects-tooltip", Transcribe, false, |s| {
            let retry = s.find("Retry");
            s.point_at(retry - vec2(61.0, 0.0));
        }),
        ("projects-empty", Transcribe, false, |s| {
            s.app.jobs.clear();
            s.settle();
        }),
        ("search-no-projects", Search, false, |s| searching(s, &[])),
        ("search", Search, false, |s| searching(s, &[("2026-11-10 Bread Hour, Episode 12", "Ann"), ("2026-10-02 Kitchen notes", "Cleo")])),
        ("search-results", Search, false, found),
        ("search-dates-open", Search, false, |s| {
            found(s);
            s.click_on("Any Time");
        }),
        ("search-custom-dates", Search, false, |s| {
            found(s);
            s.click_on("Any Time");
            s.click_on("From / To");
        }),
        ("search-folders", Search, false, |s| {
            found(s);
            s.click_on("Folders");
        }),
        ("search-cant-open", Search, false, |s| {
            // No permission, or another program has it.
            use std::os::windows::fs::OpenOptionsExt;
            let root = tempfile::tempdir().unwrap();
            for name in ["bread", "kitchen"] {
                let file = root.path().join(format!("projects/{name}/{name}.verbatim.json"));
                example_project(root.path()).save_to(&file).unwrap();
                make_old(&file);
            }
            let held = std::fs::File::options().read(true).share_mode(0).open(root.path().join("projects/bread/bread.verbatim.json")).unwrap();
            s.app.search = Some(super::Search::at(s.context(), root.path().into()));
            s.keep = Some(Box::new((held, root)));
            s.wait_for("1 project can't be opened");
        }),
        ("search-cant-open-folders", Search, false, |s| {
            use std::os::windows::fs::OpenOptionsExt;
            let root = tempfile::tempdir().unwrap();
            let file = root.path().join("projects/bread/bread.verbatim.json");
            example_project(root.path()).save_to(&file).unwrap();
            let held = std::fs::File::options().read(true).share_mode(0).open(file).unwrap();
            s.app.search = Some(super::Search::at(s.context(), root.path().into()));
            s.keep = Some(Box::new((held, root)));
            s.wait_for("1 project can't be opened");
            s.click_on("Folders");
            s.wait_for("Can't be opened");
        }),
        ("search-long-names", Search, false, |s| {
            searching(s, &[("2026-11-10 The very long title of an episode about bread, butter and everything else in a kitchen that is far too small for it", "Somebody with a remarkably long first name and another one after it")]);
            s.step(vec![egui::Event::Text("loaves".into())], vec![]);
            s.wait_for("Open");
        }),
        ("review", Review, true, nothing),
        ("review-recognized", Review, true, |s| recognized(s, "Cleo")),
        ("review-scrolled", Review, true, |s| s.scroll(pos2(800.0, 400.0), 12.0)),
        ("review-hover", Review, true, |s| s.point_at(pos2(800.0, 400.0))),
        ("review-edit", Review, true, |s| {
            s.app.workbench.show_replace = true;
            s.app.workbench.editing_row = Some((1, "I brought three loaves".into()));
            s.app.workbench.selected_rows = [1, 2].into();
            s.settle();
        }),
        ("review-filter-open", Review, true, |s| {
            let filter = s.find("All Speakers");
            s.click(filter);
        }),
        ("review-not-saved", Review, true, |s| {
            s.app.workbench.save_ok = false;
            s.app.workbench.save_status = "Save failed: The file is read-only".into();
            s.settle();
        }),
        ("review-file-gone", Review, true, |s| {
            s.app.workbench.save_ok = false;
            s.app.workbench.save_status = workbench::FILE_GONE.into();
            s.settle();
        }),
        ("review-folder-missing", Review, true, |s| {
            s.app.workbench.save_ok = false;
            s.app.workbench.save_status = "Save failed: The file or folder is missing.".into();
            s.settle();
            let label = s.find("*· Not Saved");
            s.point_at(label);
        }),
        ("review-empty", Review, false, nothing),
        ("review-cleared", Review, true, |s| {
            s.app.workbench.editing_row = Some((1, String::new()));
            s.settle();
        }),
        ("watch-lost", AddAudio, false, watch_lost),
        ("watch-arrived", AddAudio, false, |s| {
            s.app.arrived = 3;
            s.settle();
        }),
        ("projects-watch-arrived", Transcribe, false, |s| {
            s.app.arrived = 1;
            s.settle();
        }),
        ("settings-watch-lost", Settings, false, |s| {
            watch_lost(s);
            s.scroll(pos2(700.0, 400.0), 30.0);
        }),
        ("export", Export, true, nothing),
        ("export-csv", Export, true, |s| {
            s.app.export_opts.format = crate::project::export::ExportFormat::Csv;
            s.settle();
        }),
        ("export-json", Export, true, |s| {
            s.app.export_opts.format = crate::project::export::ExportFormat::Json;
            s.settle();
        }),
        ("voices-empty", KnownVoices, false, nothing),
        ("voices-nobody-yet", KnownVoices, true, nothing),
        ("voices", KnownVoices, true, |s| know(s, &["Cleo"])),
        ("voices-no-speaker-pack", KnownVoices, true, |s| {
            know(s, &["Cleo"]);
            s.app.known_voices.show_problem("Speaker models not found. Install Speaker Identification in Models.".into());
            s.settle();
        }),
        ("voices-notes", KnownVoices, true, |s| {
            know(s, &TEN);
            s.app.known_voices.pretend_notes(true, Some("Speaker models not found. Install Speaker Identification in Models."), 1);
            s.settle();
        }),
        ("voices-damaged", KnownVoices, true, |s| {
            s.app.known_voices.pretend_damaged("{");
            s.settle();
        }),
        ("voices-newer", KnownVoices, true, |s| {
            s.app.known_voices.pretend_damaged(r#"{"version":3,"voices":{}}"#);
            s.settle();
        }),
        ("voices-ten", KnownVoices, true, |s| know(s, &TEN)),
        ("voices-ten-bottom", KnownVoices, true, |s| {
            know(s, &TEN);
            s.scroll(pos2(700.0, 400.0), 40.0);
        }),
        ("voices-forget", KnownVoices, false, |s| {
            know(s, &["Cleo"]);
            // The trash can at the end of the row.
            let row = s.find("Cleo");
            s.click(pos2(s.context().content_rect().right() - 57.0, row.y));
            s.settle();
        }),
        ("word-packs", WordPacks, false, nothing),
        ("models", Models, false, nothing),
        ("models-scrolled", Models, false, |s| s.scroll(pos2(700.0, 400.0), 20.0)),
        ("settings", Settings, false, nothing),
        ("settings-scrolled", Settings, false, |s| s.scroll(pos2(700.0, 400.0), 20.0)),
        ("settings-bottom", Settings, false, |s| s.scroll(pos2(700.0, 400.0), 100.0)),
        ("settings-remove-profile", Settings, false, |s| {
            s.app.settings_page.ask_to_remove();
            s.settle();
        }),
        ("settings-ffmpeg-damaged", Settings, false, |s| {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("ffmpeg.exe");
            std::fs::write(&exe, "<!DOCTYPE html><html>Not found</html>").unwrap();
            s.app.settings.ffmpeg_override = exe.display().to_string();
            s.keep = Some(Box::new(dir));
            s.scroll(pos2(700.0, 400.0), 100.0);
        }),
        ("dialog-new-looking", AddAudio, false, |s| {
            let (dialog, go_on) = NewTranscriptionDialog::slow_for_files(vec![crate::stage::example("bread.wav"), crate::stage::example("cake.wav")], &s.app.settings);
            s.app.new_job_dialogs.push_back(dialog);
            s.keep = Some(Box::new(go_on));
            s.settle();
        }),
        ("settings-language-open", Settings, false, |s| {
            let language = s.find(speech_core::engines::language_label("auto"));
            s.click(language);
        }),
        ("dialog-new", AddAudio, false, |s| {
            let file = crate::stage::example("bread.wav");
            s.app.new_job_dialogs.push_back(NewTranscriptionDialog::open_for_files(vec![file], &s.app.settings));
            s.settle();
        }),
        ("dialog-url", AddAudio, false, |s| {
            s.app.url_dialog.open = true;
            s.settle();
        }),
        ("dialog-count", Review, true, |s| {
            s.app.voice_count_dialog.open = true;
            s.settle();
        }),
        ("dialog-delete", Transcribe, false, |s| {
            s.app.request_job_deletion("job-3");
            s.settle();
        }),
        ("dialog-delete-long", Transcribe, false, |s| {
            s.app.confirm_delete = Some(PendingDelete {
                title: "Bread Hour, Episode 12".into(),
                file: Some(crate::stage::example("bread.verbatim.json")),
                paths: vec![crate::stage::example("bread.verbatim.json"), crate::stage::example("bread.words.json")],
                stays: crate::project::Staying {
                    files: ["mic.wav", "mic.words.json", "track_1.wav", "bread.version-2.verbatim.json"].map(String::from).to_vec(),
                    other_project: Some("bread.version-2.verbatim.json".into()),
                },
                job_id: Some("job-2".into()),
                file_missing: false,
                recording: false,
                folder: false,
            });
            s.settle();
        }),
        ("dialog-delete-for-good", Transcribe, false, |s| {
            s.app.delete_for_good = Some(deleting::DeleteForGood {
                title: "Bread Hour, Episode 12".into(),
                doomed: deleting::Doomed::Recording(crate::stage::example("bread")),
            });
            s.settle();
        }),
        ("dialog-not-saved", Review, true, |s| {
            let unsaved = Unsaved::Project { title: "Bread Hour, Episode 12".into(), why: "The file is read-only".into() };
            s.app.closing.ask(unsaved, Then::CloseApp);
            s.settle();
        }),
        ("dialog-saving", Review, true, |s| {
            s.app.closing.writing = true;
            s.settle();
        }),
        ("dialog-file-gone", Review, true, |s| {
            s.app.closing.ask(Unsaved::Gone { title: "Bread Hour, Episode 12".into() }, Then::CloseProject);
            s.settle();
        }),
        ("dialog-two-versions", Review, true, |s| {
            let unsaved = Unsaved::TwoVersions { mine: "bread.version-2.verbatim.json".into(), other: "bread.verbatim.json".into() };
            s.app.closing.ask(unsaved, Then::Nothing);
            s.settle();
        }),
        ("dialog-recording-not-saved", Record, false, |s| {
            let why = "It can't be saved to disk: There is not enough space on the disk. (os error 112)".into();
            s.app.closing.ask(Unsaved::Recording { id: crate::ui::recovery::HeldId::new(), title: "Kitchen notes".into(), why, more: 0 }, Then::CloseApp);
            s.settle();
        }),
        ("dialog-damaged", Transcribe, false, |s| {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("bread.verbatim.json");
            std::fs::write(&file, "{").unwrap();
            std::fs::write(crate::project::backup_path(&file), "{}").unwrap();
            s.app.damaged = damaged::Damaged::check(&file);
            s.settle();
        }),
        ("record-stopped", Record, false, |s| {
            s.app.recorder.pretend_lost();
            s.settle();
        }),
        ("record-slept", Record, false, |s| {
            s.app.recorder.pretend_slept();
            s.settle();
        }),
        ("dialog-nvidia", Models, false, |s| {
            s.app.nvidia_dialog.gpu =
                Some(crate::models::gpu_pack::NvidiaGpu { name: "Example GPU".into(), driver_cuda: 13000, compute: (12, 0) });
            s.settle();
        }),
        ("update-banner", AddAudio, false, |s| {
            s.app.update_available =
                Some(crate::update::UpdateInfo { version: "9.9.9".into(), url: "https://example.com".into() });
            s.settle();
        }),
        ("crashed", AddAudio, false, |s| {
            s.app.crash_report = Some(crate::stage::example("crash.new.txt"));
            s.settle();
        }),
        ("update-downloading", Transcribe, false, |s| {
            s.app.update_available = Some(crate::update::UpdateInfo { version: "9.9.9".into(), url: "https://example.com".into() });
            s.app.update_state = UpdateState::Downloading(Some(0.4));
            s.settle();
        }),
        ("update-waits", Review, true, |s| {
            s.app.jobs.clear();
            s.app.update_available = Some(crate::update::UpdateInfo { version: "9.9.9".into(), url: "https://example.com".into() });
            s.app.update_state = UpdateState::Ready("setup.exe".into());
            // Long enough that this frame doesn't try to install.
            let unsaved = Unsaved::Project { title: "Bread Hour, Episode 12".into(), why: "There is not enough space on the disk".into() };
            s.app.update_waits = Some((unsaved.short(), std::time::Instant::now() + std::time::Duration::from_secs(3600)));
            s.settle();
        }),
        ("update-failed", AddAudio, false, |s| {
            s.app.update_available = Some(crate::update::UpdateInfo { version: "9.9.9".into(), url: "https://example.com".into() });
            s.app.update_state = UpdateState::Failed("The installer could not be downloaded: The server example.com could not be found. Check the internet connection".into());
            s.settle();
        }),
        ("link-import", AddAudio, false, |s| {
            let (tx, rx) = std::sync::mpsc::channel();
            std::mem::forget(tx);
            s.app.url_import_rx = Some(rx);
            s.app.url_import = std::sync::Arc::new(crate::url_import::Import::example());
            s.settle();
        }),
        ("failed-reasons", Transcribe, false, |s| {
            for (job, why) in s.app.jobs.iter_mut().zip([
                "The API answered: You exceeded your current quota, please check your plan and billing details.",
                "Whisper needs a processor with AVX2, which this PC doesn't have. Choose another model, such as Parakeet.",
                "This is a playlist or a text file, not a recording. Open the audio or video file itself.",
            ]) {
                (job.status, job.error) = (JobStatus::Failed, Some(why.into()));
            }
            s.settle();
        }),
        ("drop", AddAudio, false, |s| s.step(vec![], vec![Default::default()])),
    ];
    let runs: Vec<_> = sizes.iter().flat_map(|size| pages.iter().map(move |page| (*size, page))).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|threads| {
        for _ in 0..6 {
            threads.spawn(|| {
                while let Some(((size, scale), (name, tab, project, act))) =
                    runs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    let dir = tempfile::tempdir().unwrap();
                    let mut s = session(dir.path(), *size, *scale, *tab, *project);
                    s.settle();
                    act(&mut s);
                    visit(&mut s, name);
                }
            });
        }
    });
}

/// A small window may leave out "Saved", but never that something is not saved.
#[test]
fn unsaved_changes_show_in_every_window_size() {
    // A slow PC would be done with saving before the window is looked at.
    crate::ui::workbench::SAVES_BY_ITSELF.set(false);
    for (size, scale) in SIZES {
        let dir = tempfile::tempdir().unwrap();
        let mut s = session(dir.path(), size, scale, ActiveTab::Review, true);
        let path = s.app.workbench.project.as_ref().unwrap().path.clone().unwrap();
        s.app.workbench.project.as_mut().unwrap().save().unwrap();
        assert!(s.app.workbench.save_project());
        s.settle();
        assert_eq!(s.all("· Saved").is_empty(), size.x < 1340.0, "{size}");

        s.app.workbench.editing_row = Some((1, "Typed but not saved".into()));
        s.settle();
        assert_eq!(s.all("· Not Saved Yet").len(), 1, "{size}");

        // A few words beside the title, the whole reason in the tooltip and for screen readers.
        let shows = |s: &mut Session, short: &str, why: &str| {
            s.settle();
            let text = if size.x < 1340.0 || short.is_empty() { "· Not Saved".to_string() } else { format!("· Not Saved: {short}") };
            let label = s.find(&text);
            assert!(s.places("Bread Hour, Episode 12").iter().any(|r| r.left() > 500.0), "the title is there");
            s.point_at(label);
            assert_eq!(s.all(why).len(), 1, "{size}: {why}");
            s.point_at(pos2(1.0, 1.0));
            assert!(s.spoken().contains(&format!("Not Saved: {why}")), "{size}: {why}");
            if size.x >= 1340.0 {
                assert!(!s.cut("Bread Hour, Episode 12") && !s.cut(&text), "{size}: {why}");
            }
        };
        let set_read_only = |on| {
            let mut access = std::fs::metadata(&path).unwrap().permissions();
            access.set_readonly(on);
            std::fs::set_permissions(&path, access).unwrap();
        };
        set_read_only(true);
        assert!(!s.app.workbench.save_before_leaving());
        shows(&mut s, "File Is Read-Only", "The file is read-only");
        set_read_only(false);
        assert!(s.app.workbench.save_project());

        std::fs::remove_file(&path).unwrap();
        assert!(!s.app.workbench.save_project());
        shows(&mut s, "File Is Gone", "The project file was moved or deleted");

        // Made from real errors, so new wording there can't lose the short form unnoticed.
        use std::io::{Error, ErrorKind::*};
        for (kind, short) in [
            (StorageFull, "Disk Is Full"),
            (PermissionDenied, "No Access"),
            (ReadOnlyFilesystem, "Disk Is Read-Only"),
            (NotFound, "Folder Is Missing"),
            (TimedOut, ""),
        ] {
            let why = speech_core::errors::explain(&Error::from(kind).into());
            s.app.workbench.save_status = format!("Save failed: {why}");
            shows(&mut s, short, why.trim_end_matches('.'));
        }
    }
}

#[test]
fn a_long_update_failure_keeps_its_buttons_in_the_window() {
    for (size, scale) in SIZES {
        let dir = tempfile::tempdir().unwrap();
        let mut s = session(dir.path(), size, scale, ActiveTab::AddAudio, false);
        s.app.update_available = Some(crate::update::UpdateInfo { version: "9.9.9".into(), url: "https://example.com".into() });
        s.app.update_state = UpdateState::Failed("The server could not be found. ".repeat(20));
        s.settle();
        let button = s.find("Not Now");
        assert!(button.x < size.x - 40.0, "{size}: {button}");
        s.click(button);
        assert!(s.app.update_available.is_none(), "{size}");
    }
}

/// Headings start where the text under them does.
#[test]
fn review_headings_line_up_with_their_columns() {
    for (size, scale) in SIZES {
        let dir = tempfile::tempdir().unwrap();
        let mut s = session(dir.path(), size, scale, ActiveTab::Review, true);
        s.settle();
        let left = |text: &str| s.places(text).iter().map(|r| r.left()).fold(0.0, f32::max);
        let mut columns = vec![("Time", "00:00:00"), ("*Transcript", "Which one?")];
        if size.x >= 1340.0 {
            columns.push(("Speaker", "Bo"));
        }
        for (heading, line) in columns {
            assert!(left(line) > 500.0, "{size}: {line}");
            assert!((left(heading) - left(line)).abs() < 0.6, "{size}: {heading} at {}, {line} at {}", left(heading), left(line));
        }
    }
}

#[path = "keyboard_tests.rs"]
mod keyboard_tests;
#[path = "long_text_tests.rs"]
mod long_text_tests;
#[path = "script_tests.rs"]
mod script_tests;
