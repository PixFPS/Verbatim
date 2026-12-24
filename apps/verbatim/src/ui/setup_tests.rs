//! Setup, with components that arrive while it runs.
use super::*;

/// FFmpeg was installed from Models while setup was busy with the model before it.
#[test]
#[ignore = "run alone, with VERBATIM_DATA_DIR set to an empty folder"]
fn setup_does_not_download_ffmpeg_a_second_time() {
    let ctx = Context::default();
    let mut app = VerbatimApp::headless(&ctx);
    let (tx, sent) = crossbeam_channel::unbounded();
    let (events, rx) = crossbeam_channel::unbounded();
    app.worker.cmd_tx = tx; // Nothing is really downloaded.
    app.worker.evt_rx = rx;
    app.start_setup(true);
    let first = app.setup.queue.front().unwrap().clone();
    app.setup.queue.retain(|m| m.id == first.id || m.id == crate::models::FFMPEG_ID);
    assert_eq!(app.setup.queue[1].id, crate::models::FFMPEG_ID);
    let ffmpeg = app.setup.queue[1].clone();
    let dir = speech_core::models::models_dir().join(ffmpeg.archive_extract_dir.unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    for f in ffmpeg.archive_files { std::fs::write(dir.join(f), vec![1; 5000]).unwrap(); }
    assert!(crate::models::is_model_installed(&ffmpeg), "control");
    while sent.try_recv().is_ok() {}
    events.send(WorkerEvent::DownloadFinished { model_id: first.id.into() }).unwrap();
    app.headless_frame(&ctx, Default::default());
    let again: Vec<_> = sent.try_iter().filter(|c| matches!(c, WorkerCommand::DownloadModel { model_id } if model_id == crate::models::FFMPEG_ID)).collect();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(again.is_empty(), "FFmpeg is there, and is downloaded again ({} MB)", ffmpeg.size_mb);
}
