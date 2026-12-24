//! Closing, deleting and opening projects in the real app without a window or audio device, on
//! synthetic audio. One process runs one app, so the tests take turns.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use verbatim::audio::recording_file::{audio_path, find_unfinished, recordings_dir, RecordingWriter};
use verbatim::egui::{self, Rect};
use verbatim::project::Project;
use verbatim::storage::{JobStatus, Storage};
use verbatim::ui::VerbatimApp;
use verbatim::{AppSpec, VERBATIM};

#[path = "found/mod.rs"]
mod found;

struct Window {
    ctx: egui::Context,
    app: VerbatimApp,
    size: egui::Vec2,
}

impl Window {
    fn open(size: [f32; 2]) -> Self {
        let ctx = egui::Context::default();
        let app = VerbatimApp::headless(&ctx);
        Self { ctx, app, size: size.into() }
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> Vec<egui::Shape> {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        self.app.headless_frame(&self.ctx, input).shapes.into_iter().map(|s| s.shape).collect()
    }

    fn settle(&mut self) -> Vec<egui::Shape> {
        for _ in 0..3 {
            self.frame(vec![]);
        }
        self.frame(vec![])
    }

    fn texts(&mut self) -> Vec<(String, Rect)> {
        self.settle().into_iter().filter_map(|s| match s {
            egui::Shape::Text(t) => Some((t.galley.text().to_string(), Rect::from_min_size(t.pos, t.galley.size()))),
            _ => None,
        }).collect()
    }

    fn find(&mut self, wanted: &str) -> Vec<Rect> {
        self.texts().into_iter().filter(|(t, _)| t == wanted).map(|(_, r)| r).collect()
    }

    fn rect(&mut self, wanted: &str) -> Rect {
        let texts = self.texts();
        texts.iter().rev().find(|(t, _)| t == wanted).unwrap_or_else(|| panic!("{wanted} is not shown: {texts:?}")).1
    }

    fn click(&mut self, wanted: &str) {
        let pos = self.rect(wanted).center();
        let button = |pressed| egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default(),
        };
        self.frame(vec![egui::Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
    }

    fn until(&mut self, what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(120);
        while !done() {
            if Instant::now() >= end {
                panic!("timed out: {what}. On screen: {:?}", self.texts().into_iter().map(|(t, _)| t).collect::<Vec<_>>());
            }
            self.frame(vec![]);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A local transcription API that can refuse requests.
fn mock_api(broken: Arc<AtomicBool>) -> String {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut client in server.incoming().flatten() {
            let (mut request, mut chunk) = (Vec::new(), [0u8; 65536]);
            loop {
                let n = client.read(&mut chunk).unwrap_or(0);
                request.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&request[..request.len().min(4096)]).to_lowercase();
                let head = request.windows(4).position(|w| w == b"\r\n\r\n");
                let length = text.split("content-length: ").nth(1).and_then(|t| t.split("\r\n").next()?.parse::<usize>().ok());
                if n == 0 || matches!((head, length), (Some(h), Some(l)) if request.len() >= h + 4 + l) {
                    break;
                }
            }
            let (status, body) = if broken.load(Ordering::Relaxed) {
                ("500 Internal Server Error", "{}")
            } else {
                ("200 OK", r#"{"text":"hello there","language":"en"}"#)
            };
            let _ = write!(client, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    url
}

/// As a crash leaves it: written by the real writer, released, never finished by the app.
fn unfinished(title: &str, secs: usize) -> PathBuf {
    let samples: Vec<f32> = (0..secs * 16_000).map(|n| (n as f32 * 0.05).sin() * 0.4).collect();
    RecordingWriter::start(&recordings_dir(), title, Arc::new(parking_lot::Mutex::new(samples))).finish().dir.clone()
}

fn jobs() -> Vec<verbatim::storage::TranscriptionJobRecord> {
    Storage::open().unwrap().load_jobs()
}


use std::os::windows::fs::OpenOptionsExt;

fn be_studio() {
    verbatim::spec::install(AppSpec {
        name: "Studio", data_dirs: ("io", "studio-safety-test", "Studio"),
        data_dir_env: "SAFETY_TEST_DATA_DIR", instance_name: "Studio.SafetyTest", update_feed: None, ..VERBATIM
    });
}

fn setup() -> (std::sync::MutexGuard<'static, ()>, tempfile::TempDir) {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let data = tempfile::tempdir().unwrap();
    std::env::set_var("SAFETY_TEST_DATA_DIR", data.path());
    be_studio();
    let store = Storage::open().unwrap();
    let mut settings = store.load_settings();
    settings.default_backend = verbatim::models::AsrBackend::OpenAiApi;
    settings.use_vad_by_default = false;
    settings.diarize_by_default = false;
    settings.api_profiles.truncate(1);
    settings.api_profiles[0].base_url = mock_api(Arc::new(AtomicBool::new(false)));
    settings.api_profiles[0].model = "whisper-1".into();
    settings.active_api_profile = 0;
    store.save_settings(&settings).unwrap();
    (guard, data)
}

fn wavs(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() { out.extend(wavs(&p)) } else if p.extension().is_some_and(|x| x == "wav") { out.push(p) }
    }
    out
}

/// Clicks the window's X. Returns whether the app asked to stay open.
fn close_window(w: &mut Window) -> bool {
    let mut input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, w.size)), ..Default::default()
    };
    input.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    let out = w.app.headless_frame(&w.ctx, input);
    let stays = out.viewport_output.values().any(|v| v.commands.iter().any(|c| matches!(c, egui::ViewportCommand::CancelClose)));
    if !stays {
        verbatim::eframe::App::on_exit(&mut w.app, None);
    }
    stays
}

fn recover_one(w: &mut Window, title: &str) -> verbatim::storage::TranscriptionJobRecord {
    w.click("Record");
    w.click("Recover");
    w.until("the project", || jobs().iter().any(|j| j.title == title && j.status == JobStatus::Completed));
    w.settle();
    jobs().into_iter().find(|j| j.title == title).unwrap()
}

#[test]
fn closing_with_an_edit_that_cannot_be_saved_is_not_silent() {
    let (_g, _data) = setup();
    unfinished("Edited call", 2);
    let mut w = Window::open([1380.0, 840.0]);
    let job = recover_one(&mut w, "Edited call");
    let path = PathBuf::from(job.project_path.unwrap());
    w.click("Review");
    open_line(&mut w, "hello there");
    w.frame(vec![egui::Event::Text(" plus my correction".into())]);
    // A sync or backup tool reads the file without letting it be replaced.
    let mut other = None;
    // A virus scanner may still be looking at the new file.
    w.until("the lock", || {
        other = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).ok();
        other.is_some()
    });
    let stayed = close_window(&mut w);
    drop(other);
    let text = Project::load(&path).unwrap().rows[0].text.clone();
    let folder: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().flatten().map(|e| e.file_name()).collect();
    assert!(stayed || text.contains("my correction"), "closed without a word; the file says {text:?}, folder {folder:?}");
}

/// The same steps without the lock, so the test above fails for the right reason.
#[test]
fn control_closing_saves_the_edit() {
    let (_g, _data) = setup();
    unfinished("Edited call", 2);
    let mut w = Window::open([1380.0, 840.0]);
    let path = PathBuf::from(recover_one(&mut w, "Edited call").project_path.unwrap());
    w.click("Review");
    open_line(&mut w, "hello there");
    w.frame(vec![egui::Event::Text(" plus my correction".into())]);
    close_window(&mut w);
    assert!(Project::load(&path).unwrap().rows[0].text.contains("my correction"));
}

#[test]
fn closing_with_a_recording_only_in_memory_is_not_silent() {
    let (_g, data) = setup();
    // Neither folder can be written, as on a full disk.
    std::fs::write(data.path().join("recordings"), "").unwrap();
    let mut w = Window::open([1380.0, 840.0]);
    let _ = std::fs::remove_dir_all(data.path().join("projects"));
    std::fs::write(data.path().join("projects"), "").unwrap();
    w.app.stop_and_transcribe_for_test("Unsaved call", vec![0.3; 32_000]);
    w.until("the job to fail", || jobs().iter().any(|j| j.status == JobStatus::Failed));
    w.click("Record");
    let shown: Vec<_> = w.texts().into_iter().map(|(t, _)| t).filter(|t| t.contains("memory")).collect();
    println!("shown: {shown:?}");
    assert_eq!(shown.len(), 1);
    assert!(close_window(&mut w), "the app closed at once and the only copy of the audio is gone");
}

/// Double-clicks a line's words and waits for its text box to take the focus.
fn open_line(w: &mut Window, words: &str) {
    // The transcript is the rightmost place that shows a line, as in the workbench tests.
    let pos = w.texts().into_iter().filter(|(t, _)| t == words).map(|(_, r)| r.center())
        .max_by(|a, b| a.x.total_cmp(&b.x)).expect("the line is not shown");
    // Half a second of egui time, or the click before this one makes it a triple click.
    for _ in 0..30 { w.frame(vec![]); }
    click_at(w, pos);
    click_at(w, pos);
    w.settle();
    assert!(w.ctx.egui_wants_keyboard_input(), "the line did not open for editing");
}

fn click_at(w: &mut Window, pos: egui::Pos2) {
    let button = |pressed| egui::Event::PointerButton {
        pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default(),
    };
    w.frame(vec![egui::Event::PointerMoved(pos)]);
    w.frame(vec![button(true)]);
    w.frame(vec![button(false)]);
}

/// A recording folder made by the sibling app or a newer version, with a job of that app.
#[test]
fn a_recording_from_another_app_recovers() {
    let (_g, data) = setup();
    let dir = unfinished("Sibling call", 2);
    let theirs = data.path().join("other-app").join("audio.wav");
    std::fs::write(dir.join("recording.json"), serde_json::json!({
        "version": 2, "title": "Sibling call", "started_at": "2031-01-01T00:00:00Z", "job_source": theirs, "added_later": [1, 2]
    }).to_string()).unwrap();
    let mut w = Window::open([1380.0, 840.0]);
    let job = recover_one(&mut w, "Sibling call");
    w.until("clean-up", || !dir.exists());
    let project = Project::load(Path::new(&job.project_path.unwrap())).unwrap();
    assert_eq!(hound::WavReader::open(project.resolve_audio_path("audio").unwrap()).unwrap().duration(), 32_000);
}

const KILL_ENV: &str = "SAFETY_KILL_DIR";

#[test]
#[ignore = "child process of the_app_killed_while_transcribing_keeps_the_audio"]
fn app_kill_child() {
    let Some(dir) = std::env::var_os(KILL_ENV) else { return };
    let (_g, _unused) = setup();
    std::env::set_var("SAFETY_TEST_DATA_DIR", &dir);
    let store = Storage::open().unwrap();
    let mut s = store.load_settings();
    s.default_backend = verbatim::models::AsrBackend::OpenAiApi;
    s.use_vad_by_default = false;
    s.api_profiles.truncate(1);
    s.api_profiles[0].base_url = mock_api(Arc::new(AtomicBool::new(false)));
    store.save_settings(&s).unwrap();
    drop(store);
    unfinished("Killed job", 40);
    let mut w = Window::open([1380.0, 840.0]);
    w.click("Record");
    std::fs::write(Path::new(&dir).join("go"), "").unwrap();
    w.click("Recover");
    w.until("never", || false);
}

/// Kills the app at different points between Recover and the final clean-up.
#[test]
fn the_app_killed_while_transcribing_keeps_the_audio() {
    let runs: Vec<_> = (0..16u64).map(|n| {
        let data = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "app_kill_child", "--ignored"]).env(KILL_ENV, data.path())
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
        std::thread::spawn(move || {
            let end = Instant::now() + Duration::from_secs(60);
            while !data.path().join("go").exists() {
                assert!(Instant::now() < end && child.try_wait().unwrap().is_none(), "child {n} never got going");
                std::thread::sleep(Duration::from_millis(2));
            }
            std::thread::sleep(Duration::from_millis(n * n * 9));
            child.kill().unwrap();
            child.wait().unwrap();
            let raw = std::fs::read_dir(data.path().join("recordings")).into_iter().flatten().flatten()
                .any(|e| std::fs::metadata(audio_path(&e.path())).is_ok_and(|m| m.len() == 44 + 1_280_000));
            let project = std::fs::read_dir(data.path().join("projects")).into_iter().flatten().flatten()
                .flat_map(|e| std::fs::read_dir(e.path()).into_iter().flatten().flatten()).map(|e| e.path())
                .filter(|p| p.to_string_lossy().ends_with(".verbatim.json"))
                .any(|p| Project::load(&p).is_ok_and(|p| hound::WavReader::open(p.resolve_audio_path("audio").unwrap()).unwrap().duration() == 640_000));
            println!("killed {} ms after Recover: recording {raw}, project {project}", n * n * 9);
            assert!(raw || project, "run {n}: no complete copy of the audio");
        })
    }).collect();
    runs.into_iter().for_each(|r| r.join().unwrap());
}

