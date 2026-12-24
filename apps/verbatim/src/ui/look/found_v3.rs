//! Third test round: the second half of the app, in the app without a window.
use super::*;
use crate::models::gpu_pack::NvidiaGpu;

/// Tall enough that nothing has to be scrolled.
fn page(dir: &std::path::Path, tab: ActiveTab) -> Session {
    let mut s = session(dir, vec2(1380.0, 2200.0), 1.0, tab, false);
    s.settle();
    s
}

/// The driver answers some hundred milliseconds after the start, when Models can be open already.
#[test]
fn a_graphics_card_that_is_found_late_moves_nothing_on_models() {
    let mut found = Vec::new();
    for (what, gpu) in [
        ("a card that fits", Some(NvidiaGpu { name: "NVIDIA Example 5000".into(), driver_cuda: 13000, compute: (12, 0) })),
        ("an old card", Some(NvidiaGpu { name: "NVIDIA Example 900".into(), driver_cuda: 13000, compute: (5, 2) })),
        ("no card", None),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = page(dir.path(), ActiveTab::Models);
        // Asked before, so that no question covers the page.
        s.app.settings.nvidia_pack_choice = Some(false);
        let (tx, rx) = std::sync::mpsc::channel();
        s.app.nvidia_rx = Some(rx);
        s.settle();
        let titles = |s: &Session| ["RECOMMENDED", "TRANSCRIPTION", "ADD-ONS"].map(|t| s.find(t).y);
        let before = titles(&s);
        let moved = s.moved(|_| tx.send(gpu).unwrap());
        let after = titles(&s);
        if !moved.is_empty() || before != after {
            found.push(format!("{what}: headings from {before:?} to {after:?}"));
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

/// A folder that isn't there is noticed after the page is drawn. Every letter typed also starts
/// the watch again, so the line comes and goes under the hands of whoever types.
#[test]
fn a_late_word_about_the_watched_folder_does_not_move_the_boxes() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = page(dir.path(), ActiveTab::Settings);
    s.app.settings.folder_watch.enabled = true;
    s.settle();
    let moved = s.moved(|s| s.app.watch_problem = Some("Can't reach C:\\Example\\Incoming. Watching continues as soon as it is back.".into()));
    assert!(moved.is_empty(), "{moved:#?}");
}

/// The box is typed in while the text above it comes and goes.
#[test]
fn typing_the_path_of_ffmpeg_does_not_move_its_box() {
    if crate::audio::find_ffmpeg("").is_some() {
        eprintln!("skipped: an FFmpeg is installed, so the text is never there");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("ffmpeg.exe");
    std::fs::write(&exe, "").unwrap();
    let mut s = page(dir.path(), ActiveTab::Settings);
    let moved = s.moved(|s| s.app.settings.ffmpeg_override = exe.display().to_string());
    assert!(moved.is_empty(), "{moved:#?}");
}

/// Windows can't start an empty file, and the app knows, but only says so once something fails.
#[test]
fn a_damaged_ffmpeg_is_not_called_detected() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("ffmpeg.exe");
    std::fs::write(&exe, "<html>404 Not Found</html>").unwrap();
    let mut s = page(dir.path(), ActiveTab::Settings);
    s.app.settings.ffmpeg_override = exe.display().to_string();
    s.settle();
    assert!(crate::audio::find_ffmpeg(&exe.display().to_string()).is_some_and(|p| speech_core::program::check(&p, "").is_err()));
    assert!(s.all("FFmpeg Detected").is_empty(), "a web page saved as ffmpeg.exe gets the green badge");
}

/// FFmpeg is put in place, or deleted, while the app runs. The path in the box stays the same.
#[test]
fn settings_notice_an_ffmpeg_that_was_deleted() {
    if crate::audio::find_ffmpeg("").is_some() {
        eprintln!("skipped: another FFmpeg is installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("ffmpeg.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    let mut s = page(dir.path(), ActiveTab::Settings);
    s.app.settings.ffmpeg_override = exe.display().to_string();
    s.settle();
    assert_eq!(s.all("FFmpeg Detected").len(), 1);
    std::fs::remove_file(&exe).unwrap();
    s.app.tab = ActiveTab::Models;
    s.settle();
    s.app.tab = ActiveTab::Settings;
    s.settle();
    assert!(s.all("FFmpeg Detected").is_empty(), "it is gone, and the page was opened again");
}

/// One line by one person.
#[test]
fn one_line_and_one_speaker_are_not_many() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), vec2(1380.0, 840.0), 1.0, ActiveTab::Export, true);
    let p = s.app.workbench.project.as_mut().unwrap();
    p.rows.truncate(1);
    p.names = vec!["Ann".into()].into();
    s.settle();
    let wrong: Vec<_> = ["*1 lines", "*1 speakers", "*1 voices"].into_iter().filter(|t| !s.all(t).is_empty()).collect();
    assert!(wrong.is_empty(), "the Export page says {wrong:?}");
}

/// The card on the Export page names the file that Save Export suggests.
#[test]
fn the_export_page_shows_a_name_windows_can_use() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), vec2(1380.0, 840.0), 1.0, ActiveTab::Export, true);
    s.app.workbench.project.as_mut().unwrap().title = "Call 10:30 A/B?".into();
    s.settle();
    assert!(s.all("Call 10:30 A/B?.txt").is_empty(), "Save Export suggests \"Call 10-30 A-B-.txt\", the page shows a name that no file can have");
}

