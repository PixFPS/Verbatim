//! Unfinished recordings through the real app layout, without a window or audio device:
//! offered on the Record page, recovered into a normal project, and only then removed.
//! One test function, because a process runs one app.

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
use verbatim::{theme, AppSpec, VERBATIM};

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
        texts.iter().find(|(t, _)| t == wanted).unwrap_or_else(|| panic!("{wanted} is not shown: {texts:?}")).1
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
        let end = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(Instant::now() < end, "timed out: {what}");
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

#[test]
fn unfinished_recordings_are_offered_recovered_and_then_removed() {
    let data = tempfile::tempdir().unwrap();
    std::env::set_var("RECOVERY_TEST_DATA_DIR", data.path());
    verbatim::spec::install(AppSpec {
        name: "Studio", data_dirs: ("io", "studio-recovery-test", "Studio"),
        data_dir_env: "RECOVERY_TEST_DATA_DIR", instance_name: "Studio.RecoveryTest", update_feed: None, ..VERBATIM
    });
    assert_eq!(recordings_dir(), data.path().join("recordings"));
    let broken = Arc::new(AtomicBool::new(true));
    {
        // An API profile needs no model, so first-run setup stays out of the way.
        let store = Storage::open().unwrap();
        let mut settings = store.load_settings();
        settings.default_backend = verbatim::models::AsrBackend::OpenAiApi;
        settings.use_vad_by_default = false;
        settings.diarize_by_default = false;
        settings.api_profiles.truncate(1);
        settings.api_profiles[0].base_url = mock_api(broken.clone());
        settings.api_profiles[0].model = "whisper-1".into();
        settings.active_api_profile = 0;
        store.save_settings(&settings).unwrap();
    }

    // The controls sit in the same place with nothing, one or many recordings to offer,
    // and the list never covers them, also in the smallest window.
    for size in [[1380.0, 840.0], [936.0, 760.0], [936.0, 720.0], [1380.0, 700.0], [936.0, 600.0]] {
        let (mut start, mut right) = (None, None);
        for count in [0usize, 1, 5] {
            let _ = std::fs::remove_dir_all(recordings_dir());
            for i in 0..count {
                unfinished(&format!("Layout {i}"), 1);
            }
            let mut w = Window::open(size);
            w.click("Record");
            assert_eq!(*start.get_or_insert(w.rect("● Start Recording")), w.rect("● Start Recording"), "{size:?} {count}");
            if count == 0 {
                assert!(w.find("Unfinished Recordings").is_empty() && w.find("Show Unfinished").is_empty());
            }
            if count > 0 {
                if size[1] < 710.0 {
                    w.click("Show Unfinished");
                    for _ in 0..30 {
                        w.frame(vec![]);
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                let heading = w.rect("Unfinished Recordings");
                let preview = w.settle().into_iter().filter_map(|s| match s {
                    egui::Shape::Rect(r) if r.fill == theme::SURFACE_SUNKEN && r.rect.left() > 230.0 && r.rect.width() > 100.0 => Some(r.rect),
                    _ => None,
                }).map(|r| r.bottom()).fold(0.0, f32::max);
                let recover = w.rect("Recover");
                println!("{size:?} {count}: preview ends {preview}, heading {heading:?}, first button {recover:?}");
                assert!(preview > 100.0 && preview <= heading.top(), "{size:?}: {preview} over {heading:?}");
                assert!(recover.bottom() < size[1] - 30.0 && recover.right() > size[0] - 100.0);
                assert_eq!(*right.get_or_insert(recover.right()), recover.right());
            }
        }
    }

    std::fs::remove_dir_all(recordings_dir()).unwrap();
    let dir = unfinished("Team call", 3);
    let whole = std::fs::read(audio_path(&dir)).unwrap();
    std::fs::write(audio_path(&dir), &whole[..whole.len() - 8001]).unwrap(); // Cut mid-sample.
    let mut w = Window::open([1380.0, 840.0]);
    let texts = w.texts();
    assert!(texts.iter().any(|(t, _)| t == "A recording was not transcribed. You can recover it in Record."), "{texts:?}");
    w.click("Record");
    let texts = w.texts();
    assert!(texts.iter().any(|(t, _)| t == "Team call"));
    assert!(texts.iter().any(|(t, _)| t.starts_with("00:00:02  ·  Started ")), "{texts:?}");
    assert!(!texts.iter().any(|(t, _)| t.contains('—') || t.contains("Verbatim")), "{texts:?}");

    // The API is down: the job fails, and the recording must survive that.
    w.click("Recover");
    w.until("the job to fail", || jobs().iter().any(|j| j.status == JobStatus::Failed));
    let failed = jobs().remove(0);
    assert_eq!(failed.title, "Team call");
    assert!(Path::new(&failed.source_path).is_file());
    assert!(audio_path(&dir).is_file());
    // Retry covers it now, so the Record page doesn't offer a second way.
    w.click("Record");
    assert!(w.find("Recover").is_empty());

    // After a restart it is offered again, and a retry of the old job cleans it up.
    drop(w);
    assert_eq!(find_unfinished(&recordings_dir()).len(), 1);
    let mut w = Window::open([1380.0, 840.0]);
    w.click("Record");
    assert_eq!(w.find("Recover").len(), 1);
    broken.store(false, Ordering::Relaxed);
    w.click("Projects");
    w.click("Retry");
    w.until("the job to finish", || jobs().iter().any(|j| j.status == JobStatus::Completed));
    w.until("the recording to be removed", || !dir.exists());
    let done = jobs().into_iter().find(|j| j.status == JobStatus::Completed).unwrap();
    let project = Project::load(Path::new(done.project_path.as_ref().unwrap())).unwrap();
    assert_eq!(project.rows[0].text, "hello there");
    let audio = project.resolve_audio_path("audio").unwrap();
    assert_eq!(hound::WavReader::open(audio).unwrap().duration(), 48_000 - 4_001);

    // Recover straight to a finished project.
    let dir = unfinished("Second call", 2);
    w.click("Record");
    w.until("the new recording to be noticed", {
        let start = Instant::now();
        move || start.elapsed() > Duration::from_millis(3300)
    });
    w.click("Recover");
    w.until("the second project", || jobs().iter().any(|j| j.title == "Second call" && j.status == JobStatus::Completed));
    w.until("the second recording to be removed", || !dir.exists());

    // Finished, but the app closed before cleaning up: done at the next start.
    let done = jobs().into_iter().find(|j| j.title == "Second call").unwrap();
    let samples = Arc::new(parking_lot::Mutex::new(vec![0.1; 32_000]));
    let file = RecordingWriter::start(&recordings_dir(), "Second call", samples).finish();
    file.set_job_source(&done.source_path).unwrap();
    let dir = file.dir.clone();
    drop(file);
    let _w = Window::open([1380.0, 840.0]);
    assert!(!dir.exists());
}
