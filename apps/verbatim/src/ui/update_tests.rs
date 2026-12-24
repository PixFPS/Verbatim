//! When the in-app update may close the app. The "installer" is whoami.exe, which rejects the
//! options and exits.
use super::*;
use crate::url_import::url_import_tests::serve;

fn app() -> (Context, VerbatimApp) {
    let ctx = Context::default();
    let mut app = VerbatimApp::headless(&ctx);
    // Without the right hash nothing would be started, whatever else is wrong.
    app.update_hash = speech_core::models::download::sha256_of(&mut std::fs::File::open(harmless()).unwrap()).unwrap();
    (ctx, app)
}

fn harmless() -> PathBuf {
    PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\whoami.exe")
}

#[test]
#[ignore = "run alone, with VERBATIM_DATA_DIR set"]
fn an_update_installs_when_nothing_is_in_the_way() {
    let (ctx, mut app) = app();
    app.update_state = UpdateState::Ready(harmless());
    app.headless_frame(&ctx, Default::default());
    assert!(matches!(app.update_state, UpdateState::Installing));
}

/// The update waits for the link to finish, then closes the app before anyone can
/// choose settings for it, and the finished download is deleted.
#[test]
#[ignore = "run alone, with VERBATIM_DATA_DIR set"]
fn an_update_does_not_throw_away_a_finished_url_import() {
    let (ctx, mut app) = app();
    let (tx, rx) = std::sync::mpsc::channel();
    app.url_import_rx = Some(rx);
    app.update_state = UpdateState::Ready(harmless());
    app.headless_frame(&ctx, Default::default());
    assert!(matches!(app.update_state, UpdateState::Ready(_)), "waits while the link downloads");
    let base = serve("200 OK\r\nContent-Type: audio/mpeg".into(), vec![1; 5000]);
    let dir = tempfile::tempdir().unwrap();
    let download = crate::url_import::fetch(&format!("{base}/talk.mp3"), dir.path(), "").unwrap();
    let file = download.path.clone();
    tx.send(Ok(download)).unwrap();
    for _ in 0..3 {
        app.headless_frame(&ctx, Default::default());
    }
    let (waiting, installing) = (app.new_job_dialogs.len(), matches!(app.update_state, UpdateState::Installing));
    drop(app);
    assert!(!installing, "installing with {waiting} New Transcription dialog open; download still there after exit: {}", file.exists());
}

/// Closing after a failed save loses the edits; the updater does it by itself.
#[test]
#[ignore = "run alone, with VERBATIM_DATA_DIR set"]
fn an_update_waits_when_the_open_project_cannot_be_saved() {
    let (ctx, mut app) = app();
    let dir = tempfile::tempdir().unwrap();
    // A folder in the file's place stands in for a full disk or a missing drive.
    let path = dir.path().join("call.verbatim.json");
    std::fs::create_dir(&path).unwrap();
    let mut project = Project::new_empty("call".into());
    project.path = Some(path.clone());
    app.workbench.project = Some(project);
    assert!(!app.workbench.save_before_leaving(), "the save fails");
    app.update_state = UpdateState::Ready(harmless());
    app.headless_frame(&ctx, Default::default());
    assert!(!matches!(app.update_state, UpdateState::Installing), "installing while: {}", app.workbench.save_status);

    // It says why, and goes on once saving works again.
    let (why, _) = app.update_waits.clone().unwrap();
    assert!(why.contains("your changes aren't saved"), "{why}");
    std::fs::remove_dir(&path).unwrap();
    app.update_waits.as_mut().unwrap().1 = std::time::Instant::now();
    app.headless_frame(&ctx, Default::default());
    assert!(matches!(app.update_state, UpdateState::Installing));
    assert!(path.is_file());
}

/// A download stays for Retry, and goes once no job needs it.
#[test]
#[ignore = "run alone, with VERBATIM_DATA_DIR set"]
fn a_downloaded_file_goes_with_the_last_job_that_needs_it() {
    let (_ctx, mut app) = app();
    let folder = spec().url_import_dir().join(".tmpabc");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("talk.mp3");
    std::fs::write(&file, "audio").unwrap();
    for (id, status) in [("failed", JobStatus::Failed), ("again", JobStatus::Canceled)] {
        let mut job = TranscriptionJobRecord::new("talk".into(), file.to_string_lossy().into(), &app.settings);
        (job.id, job.status) = (id.into(), status);
        app.jobs.push(job);
    }
    app.remove_job("failed");
    assert!(file.exists(), "the other job can still be retried");
    app.remove_job("again");
    assert!(!folder.exists());
}

/// Closed from the taskbar while minimized, the app only gets `logic`, never `ui`.
#[test]
#[ignore = "run alone, with VERBATIM_DATA_DIR set"]
fn a_minimized_window_does_not_close_over_unsaved_changes() {
    let (ctx, mut app) = app();
    let mut close = egui::RawInput::default();
    close.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    let canceled = |app: &mut VerbatimApp| {
        let mut frame = eframe::Frame::_new_kittest();
        let output = ctx.run_logic(&close, |ctx| eframe::App::logic(app, ctx, &mut frame));
        output.viewport_commands.get(&egui::ViewportId::ROOT).is_some_and(|c| c.contains(&egui::ViewportCommand::CancelClose))
    };
    assert!(!canceled(&mut app), "nothing to lose");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    std::fs::create_dir(&path).unwrap();
    let mut project = Project::new_empty("call".into());
    project.path = Some(path);
    app.workbench.project = Some(project);
    assert!(!app.workbench.save_before_leaving(), "the save fails");
    assert!(canceled(&mut app));
}
