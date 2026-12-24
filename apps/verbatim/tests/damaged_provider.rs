//! The cloud provider in use can't be read: nothing takes its place, and the app asks.
mod common;
use verbatim::storage::Storage;
use verbatim::{egui, ui::VerbatimApp};

#[test]
fn a_damaged_provider_is_shown_and_another_is_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("VERBATIM_DATA_DIR", dir.path());
    verbatim::spec::install(verbatim::VERBATIM);
    {
        let store = Storage::open().unwrap();
        let mut s = store.load_settings();
        s.default_backend = verbatim::models::AsrBackend::OpenAiApi;
        s.active_api_profile = 2;
        s.api_profiles[2].name = "Office server".into();
        store.save_settings(&s).unwrap();
        let mut json = serde_json::to_value(&s).unwrap();
        json["api_profiles"][2]["model"] = 5.into();
        let db = rusqlite::Connection::open(Storage::db_path()).unwrap();
        db.execute("UPDATE kv SET value = ?1 WHERE key = 'settings'", [json.to_string()]).unwrap();
    }
    let ctx = egui::Context::default();
    let app = VerbatimApp::headless(&ctx);
    let mut w = common::Window { ctx, app, size: egui::vec2(1380.0, 1400.0) };
    let shown = |w: &mut common::Window, part: &str| w.texts().iter().any(|t| t.contains(part));
    assert!(shown(&mut w, "No API profile is chosen"), "{:?}", w.texts());
    w.click("Settings");
    assert!(shown(&mut w, "“Office server” could not be read"), "{:?}", w.texts());
    // Choosing one is all it takes, and the damaged one goes when asked to.
    w.click("Choose a profile");
    w.click("Groq Whisper Turbo");
    w.click("Remove");
    assert!(!shown(&mut w, "Office server") && !shown(&mut w, "Choose a profile"));
    let s = Storage::open().unwrap().load_settings();
    assert_eq!(s.api_profiles[s.active_api_profile].name, "Groq Whisper Turbo");
}
