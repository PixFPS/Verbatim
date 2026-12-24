//! A file that lands in the watched folder while the default model is
//! missing must not be forgotten.
mod common;
use verbatim::storage::Storage;
use verbatim::{egui, ui::VerbatimApp};

#[test]
fn a_watched_file_is_not_forgotten_without_a_model() {
    let data = tempfile::tempdir().unwrap();
    let watched = tempfile::tempdir().unwrap();
    std::env::set_var("VERBATIM_DATA_DIR", data.path());
    verbatim::spec::install(verbatim::VERBATIM);
    {
        let storage = Storage::open().unwrap();
        let mut settings = storage.load_settings();
        settings.folder_watch.enabled = true;
        settings.folder_watch.input_dir = watched.path().to_string_lossy().into_owned();
        storage.save_settings(&settings).unwrap();
    }
    let ctx = egui::Context::default();
    let app = VerbatimApp::headless(&ctx);
    let mut w = common::Window { ctx, app, size: egui::vec2(1500.0, 950.0) };
    w.settle();
    std::fs::write(watched.path().join("important.wav"), b"RIFF recording").unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !Storage::open().unwrap().load_jobs().iter().any(|j| j.title == "important") {
        let after: Vec<_> = w.texts().into_iter().filter(|t| t.contains("odel") || t.contains("important")).collect();
        assert!(std::time::Instant::now() < end, "no entry to retry; the window says {after:?}");
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}