#[test]
fn a_recording_in_memory_is_kept_once_the_disk_works_again() {
    let (_g, data) = setup();
    std::fs::write(data.path().join("recordings"), "").unwrap();
    let mut w = Window::open([1380.0, 840.0]);
    let _ = std::fs::remove_dir_all(data.path().join("projects"));
    std::fs::write(data.path().join("projects"), "").unwrap();
    w.app.stop_and_transcribe_for_test("Unsaved call", vec![0.3; 32_000]);
    w.until("the job to fail", || jobs().iter().any(|j| j.status == JobStatus::Failed));
    assert!(close_window(&mut w));
    let texts: Vec<String> = w.texts().into_iter().map(|(t, _)| t).collect();
    for wanted in ["Recording Not Saved", "Try Again", "Save a Copy", "Cancel", "Close Anyway"] {
        assert!(texts.iter().any(|t| t == wanted), "{wanted}: {texts:?}");
    }
    assert!(texts.iter().any(|t| t.starts_with("The recording “Unsaved call” is only in memory. It can't be saved to disk: ")), "{texts:?}");
    std::fs::remove_file(data.path().join("recordings")).unwrap();
    assert!(!close_window(&mut w), "it can be saved now");
    drop(w);
    let found = find_unfinished(&recordings_dir());
    assert_eq!(found.iter().map(|r| (r.title.as_str(), r.duration_secs)).collect::<Vec<_>>(), [("Unsaved call", 2.0)]);
}

