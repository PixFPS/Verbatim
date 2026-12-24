//! What must hold whichever egui version draws the window: files handed over reach a
//! minimized window, Ctrl+Q does nothing, and a page nobody touches is not redrawn all the time.

mod common;

use common::Window;
use std::time::Duration;
use verbatim::egui::{self, vec2, Event, Key, Modifiers, ViewportCommand, ViewportId};
use verbatim::project::{Project, TranscriptRow};
use verbatim::ui::{ActiveTab, VerbatimApp};
use verbatim::{eframe, VERBATIM};

fn frame(w: &mut Window, events: Vec<Event>) -> egui::ViewportOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, w.size)),
        events,
        ..Default::default()
    };
    w.app.headless_frame(&w.ctx, input).viewport_output.remove(&ViewportId::ROOT).unwrap()
}

#[test]
fn minimized_idle_and_ctrl_q() {
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var(VERBATIM.data_dir_env, dir.path());
    verbatim::spec::install(VERBATIM);
    let mut project = Project::new_empty("Call".into());
    project.names = vec!["Ann".into()].into();
    project.rows = vec![TranscriptRow {
        start: 0.0, end: 1.0, text: "hello".into(), speaker: 0,
        source: "audio".into(), needs_review: false, words: vec![],
    }];
    let file = dir.path().join("call.verbatim.json");
    project.path = Some(file.clone());
    project.save().unwrap();

    let ctx = egui::Context::default();
    let app = VerbatimApp::headless(&ctx);
    let mut w = Window { ctx, app, size: vec2(1380.0, 840.0) };
    w.settle();
    assert_eq!(w.app.tab(), ActiveTab::AddAudio);

    // Minimized: egui draws nothing and only calls `logic`.
    std::fs::write(dir.path().join("open-request.txt"), format!("{}\n", file.display())).unwrap();
    std::thread::sleep(Duration::from_millis(550));
    eframe::App::logic(&mut w.app, &w.ctx, &mut eframe::Frame::_new_kittest());
    assert_eq!(w.app.tab(), ActiveTab::Review, "a file handed over is opened while minimized");

    let ctrl_q = |pressed| Event::Key { key: Key::Q, physical_key: None, pressed, repeat: false, modifiers: Modifiers::COMMAND };
    for event in [ctrl_q(true), ctrl_q(false)] {
        let out = frame(&mut w, vec![event]);
        assert!(!out.commands.contains(&ViewportCommand::Close), "Ctrl+Q must not close the window");
    }

    for page in ["Record", "New Project", "Projects", "Review", "Export", "Word Packs", "Models", "Settings"] {
        w.click(page);
        // Animations, column widths and tooltips settle.
        for _ in 0..90 {
            frame(&mut w, vec![]);
        }
        // Files handed over by a second copy are looked for twice a second, so the wait runs from
        // 500 ms down to 0 and starts over. A page that never rests would always ask for 0.
        let rests = (0..10).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            frame(&mut w, vec![]).repaint_delay >= Duration::from_millis(100)
        });
        assert!(rests, "{page} is redrawn all the time");
    }
}
