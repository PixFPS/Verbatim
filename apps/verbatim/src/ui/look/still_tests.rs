//! "Buttons don't move", for whatever can be chosen and whatever can arrive late.
//!
//! The older test only looked beside what was clicked, and only at tabs and round choices, so
//! lists, check boxes and answers from other threads could push the whole page.
use super::*;
use crate::models::gpu_pack::NvidiaGpu;
use std::time::Duration;

/// Tall enough that nothing has to be scrolled, and the smallest window.
const HERE: [(egui::Vec2, f32); 2] = [(vec2(1380.0, 2200.0), 1.0), (vec2(960.0, 620.0), 1.0)];

fn check(wrong: Vec<String>) {
    let mut wrong = wrong;
    wrong.sort();
    wrong.dedup();
    assert!(wrong.is_empty(), "{} problems:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn nothing_moves_whatever_is_switched_or_chosen_in_a_list() {
    let wrong = parking_lot::Mutex::new(Vec::new());
    on_every_page(&HERE, |s, page| {
        // The others show the same controls in another state.
        if !["new-project", "setup", "record", "projects", "review", "export", "word-packs", "models", "settings", "dialog-new", "dialog-url"].contains(&page) {
            return;
        }
        keyboard_tests::with_packs(s, vec![keyboard_tests::example_pack()]);
        s.app.recorder_view.devices = ["Example Microphone", "Another Microphone with a much longer name that does not fit into its box"].map(|name| crate::audio::recorder::AudioInputDevice { name: name.into(), is_loopback: false }).to_vec();
        s.settle();
        let mut found = s.check_everything(&[]);
        // The lines themselves come closer together when only some are shown.
        found.retain(|w| page != "review" || !w.contains(" moves \"00:"));
        let size = s.context().content_rect().height();
        wrong.lock().extend(found.into_iter().map(|w| format!("{page} {size}: {w}")));
    });
    check(wrong.into_inner());
}

type Act = fn(&mut Session);

/// What comes by itself, step by step: from a server, a drive, the driver or the worker.
fn late() -> Vec<(&'static str, ActiveTab, bool, Vec<(&'static str, Act)>)> {
    use ActiveTab::*;
    fn card(s: &mut Session, driver_cuda: i32, compute: (i32, i32)) {
        s.app.nvidia_gpu = Some(NvidiaGpu { name: "NVIDIA Example".into(), driver_cuda, compute });
    }
    fn loading(s: &mut Session, id: &str, done: u64, total: Option<u64>) {
        let progress = crate::models::download::DownloadProgress { model_id: id.into(), file_index: 1, file_count: 3, bytes_done: done, bytes_total: total, speed_mb_s: 12.5 };
        s.app.active_downloads.insert(id.into(), progress);
    }
    let download: Vec<(&'static str, Act)> = vec![
        ("a download starts", |s| for m in crate::models::catalog() { loading(s, m.id, 0, None) }),
        ("a download goes on", |s| for m in crate::models::catalog() { loading(s, m.id, 40_000_000, Some(1_400_000_000)) }),
        ("a download fails", |s| {
            s.app.active_downloads.clear();
            for m in crate::models::catalog() {
                s.app.download_errors.insert(m.id.into(), "The server example.com could not be found. Check the internet connection".into());
            }
        }),
        ("it is tried again", |s| s.app.download_errors.clear()),
    ];
    vec![
        ("models", Models, false, [vec![
            ("a card is found", (|s| card(s, 13000, (12, 0))) as Act),
            ("its driver is too old", |s| card(s, 12000, (12, 0))),
            ("it is too old", |s| card(s, 13000, (5, 2))),
        ], download].concat()),
        ("settings", Settings, false, vec![
            ("the folder is gone", |s| {
                s.app.settings.folder_watch.enabled = true;
                s.app.watch_problem = Some("Can't reach C:\\Example\\Incoming. Watching continues as soon as it is back.".into());
            }),
            ("it is back", |s| s.app.watch_problem = None),
            ("the last profile goes", |s| { s.app.settings.api_profiles.clear(); }),
            ("a local engine", |s| s.app.settings.default_backend = crate::models::AsrBackend::ParakeetOnnx),
            ("Whisper", |s| s.app.settings.default_backend = crate::models::AsrBackend::WhisperCpp),
            ("the cloud", |s| s.app.settings.default_backend = crate::models::AsrBackend::OpenAiApi),
        ]),
        ("new-project", AddAudio, false, vec![
            ("the folder is gone", |s| {
                s.app.settings.folder_watch.enabled = true;
                s.app.watch_problem = Some("Can't reach C:\\Example\\Incoming.".into());
            }),
            ("a job is done", |s| for job in &mut s.app.jobs {
                (job.status, job.project_path) = (JobStatus::Completed, Some(crate::stage::example(&format!("{}.verbatim.json", job.id)).display().to_string()));
            }),
        ]),
        ("projects", Transcribe, false, vec![
            ("all wait", |s| s.app.jobs.iter_mut().for_each(|j| (j.status, j.error, j.progress) = (JobStatus::Queued, None, 0.0))),
            ("all run", |s| s.app.jobs.iter_mut().for_each(|j| (j.status, j.stage, j.progress) = (JobStatus::Running, "Transcribing chunk 3/9 (30%)".into(), 0.3))),
            ("all fail", |s| s.app.jobs.iter_mut().for_each(|j| (j.status, j.error) = (JobStatus::Failed, Some("You exceeded your current quota, please check your plan and billing details. ".repeat(3))))),
            ("all are canceled", |s| s.app.jobs.iter_mut().for_each(|j| (j.status, j.error) = (JobStatus::Canceled, None))),
        ]),
        ("review", Review, true, vec![
            ("a save fails", |s| (s.app.workbench.save_ok, s.app.workbench.save_status) = (false, "Save failed: The file is read-only".into())),
            ("the file is gone", |s| (s.app.workbench.save_ok, s.app.workbench.save_status) = (false, workbench::FILE_GONE.into())),
            ("it is saved", |s| (s.app.workbench.save_ok, s.app.workbench.save_status) = (true, "Saved locally".into())),
            ("voices are counted again", |s| s.app.reclustering = s.app.workbench.project.as_ref().and_then(|p| p.path.clone()).map(|p| (p, Default::default()))),
        ]),
        ("voices-ten", KnownVoices, true, vec![
            ("the app listens", |s| s.app.known_voices.pretend_notes(true, None, 0)),
            ("the models are missing", |s| s.app.known_voices.pretend_notes(false, Some("Speaker models not found. Install Speaker Identification in Models."), 0)),
            ("a long problem", |s| s.app.known_voices.pretend_notes(false, Some(&"The voices can't be compared any more. ".repeat(12)), 1)),
            ("a drive is out of reach", |s| s.app.known_voices.pretend_notes(false, None, 2)),
            ("many are", |s| s.app.known_voices.pretend_notes(true, Some("Something is wrong."), 12)),
            ("all is well", |s| s.app.known_voices.pretend_notes(false, None, 0)),
        ]),
        ("record", Record, false, vec![
            // Someone does this one.
            ("", |s| s.app.recorder.pretend_active()),
            ("the PC was asleep", |s| s.app.recorder.pretend_slept()),
            ("the microphone is gone", |s| s.app.recorder.pretend_lost()),
        ]),
        ("dialog-new", AddAudio, false, vec![
            ("a new model", |s| s.app.new_job_dialogs[0].backend = crate::models::AsrBackend::WhisperCpp),
            ("an old one", |s| s.app.new_job_dialogs[0].backend = crate::models::AsrBackend::ParakeetOnnx),
        ]),
    ]
}

