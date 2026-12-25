//! Using every page without a mouse.
use super::*;
use egui::{Key, Modifiers};

fn pack(id: &str, name: &str, words: Vec<speech_core::wordpacks::PackWord>) -> crate::wordpacks::PackFile {
    let pack = speech_core::wordpacks::WordPack { name: name.into(), words, ..Default::default() };
    crate::wordpacks::PackFile { id: id.into(), path: crate::stage::example(&format!("{id}.json")), pack: Ok(pack) }
}

/// Word packs that aren't in any folder.
pub(super) fn with_packs(s: &mut Session, packs: Vec<crate::wordpacks::PackFile>) {
    if let Some(dialog) = s.app.new_job_dialogs.front_mut() {
        dialog.available_packs = packs.clone();
    }
    s.app.word_packs.packs = packs;
    // Not looked for again while the test runs.
    s.app.word_packs.read_at = std::time::Instant::now().checked_add(std::time::Duration::from_secs(3600));
    s.settle();
}

pub(super) fn example_pack() -> crate::wordpacks::PackFile {
    let word = speech_core::wordpacks::PackWord { word: "Priya".into(), heard_as: vec!["Pria".into()], context: "Runs the book club".into(), ..Default::default() };
    pack("books", "Book Club", vec![word])
}

#[test]
fn every_control_has_a_name_and_works_with_the_keyboard() {
    let wrong = parking_lot::Mutex::new(Vec::new());
    on_every_page(&SIZES[..2], |s, page| {
        with_packs(s, vec![example_pack()]);
        let size = s.places("Verbatim").len();
        assert!(size > 0, "{page} is drawn");
        let found = s.check_controls();
        wrong.lock().extend(found.into_iter().map(|w| format!("{page}: {w}")));
    });
    let mut wrong = wrong.into_inner();
    wrong.sort();
    assert!(wrong.is_empty(), "{} problems:\n{}", wrong.len(), wrong.join("\n"));
}

/// "Buttons don't move": whatever is chosen or switched, what is beside it stays where it is.
#[test]
fn nothing_moves_when_something_beside_it_is_chosen() {
    let wrong = parking_lot::Mutex::new(Vec::new());
    on_every_page(&SIZES[..2], |s, page| {
        with_packs(s, vec![example_pack()]);
        let mut found = match page {
            "review" => {
                let mut found = s.check_switch("Replace");
                found.extend(s.check_switch("Needs Review (7)"));
                s.app.workbench.selected_rows = [1].into();
                s.settle();
                // Merge comes.
                found.extend(s.moved(|s| s.app.workbench.selected_rows = [1, 2].into()));
                for _ in 0..5 {
                    found.extend(s.moved(|s| {
                        let speed = format!("{:.2}x", s.app.player.speed);
                        s.click_on(&speed);
                    }));
                }
                found
            }
            "word-packs" => s.check_switch("Show Words"),
            "record" => {
                s.app.recorder.pretend_active();
                s.settle();
                [s.check_switch("Pause"), s.moved(|s| s.click_on("Pause")), s.moved(|s| s.click_on("Resume"))].concat()
            }
            // A click would transcribe it, so only what the click does to the page.
            "record-unfinished" => {
                // They are out of sight in a small window.
                if !s.places("Show Unfinished").is_empty() {
                    s.click_on("Show Unfinished");
                    s.settle();
                }
                let mut reading = None;
                let found = s.moved(|s| reading = Some(s.app.recovery.pretend_recovering()));
                assert_eq!(s.places("Recovering…").len(), 1);
                found
            }
            // The page says what the card can't do, but not while it isn't used.
            "models" => {
                models_view::PRETEND_REFUSED.set(true);
                s.app.settings.use_gpu = true;
                s.settle();
                assert_eq!(s.places("*can't use your graphics card").len(), 1);
                let mut found = s.moved(|s| s.app.settings.use_gpu = false);
                assert_eq!(s.places("*can't use your graphics card").len(), 0);
                found.extend(s.moved(|s| s.app.settings.use_gpu = true));
                models_view::PRETEND_REFUSED.set(false);
                found
            }
            // A click would download it, so only what an answer from the server does to the page.
            "update-banner" => {
                crate::update::PRETEND_INSTALLED.set(true);
                s.settle();
                assert_eq!(s.places("Update Now").len(), 1);
                let mut found = s.moved(|s| s.app.update_state = UpdateState::Downloading(None));
                found.extend(s.moved(|s| s.app.update_state = UpdateState::Offered));
                found.extend(s.moved(|s| s.app.update_state = UpdateState::Failed("The server could not be found".into())));
                assert_eq!(s.places("Try Again").len(), 1);
                crate::update::PRETEND_INSTALLED.set(false);
                found
            }
            _ => vec![],
        };
        found.extend(s.check_choices(matches!(page, "new-project" | "review")));
        wrong.lock().extend(found.into_iter().map(|w| format!("{page}: {w}")));
    });
    let mut wrong = wrong.into_inner();
    wrong.sort();
    assert!(wrong.is_empty(), "{} problems:\n{}", wrong.len(), wrong.join("\n"));
}

