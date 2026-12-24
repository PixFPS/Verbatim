//! Second test round: recording and closing, in the app without a window.
use super::*;

/// The title is made when the app opens, not when a recording starts.
#[test]
fn a_recording_started_later_gets_the_time_it_started() {
    let ctx = Context::default();
    install_fonts_and_theme(&ctx);
    // An app that was opened in the morning of another day.
    let mut view = RecorderViewState { devices: vec![], title: "Recording · 02 Jan 2020 08-00".into(), ..Default::default() };
    let mut recorder = LiveRecorder::new();
    let settings = AppSettings::default();
    let mut started = false;
    let mut at = egui::Pos2::ZERO;
    for step in 0..7 {
        let button = |pressed| egui::Event::PointerButton { pos: at, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
        let events = match step { 4 => vec![egui::Event::PointerMoved(at)], 5 => vec![button(true)], 6 => vec![button(false)], _ => vec![] };
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 900.0))), events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            started |= matches!(view.show(ui, &settings, &mut recorder, false), RecorderAction::StartRecording);
        });
        out.textures_delta.clear();
        for s in &out.shapes {
            if let egui::Shape::Text(t) = &s.shape {
                if t.galley.text() == "● Start Recording" { at = t.pos + t.galley.size() / 2.0; }
            }
        }
    }
    assert!(started);
    assert!(!recorder.title().contains("2020"), "the new recording is called {:?}", recorder.title());
}

/// "Save a Copy" while a recording runs that can't be saved. The disk works again by the time
/// it stops, so nothing is only in memory any more.
#[test]
fn save_a_copy_of_a_running_recording_writes_the_file_or_says_no() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), vec2(1200.0, 800.0), 1.0, ActiveTab::Record, false);
    let dest = dir.path().join("copy.wav");
    let said = std::rc::Rc::new(std::cell::Cell::new(None));
    let heard = said.clone();
    s.app.save_copy(&Unsaved::Running { why: "The disk is full.".into() }, dest.clone(), move |_, result| heard.set(Some(result)));
    s.app.finish_behind(std::time::Duration::from_secs(60));
    let said = said.take().expect("the app says nothing");
    assert!(said.is_err() || dest.is_file(), "the app reports that the copy was saved, and there is no file");
}

/// A `.json` project of the sibling app whose lines were all deleted.
#[test]
fn an_older_compact_project_without_lines_opens_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.json");
    std::fs::write(&path, r#"{"title":"Call","expected":1,"names":["Ann"],"rows":[[0.0,1.0,"hello",0,"discord",false]]}"#).unwrap();
    let mut wb = WorkbenchState::default();
    wb.load_project(Project::load(&path).unwrap(), &mut AudioPlayer::silent());
    wb.editing_row = Some((0, String::new()));
    wb.commit_edit();
    assert!(wb.save_ok, "{}", wb.save_status);
    let again = Project::load(&path);
    assert!(again.is_ok(), "{:#}\n{}", again.unwrap_err(), std::fs::read_to_string(&path).unwrap());
}

/// Files as older versions wrote them, opened, changed, saved and opened again.
#[test]
fn projects_of_older_versions_open_save_and_open_again() {
    let dir = tempfile::tempdir().unwrap();
    let line = r#"{"start":0.0,"end":1.5,"text":"hello","speaker":0,"source":"audio","needs_review":true,"words":[{"start":0.0,"end":1.5,"text":"hello","probability":0.5}]}"#;
    let full = dir.path().join("elsewhere").join("audio.wav").to_string_lossy().replace('\\', "\\\\");
    let texts = [
        ("plain.verbatim.json", format!(r#"{{"title":"A","expected_speakers":2,"names":["Ann",""],"rows":[{line}],"model_name":"m","language":"en","duration_secs":2.0,"audio_sources":{{"audio":"{full}"}}}}"#)),
        ("bom.verbatim.json", format!("\u{FEFF}{{\"title\":\"A\",\"expected_speakers\":1,\"names\":[],\"rows\":[{line}],\"model_name\":null,\"language\":null,\"duration_secs\":null,\"audio_sources\":{{}}}}")),
        ("extra.verbatim.json", format!(r#"{{"title":"A","expected_speakers":1,"names":["Ann"],"rows":[{line}],"model_name":null,"language":null,"duration_secs":null,"audio_sources":{{}},"later":{{"x":1}}}}"#)),
        ("a.vdesk", r#"{"title":"A","expected":1,"names":["Ann"],"rows":[[0,1.5,"hello",0,"discord",false],[1.5,3,"there",1,"mic",true]]}"#.into()),
        ("empty.vdesk", r#"{"title":"A","expected":1,"names":["Ann"],"rows":[]}"#.into()),
    ];
    for (name, text) in texts {
        let path = dir.path().join(name);
        std::fs::write(&path, &text).unwrap();
        let mut wb = WorkbenchState::default();
        wb.load_project(Project::load(&path).unwrap_or_else(|e| panic!("{name}: {e:#}")), &mut AudioPlayer::silent());
        assert!(wb.save_before_leaving(), "{name}");
        assert_eq!(std::fs::read(&path).unwrap(), text.as_bytes(), "{name} was rewritten without a change");
        let lines = wb.project.as_ref().unwrap().rows.len();
        wb.project.as_mut().unwrap().names[0] = "New".into();
        if lines > 0 { wb.apply_row_changes(&[0], None, Some("changed".into()), false); }
        assert!(wb.save_project(), "{name}: {}", wb.save_status);
        let again = Project::load(&path).unwrap_or_else(|e| panic!("{name} again: {e:#}"));
        assert_eq!((again.rows.len(), again.names[0].as_str()), (lines, "New"), "{name}");
        assert!(again.rows == wb.project.as_ref().unwrap().rows, "{name}");
        assert_eq!(std::fs::read(crate::project::backup_path(&path)).unwrap(), text.as_bytes(), "{name}: the backup is the old file");
    }
}

/// The same file in two windows, each with changes: neither loses its own.
#[test]
fn the_same_project_open_twice_keeps_both_sets_of_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bread.verbatim.json");
    example_project(dir.path()).save_to(&path).unwrap();
    let open = || { let mut wb = WorkbenchState::default(); wb.load_project(Project::load(&path).unwrap(), &mut AudioPlayer::silent()); wb };
    let (mut a, mut b) = (open(), open());
    for round in 0..6 {
        a.apply_row_changes(&[round], None, Some(format!("a{round}")), false);
        b.apply_row_changes(&[round + 10], None, Some(format!("b{round}")), false);
    }
    let texts = |wb: &WorkbenchState| Project::load(wb.project.as_ref().unwrap().path.as_ref().unwrap()).unwrap().rows.iter().map(|r| r.text.clone()).collect::<Vec<_>>();
    for round in 0..6 {
        assert_eq!(texts(&a)[round], format!("a{round}"));
        assert_eq!(texts(&b)[round + 10], format!("b{round}"));
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".verbatim.json")).count(), 1);
}