#[test]
fn nothing_moves_when_something_arrives_late() {
    let late = late();
    let wrong = parking_lot::Mutex::new(Vec::new());
    on_every_page(&HERE, |s, page| {
        let Some((.., steps)) = late.iter().find(|(name, ..)| *name == page) else { return };
        keyboard_tests::with_packs(s, vec![keyboard_tests::example_pack()]);
        // No question covers the page.
        s.app.settings.nvidia_pack_choice = Some(false);
        let size = s.context().content_rect().height();
        for (what, act) in steps {
            let mut found = s.moved(|s| act(s));
            if page == "voices-ten" {
                // The notes at the bottom may push each other, but never the list or the header.
                found.retain(|w| !w.contains("\"Stop Trying\""));
                let (header, list) = (s.find("*only used to recognize people."), s.find("New Voices"));
                assert!(header.y + 20.0 < list.y, "{what}: the list lies over the header");
            }
            wrong.lock().extend(found.into_iter().filter(|_| !what.is_empty()).map(|w| format!("{page} {size}: {what}: {w}")));
        }
    });
    check(wrong.into_inner());
}

/// The first setup: every model, the step with FFmpeg, and all that a download goes through.
#[test]
fn nothing_moves_in_the_setup() {
    let mut wrong = Vec::new();
    for (size, scale) in HERE {
        let dir = tempfile::tempdir().unwrap();
        let mut s = session(dir.path(), size, scale, ActiveTab::AddAudio, false);
        s.app.settings.default_backend = crate::models::AsrBackend::ParakeetOnnx;
        let (tx, _sent) = crossbeam_channel::unbounded();
        s.app.worker.cmd_tx = tx; // Nothing is really downloaded.
        s.settle();
        wrong.extend(s.check_everything(&[]));
        s.app.start_setup(true);
        s.settle();
        let id = s.app.setup.queue[0].id;
        let mut progress = |s: &mut Session, done: u64, total: Option<u64>| {
            let now = crate::models::download::DownloadProgress { model_id: id.into(), file_index: 1, file_count: 3, bytes_done: done, bytes_total: total, speed_mb_s: 12.5 };
            wrong.extend(s.moved(|s| { s.app.active_downloads.insert(id.into(), now); }));
        };
        progress(&mut s, 0, None);
        progress(&mut s, 5_000_000, None);
        progress(&mut s, 40_000_000, Some(1_400_000_000));
        progress(&mut s, 1_400_000_000, Some(1_400_000_000));
        wrong.extend(s.moved(|s| s.app.active_downloads.clear()));
    }
    check(wrong);
}