#[test]
fn close_anyway_closes() {
    let (_g, _data) = setup();
    unfinished("Edited call", 2);
    let mut w = Window::open([1380.0, 840.0]);
    let path = PathBuf::from(recover_one(&mut w, "Edited call").project_path.unwrap());
    w.click("Review");
    open_line(&mut w, "hello there");
    w.frame(vec![egui::Event::Text(" plus my correction".into())]);
    // The app may still be checking the project of the job that just finished.
    let mut other = None;
    w.until("nobody uses the file", || {
        other = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).ok();
        other.is_some()
    });
    assert!(close_window(&mut w));
    assert!(w.texts().iter().any(|(t, _)| t.starts_with("Your latest changes to “Edited call” are not saved. Save failed: ")));
    w.click("Cancel");
    assert!(w.find("Close Anyway").is_empty());
    assert!(close_window(&mut w), "asks again");
    w.settle();
    w.click("Close Anyway");
    assert!(!close_window(&mut w));
}

#[test]
fn deleting_a_recorded_project_deletes_its_audio() {
    let (_g, data) = setup();
    let dir = unfinished("Private call", 2);
    let mut w = Window::open([1380.0, 840.0]);
    let job = recover_one(&mut w, "Private call");
    w.until("clean-up", || !dir.exists());
    println!("before: {:?}", wavs(data.path()));
    w.click("Review");
    w.click("Delete");
    for _ in 0..20 { w.frame(vec![]); std::thread::sleep(Duration::from_millis(20)); }
    let said: Vec<String> = w.texts().into_iter().map(|(t, _)| t).filter(|t| t.contains("Recycle Bin")).collect();
    w.click("Delete");
    w.until("the project to go", || !Path::new(job.project_path.as_ref().unwrap()).exists());
    let status = w.texts().into_iter().map(|(t, _)| t).find(|t| t.starts_with("Moved"));
    println!("dialog: {said:?}, status: {status:?}, jobs left: {}", jobs().len());
    let left = wavs(data.path());
    assert!(left.is_empty(), "the whole recording is still on disk, and nothing in the app lists it: {left:?}");
}