fn open(tab: ActiveTab, project: bool) -> (tempfile::TempDir, Session) {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), vec2(1380.0, 840.0), 1.0, tab, project);
    s.settle();
    (dir, s)
}

/// Tab, until this control has the focus.
fn tab_to(s: &mut Session, name: &str) {
    for _ in 0..200 {
        s.press(Key::Tab, Modifiers::NONE);
        if s.focused().is_some_and(|f| f == name) {
            return s.settle();
        }
    }
    panic!("Tab never reaches {name:?}");
}

/// What Tab reaches next, `count` times.
fn next(s: &mut Session, count: usize) -> Vec<String> {
    (0..count)
        .map(|_| {
            s.press(Key::Tab, Modifiers::NONE);
            s.settle();
            s.focused().unwrap_or_default()
        })
        .collect()
}

#[test]
fn only_the_keyboard_shows_the_ring() {
    let (_dir, mut s) = open(ActiveTab::Settings, false);
    assert_eq!(s.ring(), None);
    tab_to(&mut s, "Word Timestamps");
    let ring = s.ring().expect("a ring");
    assert!(ring.contains(s.find("Word Timestamps")), "it goes around the words too: {ring:?}");
    let before = s.places("Word Timestamps");
    let was = s.app.settings.word_timestamps;
    s.click_on("Word Timestamps");
    assert_ne!(s.app.settings.word_timestamps, was, "the mouse still works on the words");
    assert_eq!(s.ring(), None, "a click takes it away");
    assert_eq!(s.places("Word Timestamps"), before, "nothing moves");
}

#[test]
fn space_and_enter_use_what_has_the_focus() {
    let (_dir, mut s) = open(ActiveTab::Settings, false);
    tab_to(&mut s, "Word Timestamps");
    for key in [Key::Space, Key::Enter] {
        let was = s.app.settings.word_timestamps;
        s.press(key, Modifiers::NONE);
        s.settle();
        assert_ne!(s.app.settings.word_timestamps, was, "{key:?}");
    }
    tab_to(&mut s, "Detailed");
    s.press(Key::Space, Modifiers::NONE);
    assert!(s.app.settings.separation == crate::compute::Separation::Detailed);
    tab_to(&mut s, "Models");
    s.press(Key::Enter, Modifiers::NONE);
    assert!(s.app.tab == ActiveTab::Models);
    let (_dir, mut s) = open(ActiveTab::Export, true);
    tab_to(&mut s, crate::project::export::ExportFormat::Srt.label());
    s.press(Key::Enter, Modifiers::NONE);
    assert!(s.app.export_opts.format == crate::project::export::ExportFormat::Srt);
}

#[test]
fn a_dialog_keeps_the_focus_and_gives_it_back() {
    let (_dir, mut s) = open(ActiveTab::Transcribe, false);
    let trash = "Delete Bread Hour, Episode 9";
    tab_to(&mut s, trash);
    s.press(Key::Enter, Modifiers::NONE);
    s.settle();
    assert!(s.app.confirm_delete.is_some());
    // Never on Delete, and from left to right.
    let first = s.focused().unwrap();
    assert_ne!(first, "Delete");
    let mut around = vec![first];
    around.extend(next(&mut s, 6));
    let one = around.iter().skip(1).position(|a| *a == around[0]).expect("it goes around in the dialog") + 1;
    around.truncate(one);
    around.sort();
    assert_eq!(around, ["Cancel", "Close", "Remove"].map(String::from), "only the dialog's own controls");
    s.press(Key::Escape, Modifiers::NONE);
    s.settle();
    assert!(s.app.confirm_delete.is_none());
    assert_eq!(s.focused().as_deref(), Some(trash));
    assert!(s.ring().is_some());

    // With the mouse there is no ring and nothing chosen.
    let retry = s.find("Retry");
    s.click(retry - vec2(61.0, 0.0));
    assert!(s.app.confirm_delete.is_some());
    assert_eq!(s.ring(), None);
    assert_eq!(s.focused(), None);
}