/// The files are on a drive that takes its time. The dialog is there at once, and what is found
/// in them appears where it belongs.
#[test]
fn the_tracks_of_a_slow_file_move_nothing() {
    let mut wrong = Vec::new();
    for names in [&["ann.wav"][..], &["ann.wav", "bo.wav"]] {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<PathBuf> = names.iter().map(|n| dir.path().join(n)).collect();
        files.iter().for_each(|f| crate::audio::write_wav_16k(f, &[0.1; 16_000]).unwrap());
        let mut s = session(dir.path(), HERE[0].0, 1.0, ActiveTab::AddAudio, false);
        s.settle();
        let (dialog, go_on) = NewTranscriptionDialog::slow_for_files(files, &s.app.settings);
        s.app.new_job_dialogs.push_back(dialog);
        s.settle();
        assert_eq!(s.places("Looking for audio tracks…").len(), 1);
        wrong.extend(s.moved(|s| {
            go_on.send(()).unwrap();
            for _ in 0..500 {
                if s.places("Looking for audio tracks…").is_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
                s.step(vec![], vec![]);
            }
        }));
        assert_eq!(s.places("Looking for audio tracks…").len(), 0);
    }
    check(wrong);
}

/// An update, a link import and recordings that arrived lie over the page. All of it can still
/// be reached.
#[test]
fn a_bar_that_comes_by_itself_leaves_every_page_as_it_was() {
    let wrong = parking_lot::Mutex::new(Vec::new());
    on_every_page(&[SIZES[0], SIZES[1]], |s, page| {
        let size = s.context().content_rect().height();
        // Being saved changes what the page says, but no bar does that.
        crate::ui::workbench::SAVES_BY_ITSELF.set(false);
        wrong.lock().extend(s.check_bar().into_iter().map(|w| format!("{page} {size}: {w}")));
    });
    check(wrong.into_inner());
}

