//! Odd values in the settings must not stop the app.
mod common;
use verbatim::storage::Storage;
use verbatim::{egui, ui::VerbatimApp};

#[test]
fn odd_values_open_every_page() {
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("VERBATIM_DATA_DIR", dir.path());
    verbatim::spec::install(verbatim::VERBATIM);
    for round in 0..4 {
        let store = Storage::open().unwrap();
        let mut s = store.load_settings();
        s.default_backend = verbatim::models::AsrBackend::OpenAiApi;
        s.check_for_updates = false;
        s.cpu_threads = [0, usize::MAX, 1, 7][round];
        s.playback_speed = [0.0, 1e30, -3.0, f32::MIN_POSITIVE][round];
        s.active_api_profile = [99, 1, 2, usize::MAX][round];
        if round == 2 { s.api_profiles.clear(); }
        if round == 3 { for p in &mut s.api_profiles { p.name = "Very long provider name ".repeat(40); p.base_url = "https://example.com/".repeat(80); } }
        s.default_model_id = ["", "../../x", "no-such-model", "\u{202e}abc"][round].into();
        s.default_language = ["", "xx", "auto", "klingon"][round].into();
        s.word_packs = vec!["..\\..\\x".into(), "gone".into(), String::new()];
        s.folder_watch.enabled = true;
        s.folder_watch.input_dir = ["", dir.path().join("no\\such").to_str().unwrap(), "\0", "\\\\?\\"][round].into();
        s.last_project_path = Some(dir.path().join("gone.verbatim.json").display().to_string());
        store.save_settings(&s).unwrap();
        drop(store);
        let ctx = egui::Context::default();
        let app = VerbatimApp::headless(&ctx);
        let mut w = common::Window { ctx, app, size: egui::vec2(1380.0, 840.0) };
        w.settle();
        for page in ["Record", "New Project", "Projects", "Review", "Export", "Word Packs", "Models", "Settings"] { w.click(page); w.settle(); }
        drop(w);
        let back = Storage::open().unwrap().load_settings();
        println!("round {round}: threads {} speed {} active {} of {}", back.cpu_threads, back.playback_speed, back.active_api_profile, back.api_profiles.len());
    }
}