/// The same project, opened under another spelling of its path, deleted from the Projects page.
#[test]
fn deleting_an_open_project_closes_it_however_its_path_is_spelled() {
    let (_g, data) = setup();
    unfinished("Open call", 2);
    let mut w = Window::open([1380.0, 840.0]);
    let path = PathBuf::from(recover_one(&mut w, "Open call").project_path.unwrap());
    let lower = path.with_file_name(path.file_name().unwrap().to_string_lossy().to_lowercase());
    std::fs::write(data.path().join("open-request.txt"), format!("{}\n", lower.display())).unwrap();
    std::thread::sleep(Duration::from_millis(600));
    w.settle();
    w.click("Projects");
    let open = w.rect("Open").center();
    click_at(&mut w, open - egui::vec2(61.0, 0.0));
    for _ in 0..20 { w.frame(vec![]); std::thread::sleep(Duration::from_millis(20)); }
    w.click("Delete");
    w.until("the project to go", || !path.exists());
    // The file is gone a moment before the app hears that all of it is.
    let end = Instant::now() + Duration::from_secs(30);
    while !w.texts().iter().any(|(t, _)| t.contains("Moved the project")) && Instant::now() < end {
        w.frame(vec![]);
        std::thread::sleep(Duration::from_millis(20));
    }
    let said = w.texts().into_iter().map(|(t, _)| t).filter(|t| t.contains("Moved the project") || t.starts_with("Project  ›")).collect::<Vec<_>>();
    w.click("Review");
    let still_open = w.texts().iter().any(|(t, _)| t == "hello there");
    assert!(!still_open, "deleted, but still open in Review ({said:?})");
}