#[test]
fn escape_closes_a_list_before_its_dialog() {
    let (_dir, mut s) = open(ActiveTab::AddAudio, false);
    s.app.new_job_dialogs.push_back(NewTranscriptionDialog::open_for_files(vec![crate::stage::example("bread.wav")], &s.app.settings));
    s.settle();
    tab_to(&mut s, "Language");
    s.press(Key::Enter, Modifiers::NONE);
    s.settle();
    let german = speech_core::engines::language_label("de");
    assert!(!s.all(german).is_empty(), "the list is open");
    assert_eq!(s.focused().as_deref(), Some(speech_core::engines::LANGUAGES[0].1), "in the list");
    s.press(Key::Escape, Modifiers::NONE);
    s.settle();
    assert_eq!(s.app.new_job_dialogs.len(), 1, "the dialog stays");
    assert_eq!(s.focused().as_deref(), Some("Language"));
    s.press(Key::Enter, Modifiers::NONE);
    s.settle();
    for _ in 0..200 {
        if s.focused().as_deref() == Some(german) {
            break;
        }
        s.press(Key::Tab, Modifiers::NONE);
    }
    s.press(Key::Enter, Modifiers::NONE);
    s.settle();
    assert_eq!(s.app.new_job_dialogs[0].language, "de");
    assert_eq!(s.focused().as_deref(), Some("Language"), "back on the box");
    s.press(Key::Escape, Modifiers::NONE);
    s.settle();
    assert!(s.app.new_job_dialogs.is_empty());
}

#[test]
fn tab_goes_where_the_eye_goes() {
    let (_dir, mut s) = open(ActiveTab::Export, true);
    tab_to(&mut s, "Settings");
    next(&mut s, 1);
    let mut order = next(&mut s, 20);
    let at = |order: &[String], name: &str| order.iter().position(|n| n.contains(name)).unwrap_or_else(|| panic!("no {name}: {order:?}"));
    assert!(at(&order, "Include Speaker Names") < at(&order, "Save Export"), "{order:?}");
    assert!(at(&order, "Save Export") < at(&order, "Copy Preview"), "{order:?}");
    assert!(at(&order, "Copy Preview") < at(&order, "Previous Voice"), "{order:?}");

    // Right-aligned buttons are drawn from the right, but read from the left.
    let (_dir, mut s) = open(ActiveTab::WordPacks, false);
    with_packs(&mut s, vec![example_pack()]);
    tab_to(&mut s, "Settings");
    next(&mut s, 1);
    order = next(&mut s, 3);
    assert_eq!(order, ["Copy Example", "Open Folder", "Import Pack"].map(String::from));
    // Shift goes back.
    s.press(Key::Tab, Modifiers::SHIFT);
    s.settle();
    assert_eq!(s.focused().as_deref(), Some("Open Folder"));
}

#[test]
fn the_transcript_is_one_stop_and_its_keys_work_there() {
    let (_dir, mut s) = open(ActiveTab::Review, true);
    s.app.workbench.selected_rows = [2].into();
    for _ in 0..200 {
        s.press(Key::Tab, Modifiers::NONE);
        if s.focused().is_some_and(|f| f.starts_with("00:00:20,")) {
            break;
        }
    }
    assert_eq!(s.focused().as_deref(), Some("00:00:20, Voice 03, needs review: Which one?"), "the chosen line");
    assert!(s.ring().unwrap().width() > 600.0, "the ring goes around the whole line");
    s.press(Key::ArrowDown, Modifiers::NONE);
    s.settle();
    assert_eq!(s.app.workbench.selected_rows, [3].into());
    assert!(s.focused().unwrap().starts_with("00:00:30,"), "the focus goes along");
    for _ in 0..25 {
        s.press(Key::J, Modifiers::NONE);
        s.settle();
    }
    assert!(s.focused().unwrap().starts_with("00:04:40,"), "also to lines further down: {:?}", s.focused());

    // Enter edits the line, Escape gives it back.
    s.press(Key::Enter, Modifiers::NONE);
    s.settle();
    assert_eq!(s.app.workbench.editing_row.as_ref().unwrap().0, 28);
    assert_eq!(s.focused().as_deref(), Some("Text of the line"));
    s.press(Key::Escape, Modifiers::NONE);
    s.settle();
    assert!(s.app.workbench.editing_row.is_none());
    assert!(s.focused().unwrap().starts_with("00:04:40,"));

    // Tab leaves the list instead of going through all lines.
    s.press(Key::Tab, Modifiers::NONE);
    s.settle();
    assert_eq!(s.focused().as_deref(), Some("Play Line"));
}

/// A key pressed on a button is not also a shortcut of the page.
#[test]
fn space_on_a_button_only_presses_it() {
    let (_dir, mut s) = open(ActiveTab::Review, true);
    tab_to(&mut s, "Replace");
    s.press(Key::Space, Modifiers::NONE);
    s.settle();
    assert!(s.app.workbench.show_replace);
    assert!(s.app.workbench.selected_rows.is_empty(), "no line was chosen to be played");
    assert_eq!(s.focused().as_deref(), Some("Replace"));
}
