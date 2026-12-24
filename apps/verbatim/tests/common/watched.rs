//! The whole app with a watched folder, against a stand-in API that says which recording it got.
#![allow(dead_code)]
use super::common;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use verbatim::project::Project;
use verbatim::storage::{Storage, TranscriptionJobRecord};
use verbatim::worker::recording::Recording;
use verbatim::worker::watch::WATCHERS;
use verbatim::{egui, ui::VerbatimApp};

pub struct Api { pub url: String, pub hold: Arc<AtomicBool>, pub seen: Arc<Mutex<Vec<String>>> }

pub fn api() -> Api {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", server.local_addr().unwrap());
    let (hold, seen) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())));
    let (h, s) = (hold.clone(), seen.clone());
    std::thread::spawn(move || for mut c in server.incoming().flatten() {
        let (mut all, mut buf) = (Vec::new(), vec![0u8; 65536]);
        loop {
            let n = c.read(&mut buf).unwrap_or(0);
            all.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&all[..all.len().min(4096)]).to_lowercase();
            let head = all.windows(4).position(|w| w == b"\r\n\r\n");
            let len = text.split("content-length: ").nth(1).and_then(|t| t.split("\r\n").next()?.parse::<usize>().ok());
            if n == 0 || matches!((head, len), (Some(h), Some(l)) if all.len() >= h + 4 + l) { break; }
        }
        s.lock().unwrap().push(String::from_utf8_lossy(&all[..all.len().min(3000)]).into_owned());
        while h.load(Ordering::SeqCst) { std::thread::sleep(Duration::from_millis(20)); }
        // The recordings hold one number all the way.
        let sound = all.windows(4).position(|w| w == b"RIFF").and_then(|at| all.get(at + 8044..at + 8046));
        let n = sound.map_or(0, |b| (f32::from(i16::from_le_bytes([b[0], b[1]])) / 100.0).round() as i32);
        let body = format!(r#"{{"text":"recording {n}","language":"en"}}"#);
        let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    });
    Api { url, hold, seen }
}

pub fn setup(api: &Api, watched: &Path) -> (std::sync::MutexGuard<'static, ()>, tempfile::TempDir) {
    static ONE: Mutex<()> = Mutex::new(());
    let guard = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let data = tempfile::tempdir().unwrap();
    std::env::set_var("VERBATIM_DATA_DIR", data.path());
    verbatim::spec::install(verbatim::VERBATIM);
    let store = Storage::open().unwrap();
    let mut s = store.load_settings();
    s.default_backend = verbatim::models::AsrBackend::OpenAiApi;
    s.use_vad_by_default = false;
    s.diarize_by_default = false;
    s.api_profiles.truncate(1);
    s.api_profiles[0].base_url = api.url.clone();
    s.api_profiles[0].model = "whisper-1".into();
    s.active_api_profile = 0;
    s.folder_watch.enabled = true;
    s.folder_watch.input_dir = watched.to_string_lossy().into_owned();
    store.save_settings(&s).unwrap();
    (guard, data)
}

pub fn open() -> common::Window {
    let written = || std::fs::metadata(memory_file()).and_then(|m| m.modified()).ok();
    let before = written();
    let ctx = egui::Context::default();
    let app = VerbatimApp::headless(&ctx);
    let mut w = common::Window { ctx, app, size: egui::vec2(1380.0, 840.0) };
    w.settle();
    // What was there is known once the first look is saved. On a busy PC that takes a while.
    if Path::new(&Storage::open().unwrap().load_settings().folder_watch.input_dir).is_dir() {
        until(&mut w, 60, "the first look", || written() != before && memory().is_some_and(|m| m["before"].is_null()));
    }
    w
}

fn memory_file() -> std::path::PathBuf { Storage::db_path().with_file_name("folder-watch.json") }

/// What the watcher has saved for the next start.
pub fn memory() -> Option<serde_json::Value> {
    serde_json::from_slice(&std::fs::read(memory_file()).ok()?).ok()
}

/// Whether the watcher has seen the file as it is now, so that a restart knows about it.
pub fn is_noticed(path: &Path) -> bool {
    let Some(file) = memory().and_then(|m| m["files"].get(path.file_name()?.to_str()?).cloned()) else { return false };
    let known = serde_json::from_value::<Option<Recording>>(file["known"].clone()).unwrap();
    file["waiting"] == true || known.zip(std::fs::metadata(path).ok()).is_some_and(|(k, m)| k.untouched(&Recording::listed(&m)))
}

/// A recording that the API hears as "recording `n`".
pub fn wav(path: &Path, secs: usize, n: i16) {
    std::fs::write(path, wav_bytes(secs, n)).unwrap();
}

pub fn wav_bytes(secs: usize, n: i16) -> Vec<u8> {
    let spec = hound::WavSpec { channels: 1, sample_rate: 16_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut bytes = std::io::Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(&mut bytes, spec).unwrap();
    for _ in 0..secs * 16_000 { w.write_sample(n * 100).unwrap(); }
    w.finalize().unwrap();
    bytes.into_inner()
}

/// Closes the app as its window does. Its process would end now, so nothing goes on watching.
pub fn close(mut w: common::Window) {
    verbatim::eframe::App::on_exit(&mut w.app, None);
    drop(w);
    let end = Instant::now() + Duration::from_secs(60);
    while WATCHERS.load(Ordering::SeqCst) > 0 {
        assert!(Instant::now() < end, "the watcher never ended");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What was heard for a finished job.
pub fn text(job: &TranscriptionJobRecord) -> String {
    let project = Project::load(Path::new(job.project_path.as_ref().unwrap())).unwrap();
    project.rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>().join(" ")
}

pub fn jobs() -> Vec<TranscriptionJobRecord> { Storage::open().unwrap().load_jobs() }

pub fn until(w: &mut common::Window, secs: u64, what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !done() {
        assert!(Instant::now() < end, "timed out: {what}; jobs {:?}", jobs().iter().map(|j| (j.title.clone(), j.source_path.clone(), j.status)).collect::<Vec<_>>());
        w.frame(vec![]);
        std::thread::sleep(Duration::from_millis(30));
    }
}

pub fn until_shown(w: &mut common::Window, line: &str) {
    let end = Instant::now() + Duration::from_secs(60);
    while !w.shows(line) {
        assert!(Instant::now() < end, "never shown: {line}; {:?}", w.texts());
        wait(w, 0.1);
    }
    // It takes no click in its first moment, in case the click was meant for what it covers.
    // Every frame here counts as a sixtieth of a second.
    for _ in 0..30 { w.frame(vec![]); }
}

pub fn wait(w: &mut common::Window, secs: f32) {
    let end = Instant::now() + Duration::from_secs_f32(secs);
    while Instant::now() < end { w.frame(vec![]); std::thread::sleep(Duration::from_millis(30)); }
}