#[test]
fn a_page_with_a_bar_can_be_scrolled_that_much_further() {
    for (tab, project) in [(ActiveTab::Review, true), (ActiveTab::Settings, false), (ActiveTab::AddAudio, false)] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = session(dir.path(), SIZES[0].0, 1.0, tab, project);
        s.settle();
        let lowest = |s: &mut Session| {
            for _ in 0..4 {
                s.scroll(pos2(700.0, 300.0), 400.0);
            }
            s.moved(|_| ());
            s.context().viewport(|v| v.prev_pass.widgets.layers().filter(|(l, _)| l.order == egui::Order::Background).flat_map(|(_, w)| w).filter(|w| w.sense.is_focusable() && w.rect.left() > 220.0 && w.rect.bottom() < 565.0 && w.interact_rect.height() > 4.0).map(|w| w.interact_rect.bottom()).fold(0.0, f32::max))
        };
        let before = lowest(&mut s);
        s.app.headless_update(Some("9.9.9"));
        s.settle();
        let bar = bars::place(s.context()).unwrap();
        let now = lowest(&mut s);
        assert!(now < bar.top(), "{tab:?}: {before}, then {now} with a bar at {bar:?}");
        s.app.headless_update(None);
        s.settle();
        assert_eq!(lowest(&mut s), before, "{tab:?}");
    }
}

/// A click meant for the page doesn't end up on a bar that has just appeared.
#[test]
fn a_bar_takes_no_click_that_was_meant_for_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), SIZES[0].0, 1.0, ActiveTab::AddAudio, false);
    s.settle();
    let button = |pressed, pos| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    s.app.headless_update(Some("9.9.9"));
    for _ in 0..3 {
        s.step(vec![], vec![]);
    }
    let not_now = s.find("Not Now");
    s.step(vec![egui::Event::PointerMoved(not_now)], vec![]);
    s.step(vec![button(true, not_now)], vec![]);
    s.step(vec![button(false, not_now)], vec![]);
    assert!(s.app.update_available.is_some(), "too early");
    s.settle();
    s.click(not_now);
    assert!(s.app.update_available.is_none(), "it still works");

    // The button of the mouse was already down.
    let page = pos2(700.0, 560.0);
    s.step(vec![egui::Event::PointerMoved(page)], vec![]);
    s.step(vec![button(true, page)], vec![]);
    s.app.headless_update(Some("9.9.9"));
    s.settle();
    assert!(s.all("Not Now").is_empty(), "it appears under a finger");
    s.step(vec![button(false, page)], vec![]);
    s.settle();
    assert_eq!(s.all("Not Now").len(), 1);
}

/// The one that is more urgent first, and the other when that one is done. A dialog is over them.
#[test]
fn bars_come_one_after_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), SIZES[0].0, 1.0, ActiveTab::AddAudio, false);
    s.app.headless_update(Some("9.9.9"));
    s.app.arrived = 2;
    let (_tx, rx) = std::sync::mpsc::channel();
    s.app.url_import_rx = Some(rx);
    let texts = ["*Downloading from the link", "*2 new recordings arrived", "*9.9.9 is available"];
    let shown = |s: &mut Session| {
        s.settle();
        texts.iter().map(|t| s.all(t).len()).collect::<Vec<_>>()
    };
    assert_eq!(shown(&mut s), [1, 0, 0]);
    s.click_on("Cancel");
    assert_eq!(shown(&mut s), [0, 1, 0]);
    s.app.tab = ActiveTab::Settings;
    assert_eq!(shown(&mut s), [0, 0, 1], "the recordings are asked about on their own pages");
    s.app.tab = ActiveTab::AddAudio;
    s.settle();
    s.click_on("Dismiss");
    assert_eq!(shown(&mut s), [0, 0, 1]);
}

/// The dark plate behind a dialog looks like nothing there can be used, and so it is.
#[test]
fn nothing_behind_a_dialog_takes_a_click() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), SIZES[0].0, 1.0, ActiveTab::AddAudio, false);
    s.app.url_dialog.open = true;
    s.settle();
    s.click(pos2(80.0, 471.0));
    assert!(s.app.tab == ActiveTab::AddAudio, "the sidebar took it");
    // This one comes when the dialog is already open.
    s.app.headless_update(Some("9.9.9"));
    s.settle();
    for _ in 0..2 {
        s.click_on("Not Now");
        assert!(s.app.update_available.is_some(), "the bar took it");
    }
    s.press(egui::Key::Escape, Default::default());
    s.settle();
    s.click_on("Not Now");
    assert!(s.app.update_available.is_none());
}