#[test]
fn a_damaged_last_project_is_mentioned_at_startup() {
    let (_g, data) = setup();
    let path = data.path().join("call.verbatim.json");
    std::fs::write(&path, r#"{"title":"call","names":["A"],"ro"#).unwrap();
    std::fs::write(path.with_extension("previous"), serde_json::to_string(&Project::new_empty("call".into())).unwrap()).unwrap();
    let store = Storage::open().unwrap();
    let mut s = store.load_settings();
    s.last_project_path = Some(path.to_string_lossy().into());
    store.save_settings(&s).unwrap();
    let mut w = Window::open([1380.0, 840.0]);
    let texts: Vec<String> = w.texts().into_iter().map(|(t, _)| t).collect();
    println!("{texts:?}");
    assert!(texts.iter().any(|t| t.contains("call.verbatim.json") || t.to_lowercase().contains("could not open")), "nothing says the project is damaged");
}

/// The app with a project of one line open.
fn with_project(path: &Path) -> Window {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut project = Project::new_empty("Call".into());
    project.rows.push(serde_json::from_value(serde_json::json!({
        "start": 0.0, "end": 1.0, "text": "hello there", "speaker": 0, "source": "audio", "needs_review": false, "words": []
    })).unwrap());
    project.save_to(path).unwrap();
    let store = Storage::open().unwrap();
    let mut settings = store.load_settings();
    settings.last_project_path = Some(path.to_string_lossy().into());
    store.save_settings(&settings).unwrap();
    let mut w = Window::open([1380.0, 840.0]);
    w.click("Review");
    w
}

fn shows(w: &mut Window, words: &str) -> bool {
    w.texts().iter().any(|(t, _)| t.contains(words))
}

#[test]
fn a_change_from_elsewhere_and_an_edit_are_both_kept() {
    let (_g, data) = setup();
    let path = data.path().join("call.verbatim.json");
    let mut w = with_project(&path);
    let mut theirs = Project::load(&path).unwrap();
    theirs.title = "Theirs".into();
    theirs.rows[0].text = "hello from there".into();
    // While a line is open the window waits with what it finds, however slow this PC is.
    open_line(&mut w, "hello there");
    theirs.save().unwrap();
    w.frame(vec![egui::Event::Text(" and mine".into())]);
    assert!(close_window(&mut w), "the user has to know first");
    assert!(shows(&mut w, "Your version is saved as “call.version-2.verbatim.json”"));
    let mine = path.with_file_name("call.version-2.verbatim.json");
    assert!(Project::load(&mine).unwrap().rows[0].text.contains("and mine"));
    assert_eq!(Project::load(&path).unwrap().title, "Theirs");
    let opens_next = || Storage::open().unwrap().load_settings().last_project_path.map(std::path::PathBuf::from);
    assert_eq!(opens_next(), Some(mine.clone()), "whatever happens before the answer");
    w.click("Use My Version");
    assert!(!close_window(&mut w));
    assert!(Project::load(&path).unwrap().rows[0].text.contains("and mine"));
    let theirs = path.with_file_name("call.version-3.verbatim.json");
    assert_eq!(Project::load(&theirs).unwrap().title, "Theirs");
    assert_eq!((mine.exists(), opens_next()), (false, Some(path)));
}

#[test]
fn the_other_version_opens_when_chosen_and_mine_stays() {
    let (_g, data) = setup();
    let path = data.path().join("call.verbatim.json");
    let mut w = with_project(&path);
    let mut theirs = Project::load(&path).unwrap();
    theirs.rows[0].text = "hello from there".into();
    // While a line is open the window waits with what it finds, however slow this PC is.
    open_line(&mut w, "hello there");
    theirs.save().unwrap();
    w.frame(vec![egui::Event::Text(" and mine".into())]);
    assert!(close_window(&mut w));
    w.click("Use the Other Version");
    assert!(!close_window(&mut w));
    assert!(Project::load(&path.with_file_name("call.version-2.verbatim.json")).unwrap().rows[0].text.contains("and mine"));
    assert_eq!(Project::load(&path).unwrap().rows[0].text, "hello from there");
}

/// Nobody touches this window, and still it shows what the other copy saved.
#[test]
fn a_change_from_elsewhere_shows_up_by_itself() {
    let (_g, data) = setup();
    let path = data.path().join("call.verbatim.json");
    let mut w = with_project(&path);
    let mut theirs = Project::load(&path).unwrap();
    theirs.rows[0].text = "hello from there".into();
    theirs.save().unwrap();
    for _ in 0..80 {
        w.frame(vec![]);
        if shows(&mut w, "hello from there") {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(shows(&mut w, "hello from there"));
    assert!(shows(&mut w, "This project was changed somewhere else."));
    assert!(!path.with_file_name("call.version-2.verbatim.json").exists());
}

#[test]
fn a_project_whose_file_is_gone_can_still_be_closed() {
    let (_g, data) = setup();
    let path = data.path().join("call.verbatim.json");
    let mut w = with_project(&path);
    std::fs::remove_file(&path).unwrap();
    assert!(close_window(&mut w));
    assert!(shows(&mut w, "Project File Is Gone"));
    w.click("Close Anyway");
    assert!(!close_window(&mut w));
    assert!(!path.exists(), "a deleted project doesn't come back by itself");
}

/// The Recycle Bin takes no paths this long.
#[test]
fn what_cannot_be_recycled_is_only_deleted_after_a_second_question() {
    let (_g, data) = setup();
    let deep = (0..5).fold(data.path().to_path_buf(), |d, i| d.join(format!("{i}{}", "a".repeat(50))));
    let path = deep.join("call.verbatim.json");
    let notes = deep.join("notes.txt");
    let mut w = with_project(&path);
    std::fs::write(&notes, "mine").unwrap();
    for (answer, left) in [("Cancel", true), ("Delete Permanently", false)] {
        w.click("Delete");
        w.settle();
        w.click("Delete");
        assert!(path.exists());
        assert!(shows(&mut w, "nothing was deleted yet"));
        w.click(answer);
        w.settle();
        assert_eq!(path.exists(), left, "{answer}");
        assert_eq!(shows(&mut w, "hello there"), left, "{answer}");
    }
    assert!(notes.exists());
    assert!(shows(&mut w, "Permanently deleted “Call”."));
}

#[test]
fn the_backup_of_a_damaged_project_opens_as_a_new_file() {
    let (_g, data) = setup();
    let path = data.path().join("call.verbatim.json");
    drop(with_project(&path));
    std::fs::copy(&path, verbatim::project::backup_path(&path)).unwrap();
    std::fs::write(&path, "{").unwrap();
    let mut w = Window::open([1380.0, 840.0]);
    w.click("Open Backup");
    assert!(shows(&mut w, "hello there"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");
    assert!(path.with_file_name("call.version-2.verbatim.json").exists());
}

/// A recording whose transcription failed goes with its row. The one of a project that was
/// moved elsewhere stays: that row only leaves the list.
#[test]
fn deleting_a_row_takes_its_recording_only_without_a_transcript() {
    for moved in [false, true] {
        let (_g, data) = setup();
        let store = Storage::open().unwrap();
        let source = data.path().join("projects").join("rec-0f4a1c52-8f0e-4a55-9d0b-0a2c9f3d7e11").join("audio.wav");
        verbatim::audio::write_wav_16k(&source, &[0.1; 16_000]).unwrap();
        let mut job = verbatim::storage::TranscriptionJobRecord::new("Failed call".into(), source.to_string_lossy().into(), &store.load_settings());
        job.status = if moved { JobStatus::Completed } else { JobStatus::Failed };
        job.project_path = moved.then(|| data.path().join("gone.verbatim.json").to_string_lossy().into());
        store.upsert_job(&job).unwrap();
        let mut w = Window::open([1380.0, 840.0]);
        w.click("Projects");
        let texts = w.texts();
        let row = texts.iter().find(|(t, _)| t == "Failed call").unwrap_or_else(|| panic!("{texts:?}")).1;
        let last = texts.iter().filter(|(_, r)| (r.center().y - row.center().y).abs() < 30.0).map(|(_, r)| r.left()).fold(0.0, f32::max);
        // The trash button is left of the row's last button, or at its end.
        let mut open = false;
        for x in (0..60).map(|i| last - 100.0 + i as f32 * 5.0) {
            click_at(&mut w, egui::pos2(x, row.center().y + 8.0));
            w.settle();
            open = shows(&mut w, "“Failed call”");
            if open { break; }
        }
        assert!(open, "no delete dialog: {:?}", w.texts());
        assert_eq!(shows(&mut w, "Its recording moves to the Recycle Bin"), !moved);
        w.click(if moved { "Remove" } else { "Delete" });
        w.until("the row to go", || jobs().is_empty());
        assert_eq!(source.exists(), moved);
        let taken = [source.parent().unwrap(), &source].into_iter().find_map(verbatim::recycle::taken);
        assert_eq!(taken, (!moved).then(|| vec!["audio.wav".to_string()]));
    }
}

/// A minimized window draws nothing: egui only calls `logic`, and closes after it.
#[test]
fn closing_from_the_taskbar_while_minimized_asks_too() {
    let (_g, data) = setup();
    let path = data.path().join("call.verbatim.json");
    let mut w = with_project(&path);
    let info = egui::ViewportInfo {
        minimized: Some(true),
        events: vec![egui::ViewportEvent::Close],
        ..Default::default()
    };
    let mut input = egui::RawInput::default();
    input.viewports.insert(egui::ViewportId::ROOT, info);
    let close = |w: &mut Window| {
        let out = w.ctx.run_logic(&input, |ctx| eframe::App::logic(&mut w.app, ctx, &mut eframe::Frame::_new_kittest()));
        let sent = out.viewport_commands.get(&egui::ViewportId::ROOT).cloned().unwrap_or_default();
        (sent.contains(&egui::ViewportCommand::CancelClose), sent.contains(&egui::ViewportCommand::Minimized(false)))
    };
    assert_eq!(close(&mut w), (false, false), "nothing to lose");
    std::fs::remove_file(&path).unwrap();
    assert_eq!(close(&mut w), (true, true), "the window comes back to ask");
    assert!(shows(&mut w, "Project File Is Gone"));
}

/// Folder Watch, link imports and project files together: a watched file that was renamed while
/// it waited and a file from a link both transcribe after a restart, and are found from then on.
#[test]
fn waiting_files_are_found_after_a_rename_and_a_restart() {
    let (_g, data) = setup();
    let watched = data.path().join("watched");
    std::fs::create_dir(&watched).unwrap();
    let tone = |path: &Path| verbatim::audio::write_wav_16k(path, &vec![0.1; 32_000]).unwrap();
    let store = Storage::open().unwrap();
    let working = store.load_settings();
    let mut settings = working.clone();
    settings.folder_watch.enabled = true;
    settings.folder_watch.input_dir = watched.to_string_lossy().into_owned();
    settings.folder_watch.export_txt = true;
    let with_watch = settings.clone();
    // The chosen model is not installed, so nothing can start yet.
    settings.default_backend = verbatim::models::AsrBackend::ParakeetOnnx;
    settings.default_model_id = "parakeet-tdt-0.6b-v3".into();
    store.save_settings(&settings).unwrap();
    // From a link, in an earlier session.
    let link = verbatim::spec::spec().url_import_dir().join(".tmplink1").join("talk.wav");
    tone(&link);
    let mut job = verbatim::storage::TranscriptionJobRecord::new("talk".into(), link.to_string_lossy().into(), &settings);
    job.status = JobStatus::Failed;
    store.upsert_job(&job).unwrap();
    drop(store);

    let source = |title: &str| jobs().iter().find(|j| j.title == title).map(|j| PathBuf::from(&j.source_path));
    let mut w = Window::open([1380.0, 840.0]);
    w.settle();
    tone(&watched.join("call.wav"));
    w.until("the watched file to be listed", || source("call").is_some());
    std::fs::rename(watched.join("call.wav"), watched.join("renamed.wav")).unwrap();
    w.until("the job to follow the file", || source("call") == Some(watched.join("renamed.wav")));
    drop(w);

    Storage::open().unwrap().save_settings(&with_watch).unwrap();
    let mut w = Window::open([1380.0, 840.0]);
    w.click("Projects");
    for title in ["talk", "call"] {
        let row = w.rect(title).center().y;
        let button = w.find("Retry").into_iter().min_by(|a, b| (a.center().y - row).abs().total_cmp(&(b.center().y - row).abs())).unwrap();
        click_at(&mut w, button.center());
        w.until(title, || jobs().iter().any(|j| j.title == title && j.status == JobStatus::Completed));
        w.settle();
        w.click("Projects");
    }
    // The audio is in the project now, so the download goes. The user's own file stays.
    w.until("the download to go", || !link.exists());
    assert!(watched.join("renamed.wav").exists());
    assert!(watched.join("renamed.txt").exists(), "a retried watched file still gets its exports");
    drop(w);
    for job in jobs().iter().filter(|j| j.status == JobStatus::Completed) {
        let file = PathBuf::from(job.project_path.as_ref().unwrap());
        assert!(!std::fs::read_to_string(&file).unwrap().contains(data.path().file_name().unwrap().to_str().unwrap()), "no folder names in the project");
        // Moved as a whole, it still has its audio.
        let elsewhere = data.path().join(format!("moved {}", job.title));
        std::fs::rename(file.parent().unwrap(), &elsewhere).unwrap();
        let audio = Project::load(&elsewhere.join(file.file_name().unwrap())).unwrap().resolve_audio_path("audio");
        assert!(audio.is_some_and(|a| a.is_file()), "{}", job.title);
    }
}

/// It is complete as far as its header says, so it fails right away and says why.
#[test]
fn a_playlist_in_the_watched_folder_fails_at_once_with_a_reason() {
    let (_g, data) = setup();
    let watched = data.path().join("watched");
    std::fs::create_dir(&watched).unwrap();
    let store = Storage::open().unwrap();
    let mut settings = store.load_settings();
    settings.folder_watch.enabled = true;
    settings.folder_watch.input_dir = watched.to_string_lossy().into_owned();
    store.save_settings(&settings).unwrap();
    let mut w = Window::open([1380.0, 840.0]);
    w.settle();
    // One of them only half copied.
    std::fs::write(watched.join("list.mp4"), "#EXTM3U\n#EXTINF:10,\nC:\\private\\a.wav\n").unwrap();
    std::fs::write(watched.join("half.mkv"), "ffconcat ver").unwrap();
    w.until("both to fail", || jobs().iter().filter(|j| j.status == JobStatus::Failed).count() == 2);
    for job in jobs() {
        assert!(job.error.as_deref().unwrap_or_default().contains("playlist or a text file"), "{:?}", job.error);
    }
}