/// Two ordinary recordings, chosen together.
#[test]
fn a_file_with_one_track_is_not_said_to_have_1_tracks() {
    let dir = tempfile::tempdir().unwrap();
    let files: Vec<PathBuf> = ["ann.wav", "bo.wav"].map(|n| dir.path().join(n)).to_vec();
    files.iter().for_each(|f| crate::audio::write_wav_16k(f, &[0.1; 16_000]).unwrap());
    let mut s = page(dir.path(), ActiveTab::AddAudio);
    s.app.new_job_dialogs.push_back(NewTranscriptionDialog::open_for_files(files, &s.app.settings));
    s.settle();
    assert!(s.all("*· 1 tracks ·").is_empty(), "the File box says \"1 · 1 tracks · ann.wav\"");
}

/// Choosing another model in the first setup. The buttons below the list stay where they are.
#[test]
fn choosing_a_model_in_the_setup_moves_nothing() {
    let mut moved = Vec::new();
    for (size, scale) in SIZES {
        let dir = tempfile::tempdir().unwrap();
        let mut s = session(dir.path(), size, scale, ActiveTab::AddAudio, false);
        s.app.settings.default_backend = crate::models::AsrBackend::ParakeetOnnx;
        s.settle();
        for id in crate::models::catalog().iter().filter(|m| m.backend.is_some() && m.is_offered()).map(|m| m.id) {
            let now = s.moved(|s| {
                // As the list does it: chosen, and still on the first step.
                s.app.setup.choose_model(id, &s.app.settings.clone());
                s.settle();
                s.click_on("Back");
            });
            moved.extend(now.into_iter().filter(|m| m.contains("Continue") || m.contains("Open Existing")).map(|m| format!("{size} {id}: {m}")));
        }
    }
    assert!(moved.is_empty(), "{moved:#?}");
}

/// Every text on every page, for reading. Not a check.
#[test]
#[ignore = "writes to VERBATIM_LOOK_DIR"]
fn all_texts() {
    let out = PathBuf::from(std::env::var_os("VERBATIM_LOOK_DIR").unwrap());
    on_every_page(&SIZES[..1], |s, name| {
        let said = s.spoken().join("\n");
        std::fs::write(out.join(format!("{name}.said.txt")), said).unwrap();
    });
}

/// Whisper writes its own percentage into the stage (whisper.rs), and the list adds the one of the
/// whole job. With two tracks they are different numbers.
#[test]
fn a_running_job_shows_one_percentage() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), vec2(1380.0, 840.0), 1.0, ActiveTab::Transcribe, false);
    let job = s.app.jobs.iter_mut().find(|j| j.status == crate::storage::JobStatus::Running).unwrap();
    (job.stage, job.progress) = ("Transcribing chunk 3/9 (30%)".into(), 0.15);
    s.settle();
    let said = s.spoken();
    assert!(said.iter().any(|t| t.contains("Part 3 of 9")), "{said:?}");
    let two: Vec<_> = said.iter().filter(|t| t.contains("Part 3 of 9") && t.matches('%').count() > 1).collect();
    assert!(two.is_empty(), "{two:?}");
}

/// The box keeps what is typed at once, and the watch only follows what was typed in full.
#[test]
fn typing_an_input_folder_does_not_watch_its_parents() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("in");
    std::fs::create_dir_all(parent.join("x")).unwrap();
    let mut s = page(dir.path(), ActiveTab::Settings);
    s.app.settings.folder_watch.enabled = true;
    s.app.settings.folder_watch.input_dir = dir.path().join("i").display().to_string();
    s.settle();
    let label = s.find("Input Folder");
    s.click(pos2(label.x + 300.0, label.y));
    s.press(egui::Key::End, egui::Modifiers::NONE);
    let before = s.app.worker.watch_generation;
    let mut watched = Vec::new();
    for letter in ["n", "\\", "x"] {
        let start = std::time::Instant::now();
        s.step(vec![egui::Event::Text(letter.into())], vec![]);
        s.step(vec![], vec![]);
        watched.push((s.app.settings.folder_watch.input_dir.clone(), s.app.worker.watch_generation - before, start.elapsed()));
    }
    // It is in the box, and nobody watches it until it is complete.
    let typed = parent.join("x").display().to_string();
    assert!(!s.all(&typed).is_empty(), "the test did not reach the box");
    assert_eq!(watched[2].0, dir.path().join("i").display().to_string());
    assert_eq!(watched[2].1, 0);
    s.press(egui::Key::Enter, egui::Modifiers::NONE);
    s.settle();
    watched.push((s.app.settings.folder_watch.input_dir.clone(), s.app.worker.watch_generation - before, Default::default()));
    eprintln!("{watched:#?}");
    assert_eq!((&watched[3].0, watched[3].1), (&typed, 1), "once it is confirmed, the watch starts there, once");
}
