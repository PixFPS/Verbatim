//! Settings with damaged values, or from a newer version. Audio must never go to another company
//! because something couldn't be read.
use super::*;

/// A newer version adds a kind of provider without a model name. The other providers, and
/// which one is in use, belong to the user. Audio must not go to another company.
#[test]
fn one_unreadable_provider_does_not_reset_all_of_them() {
    let mut s = AppSettings::default();
    s.default_backend = AsrBackend::OpenAiApi;
    s.api_profiles = vec![
        ApiProfile { name: "Office server".into(), base_url: "http://127.0.0.1:9000/v1".into(), api_key: String::new(), model: "w".into() },
        ApiProfile { name: "New kind".into(), base_url: "https://example.com".into(), api_key: String::new(), model: "x".into() },
    ];
    s.active_api_profile = 0;
    let mut json = serde_json::to_value(&s).unwrap();
    json["api_profiles"][1].as_object_mut().unwrap().remove("model");
    let (back, _) = settings_from_json(&json.to_string());
    let active = &back.api_profiles[back.active_api_profile];
    assert_eq!(active.base_url, "http://127.0.0.1:9000/v1", "audio now goes to {}", active.name);
}

/// Someone's settings: a cloud engine with their own server in use.
fn own_server() -> serde_json::Value {
    let mut s = AppSettings::default();
    s.default_backend = AsrBackend::OpenAiApi;
    s.active_api_profile = 2; // The local server of the defaults.
    s.word_packs = vec!["games.json".into(), "names.json".into()];
    s.folder_watch.enabled = true;
    s.folder_watch.input_dir = r"D:\In".into();
    s.folder_watch.output_dir = r"D:\Out".into();
    serde_json::to_value(&s).unwrap()
}

fn store() -> (tempfile::TempDir, Storage) {
    let dir = tempfile::tempdir().unwrap();
    let store = Storage::open_at(&dir.path().join("v.sqlite")).unwrap();
    (dir, store)
}

fn put(store: &Storage, json: &serde_json::Value) {
    store.conn.execute("INSERT INTO kv VALUES ('settings', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![json.to_string()]).unwrap();
}

fn stored(store: &Storage) -> serde_json::Value {
    let raw: String = store.conn.query_row("SELECT value FROM kv WHERE key = 'settings'", [], |r| r.get(0)).unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn in_use(s: &AppSettings) -> Option<&str> {
    s.api_profiles.get(s.active_api_profile).map(|p| p.base_url.as_str())
}

#[test]
fn a_damaged_provider_in_use_is_replaced_by_none() {
    let damage: [fn(&mut serde_json::Value); 9] = [
        |j| { j["api_profiles"][2].as_object_mut().unwrap().remove("base_url"); },
        |j| j["api_profiles"][2]["model"] = 5.into(),
        |j| j["api_profiles"][2]["base_url"] = "http://127.0\u{FFFD}0.1:8000/v1".into(),
        |j| j["api_profiles"][2] = "gone".into(),
        |j| j["api_profiles"] = "gone".into(),
        |j| { j.as_object_mut().unwrap().remove("api_profiles"); },
        |j| j["active_api_profile"] = "2".into(),
        |j| j["active_api_profile"] = 7.into(),
        |j| { j.as_object_mut().unwrap().remove("active_api_profile"); },
    ];
    for (i, damage) in damage.iter().enumerate() {
        let (_dir, store) = store();
        let mut json = own_server();
        damage(&mut json);
        put(&store, &json);
        let mut s = store.load_settings();
        assert_eq!(in_use(&s), None, "case {i}");
        assert_eq!((s.default_backend, s.word_packs.len(), s.folder_watch.enabled), (AsrBackend::OpenAiApi, 2, true), "case {i}");
        // It stays that way until someone chooses.
        for _ in 0..2 {
            store.save_settings(&s).unwrap();
            s = store.load_settings();
            assert_eq!(in_use(&s), None, "case {i}, next start");
        }
    }
}

/// Providers before the one in use move up when a damaged one is set aside.
#[test]
fn a_damaged_provider_before_the_one_in_use_does_not_move_the_choice() {
    let (_dir, store) = store();
    let mut json = own_server();
    json["api_profiles"][0]["base_url"] = serde_json::Value::Null;
    put(&store, &json);
    let s = store.load_settings();
    assert_eq!((in_use(&s), s.api_profiles.len()), (Some("http://127.0.0.1:8000/v1"), 2));
    // The damaged one is kept, and comes back once a version can read it.
    store.save_settings(&s).unwrap();
    assert!(stored(&store).to_string().contains("OpenAI Whisper"));
    let s = store.load_settings();
    assert_eq!((in_use(&s), s.api_profiles.len()), (Some("http://127.0.0.1:8000/v1"), 2));
}

#[test]
fn a_bad_value_inside_a_setting_costs_only_itself() {
    let (_dir, store) = store();
    let mut json = own_server();
    json["folder_watch"]["export_srt"] = "yes".into();
    json["folder_watch"]["delete_after"] = 3.into();
    json["word_packs"][0] = 1.into();
    json["track_selections"] = serde_json::json!({"a": {"checked": [1], "mic": null}, "b": 4});
    json["check_for_updates"] = "no".into();
    put(&store, &json);
    let s = store.load_settings();
    assert_eq!((s.folder_watch.enabled, s.folder_watch.input_dir.as_str(), s.folder_watch.output_dir.as_str()), (true, r"D:\In", r"D:\Out"));
    assert!(!s.folder_watch.delete_after);
    assert_eq!(s.word_packs, ["names.json"]);
    assert_eq!(s.track_selections.keys().collect::<Vec<_>>(), ["a"]);
    assert!(!s.check_for_updates, "an answer that can't be read is not a yes");
    assert_eq!(in_use(&s), Some("http://127.0.0.1:8000/v1"));
}

/// Going back to a newer version must find its own settings again.
#[test]
fn what_a_newer_version_added_is_kept() {
    let (_dir, store) = store();
    let mut json = own_server();
    json["theme"] = "dark".into();
    json["folder_watch"]["recursive"] = true.into();
    json["api_profiles"][2]["region"] = "eu".into();
    json["api_profiles"][2]["api_key"] = "never stored".into();
    put(&store, &json);
    let mut s = store.load_settings();
    s.playback_speed = 1.5;
    s.api_profiles.remove(0);
    s.active_api_profile = 1;
    store.save_settings(&s).unwrap();
    let kept = stored(&store);
    assert_eq!((&kept["theme"], &kept["folder_watch"]["recursive"], &kept["api_profiles"][1]["region"]), (&"dark".into(), &true.into(), &"eu".into()));
    assert_eq!(kept["playback_speed"], 1.5);
    assert!(kept["api_profiles"][0].get("region").is_none() && !kept.to_string().contains("never stored"));
}
