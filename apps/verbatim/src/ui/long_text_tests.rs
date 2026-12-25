//! Names and texts of any length, in every place, in every window size.
use super::keyboard_tests::with_packs;
use super::*;
use crate::wordpacks::PackFile;
use speech_core::wordpacks::{PackWord, WordPack};

const LONG: &str = "An extraordinarily long name that somebody pasted from a web page without looking at it twice, and which goes on and on and on until nobody reads it any more";

fn unbroken() -> String {
    "Donaudampfschifffahrtsgesellschaftskapitaen_".repeat(6)
}

fn long_packs(text: &str) -> Vec<PackFile> {
    let word = PackWord { word: text.into(), sounds_like: vec!["Abc".repeat(80)], heard_as: vec!["abc def".into(); 40], context: text.into(), ..Default::default() };
    let pack = WordPack { name: text.into(), description: text.into(), words: vec![PackWord { word: "x".into(), context: "Last".into(), ..Default::default() }, word], ..Default::default() };
    vec![
        PackFile { id: "damaged".into(), path: crate::stage::example("damaged.json"), pack: Err(text.repeat(2)) },
        PackFile { id: "long".into(), path: crate::stage::example("long.json"), pack: Ok(pack) },
    ]
}

/// Everything that a person or a file can name, with this text.
fn fill(s: &mut Session, page: &str, text: &str) {
    let folder = crate::stage::example(text);
    let app = &mut s.app;
    if let Some(p) = &mut app.workbench.project {
        p.title = text.into();
        p.names = vec![text.into(), text.into(), String::new(), "Bo".into()].into();
        p.rows[1].text = text.repeat(4);
        p.path = p.path.take().map(|old| old.with_file_name(format!("{text}.verbatim.json")));
    }
    for job in &mut app.jobs {
        job.title = text.into();
        job.stage = text.into();
        job.model_id = text.into();
        if job.error.is_some() {
            job.error = Some(text.repeat(3));
        }
    }
    app.settings.api_profiles = vec![ApiProfile { name: text.into(), base_url: format!("https://{text}.example.com/v1"), api_key: text.into(), model: text.into() }; 2];
    app.settings.default_mic_name = text.into();
    app.settings.default_initial_prompt = text.into();
    app.settings.ffmpeg_override = format!("{}\\ffmpeg.exe", folder.display());
    app.settings.folder_watch.enabled = true;
    app.settings.folder_watch.input_dir = folder.display().to_string();
    app.settings.folder_watch.output_dir = folder.display().to_string();
    app.watch_problem = Some(format!("Can't reach {}. Watching continues as soon as it is back.", folder.display()));
    app.status_line = text.repeat(3);
    app.recorder_view.title = text.into();
    app.recorder_view.devices = vec![crate::audio::recorder::AudioInputDevice { name: text.into(), is_loopback: false }; 2];
    if !app.workbench.save_ok {
        app.workbench.save_status = format!("Save failed: {text}");
    }
    if let Some(update) = &mut app.update_available {
        update.version = "9.9.9".into();
    }
    if let UpdateState::Failed(why) = &mut app.update_state {
        *why = text.repeat(2);
    }
    if let Some(waits) = &mut app.update_waits {
        waits.0 = text.repeat(2);
    }
    if let Some(gpu) = &mut app.nvidia_dialog.gpu {
        gpu.name = text.into();
    }
    if let Some(dialog) = &mut app.confirm_delete {
        dialog.title = text.into();
        dialog.file = dialog.file.is_some().then(|| crate::stage::example(&format!("{text}.verbatim.json")));
        for name in dialog.stays.files.iter_mut().chain(&mut dialog.stays.other_project) {
            *name = format!("{text} {name}");
        }
    }
    if let Some(dialog) = &mut app.delete_for_good {
        dialog.title = text.into();
    }
    if let Some(damaged) = &mut app.damaged {
        damaged.0 = crate::stage::example(&format!("{text}.verbatim.json"));
    }
    if app.url_dialog.open {
        app.url_dialog.url = format!("https://example.com/{text}");
        app.url_dialog.error = Some(text.into());
    }
    if let Some(dialog) = app.new_job_dialogs.front_mut() {
        let file = |i: usize| crate::stage::example(&format!("{text}{i}.wav"));
        *dialog = NewTranscriptionDialog::open_for_files(if text == LONG { vec![file(1)] } else { vec![file(1), file(2)] }, &app.settings);
    }
    if page.starts_with("voices") && !["voices-empty", "voices-damaged", "voices-newer"].contains(&page) {
        let other = format!("{text} too");
        know(s, &[text, &other]);
        if page == "voices-forget" {
            // The one with the short name is open.
            s.press(egui::Key::Escape, Default::default());
            s.settle();
            let row = s.find(&format!("*{}", &text[..20]));
            s.click(pos2(s.context().content_rect().right() - 57.0, row.y));
        }
    }
    let app = &mut s.app;
    match page {
        "dialog-not-saved" => app.closing.ask(Unsaved::Project { title: text.into(), why: text.into() }, Then::CloseApp),
        "dialog-file-gone" => app.closing.ask(Unsaved::Gone { title: text.into() }, Then::CloseProject),
        "dialog-two-versions" => app.closing.ask(Unsaved::TwoVersions { mine: format!("{text} (2).verbatim.json"), other: format!("{text}.verbatim.json") }, Then::Nothing),
        "dialog-recording-not-saved" => app.closing.ask(Unsaved::Recording { id: crate::ui::recovery::HeldId::new(), title: text.into(), why: text.into(), more: 2 }, Then::CloseApp),
        _ => {}
    }
    with_packs(s, long_packs(text));
}

#[test]
fn long_texts_never_push_a_button_out_of_the_window() {
    let wrong = parking_lot::Mutex::new(Vec::new());
    on_every_page(&SIZES[..2], |s, page| {
        for (kind, text) in [("words", LONG.to_owned()), ("one word", unbroken())] {
            fill(s, page, &text);
            s.settle();
            let found = s.check_controls();
            wrong.lock().extend(found.into_iter().map(|w| format!("{page}, {kind}: {}", w.replace(&text, "…"))));
        }
    });
    let mut wrong = wrong.into_inner();
    wrong.sort();
    assert!(wrong.is_empty(), "{} problems:\n{}", wrong.len(), wrong.join("\n"));
}

/// Pictures of the same, to look at.
#[test]
#[ignore = "writes images; set VERBATIM_LOOK_DIR and VERBATIM_DATA_DIR"]
fn long_texts_in_pictures() {
    let out = PathBuf::from(std::env::var_os("VERBATIM_LOOK_DIR").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    on_every_page(&SIZES[..2], |s, page| {
        for (kind, text) in [("words", LONG.to_owned()), ("one-word", unbroken())] {
            fill(s, page, &text);
            s.settle();
            s.save(&out, &format!("long-{page}-{kind}")).join().unwrap();
            s.settle();
        }
    });
}

/// A name too long for its box ends in "…", until somebody edits it.
#[test]
fn a_long_name_is_cut_until_it_is_edited() {
    for (size, scale) in SIZES {
        let dir = tempfile::tempdir().unwrap();
        let mut s = session(dir.path(), size, scale, ActiveTab::Review, true);
        let name = &LONG[..60];
        s.app.workbench.project.as_mut().unwrap().names[0] = name.into();
        s.settle();
        // The box is in the panel on the left, the lines of this voice are to its right.
        let in_box = |s: &Session| s.places(name).into_iter().find(|r| r.left() < 420.0).expect("the name is in its box");
        let shown = in_box(&s);
        assert!(s.cut(name), "{size}: nothing says that the name goes on");
        s.click(shown.center());
        s.settle();
        assert!(in_box(&s).width() > shown.width() + 50.0, "{size}: the whole name is there to edit");
        s.press(egui::Key::End, Default::default());
        s.step(vec![egui::Event::Text("!".into())], vec![]);
        // Only so many letters fit in a name.
        s.press(egui::Key::Backspace, Default::default());
        s.step(vec![egui::Event::Text("!".into())], vec![]);
        s.press(egui::Key::Escape, Default::default());
        s.settle();
        let name = format!("{}!", &LONG[..59]);
        assert_eq!(s.app.workbench.project.as_ref().unwrap().names[0], name);
        let voice = s.places(&name).into_iter().find(|r| r.left() < 420.0).unwrap();
        let before = s.all(&name).len();
        s.point_at(voice.center());
        s.settle();
        assert!(s.all(&name).len() > before, "{size}: pointing at it shows the whole name");
    }
}

/// How long one frame takes, the best of a few.
fn frame(s: &mut Session) -> std::time::Duration {
    (0..5).map(|_| {
        let start = std::time::Instant::now();
        s.step(vec![], vec![]);
        start.elapsed()
    }).min().unwrap()
}

#[test]
fn big_files_from_others_stay_quick() {
    let dir = tempfile::tempdir().unwrap();
    let voices = |count: usize| {
        let mut s = session(dir.path(), vec2(1380.0, 840.0), 1.0, ActiveTab::Review, true);
        s.app.workbench.project.as_mut().unwrap().names = vec!["Ann".into(); count].into();
        s.settle();
        (frame(&mut s), s)
    };
    let (few, _) = voices(60);
    let (many, mut s) = voices(5000);
    println!("Review with 60 voices {few:?}, with 5000 {many:?}");
    assert!(many < few * 6, "60 voices take {few:?}, 5000 take {many:?}");
    // The last one is still there.
    s.scroll(pos2(400.0, 500.0), 100_000.0);
    assert!(!s.all("5000").is_empty());
    s.click_on("All Speakers");
    s.settle();
    let list = frame(&mut s);
    assert!(list < few * 8, "the open list takes {list:?}");

    let words = |count: usize| {
        let mut s = session(dir.path(), vec2(1380.0, 840.0), 1.0, ActiveTab::WordPacks, false);
        let words = (0..count).map(|i| PackWord { word: format!("Name{i}"), heard_as: vec![format!("nome {i}")], sounds_like: vec!["nay-m".into()], context: "Somebody".into(), ..Default::default() }).collect();
        with_packs(&mut s, vec![PackFile { id: "big".into(), path: crate::stage::example("big.json"), pack: Ok(WordPack { name: "Big".into(), words, ..Default::default() }) }]);
        s.click_on("Show Words");
        (frame(&mut s), s)
    };
    let (few, _) = words(50);
    let (many, mut s) = words(10_000);
    println!("Word Packs with 50 words {few:?}, with 10,000 {many:?}");
    assert!(many < few * 5, "50 words take {few:?}, 10,000 take {many:?}");
    s.scroll(pos2(800.0, 500.0), 100_000.0);
    assert!(!s.all("Name9999").is_empty(), "the last word is there");
}

/// Columns share the room, so the last one is in the window.
#[test]
fn long_pack_entries_keep_every_column_in_the_window() {
    for (size, scale) in SIZES {
        let dir = tempfile::tempdir().unwrap();
        let mut s = session(dir.path(), size, scale, ActiveTab::WordPacks, false);
        with_packs(&mut s, long_packs(LONG));
        if s.all("Last").is_empty() {
            s.click(*s.all("Show Words").last().unwrap());
        }
        let last = s.places("Last");
        assert!(!last.is_empty() && last.iter().all(|r| r.right() < size.x - 40.0), "{size}: {last:?}");
    }
}

/// Something comes above a line while it is typed, or the line is scrolled away: the box keeps
/// the keyboard, and no letter is lost.
#[test]
fn nothing_takes_a_line_away_while_it_is_typed() {
    let update = || crate::update::UpdateInfo { version: "9.9.9".into(), url: "https://example.com".into() };
    type Change = fn(&mut Session);
    let comes: [(&str, Change); 9] = [
        ("not saved", |s| {
            s.app.workbench.save_ok = false;
            s.app.workbench.save_status = "Save failed: The file or folder is missing.".into();
        }),
        ("a banner", |_| {}),
        ("Merge", |s| s.app.workbench.selected_rows = [1, 2].into()),
        ("Replace", |s| s.app.workbench.show_replace = true),
        ("a finished job", |s| s.app.jobs.iter_mut().for_each(|j| j.status = JobStatus::Completed)),
        ("a save", |s| _ = s.app.workbench.save_typed()),
        ("a longer line above", |s| s.app.workbench.project.as_mut().unwrap().rows[0].text = LONG.repeat(3)),
        ("scrolled away", |s| s.scroll(pos2(800.0, 400.0), 3000.0)),
        ("a link import", |s| {
            let (tx, rx) = std::sync::mpsc::channel();
            std::mem::forget(tx);
            s.app.url_import_rx = Some(rx);
        }),
    ];
    for (size, scale) in SIZES {
        for long in [false, true] {
            for (what, come) in &comes {
                let dir = tempfile::tempdir().unwrap();
                let mut s = session(dir.path(), size, scale, ActiveTab::Review, true);
                if long {
                    s.app.workbench.project.as_mut().unwrap().rows[1].text = LONG.repeat(8);
                }
                s.app.workbench.editing_row = Some((1, String::new()));
                s.settle();
                let mut typed = String::new();
                for (n, letter) in ('a'..='z').enumerate() {
                    if n == 5 {
                        if *what == "a banner" {
                            s.app.update_available = Some(update());
                        }
                        come(&mut s);
                    }
                    typed.push(letter);
                    s.step(vec![egui::Event::Text(letter.into())], vec![]);
                    assert_eq!(s.app.workbench.editing_row, Some((1, typed.clone())), "{size}, long {long}, {what}");
                }
                assert_eq!(s.focused().as_deref(), Some("Text of the line"), "{size}, {what}");
                s.settle();
                let place = *s.places(&typed).last().unwrap_or_else(|| panic!("{size}, long {long}, {what}: the box is out of sight"));
                assert!(place.top() > 0.0 && place.bottom() < size.y - 100.0, "{size}, long {long}, {what}: {place:?}");
            }
        }
    }
}

/// Another voice goes away, and a job arrives: the keyboard stays with the one it was on.
#[test]
fn the_keyboard_stays_with_its_row_when_the_list_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), vec2(1380.0, 840.0), 1.0, ActiveTab::Review, true);
    s.settle();
    s.click(s.places("Bo").into_iter().find(|r| r.left() < 420.0).unwrap().center());
    s.press(egui::Key::End, Default::default());
    s.step(vec![egui::Event::Text("b".into())], vec![]);
    let project = s.app.workbench.project.as_mut().unwrap();
    project.names.merge(0, 1);
    project.rows.iter_mut().for_each(|r| r.speaker = r.speaker.saturating_sub(1));
    s.step(vec![egui::Event::Text("y".into())], vec![]);
    s.step(vec![], vec![]);
    let names = &s.app.workbench.project.as_ref().unwrap().names;
    assert_eq!(names[0], "Boby");

    let mut s = session(dir.path(), vec2(1380.0, 840.0), 1.0, ActiveTab::Transcribe, false);
    s.settle();
    let on = |s: &Session| s.context().memory(|m| m.focused()).and_then(|id| s.context().read_response(id)).map(|r| r.rect.center().y);
    for _ in 0..60 {
        s.press(egui::Key::Tab, Default::default());
        if s.focused().as_deref() == Some("Open") {
            break;
        }
    }
    let row = on(&s).expect("Open has the keyboard");
    let mut new = s.app.jobs[0].clone();
    new.id = "new".into();
    s.app.jobs.insert(0, new);
    s.settle();
    assert_eq!(s.focused().as_deref(), Some("Open"));
    assert_eq!(on(&s), Some(row + 54.0), "it went down with its row");
}

/// What the app says itself is written to fit. Only names, titles, paths and what others wrote
/// may end in ….
#[test]
fn no_text_of_our_own_is_cut_in_any_window() {
    let wrong = parking_lot::Mutex::new(Vec::new());
    on_every_page(&SIZES, |s, page| {
        s.settle();
        // The title of the project, where a file is, and what others called something.
        let named = |t: &String| t == "Bread Hour, Episode 12" || t.contains(":\\") || t.contains("very long title") || t.contains("remarkably long");
        wrong.lock().extend(s.cut_texts().into_iter().filter(|t| !named(t)).map(|t| format!("{page}: {t}")));
    });
    let mut wrong = wrong.into_inner();
    wrong.sort();
    assert_eq!(wrong, [""; 0]);
}

#[test]
fn every_text_in_the_projects_table_fits_the_smallest_window() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), SIZES[0].0, 1.0, ActiveTab::Transcribe, false);
    let mut job = s.app.jobs[0].clone();
    (job.title, job.duration_secs) = ("Example".into(), Some(99.0 * 3600.0));
    let mut shown = |job: &TranscriptionJobRecord, text: &str| {
        s.app.jobs = vec![job.clone()];
        s.settle();
        assert_eq!(s.cut_texts(), [""; 0]);
        assert!(!s.places(&format!("*{text}")).is_empty(), "{text} is not shown");
    };
    (job.status, job.progress) = (JobStatus::Running, 1.0);
    for stage in ["Transcribing chunk 1888/1888 (100%)", "Identifying speakers", "Loading Whisper model...", "Finding speech...", "Extracting audio…", "Separating voices", "Finalizing", "Waiting", ""] {
        job.stage = stage.into();
        shown(&job, &short::stage(stage));
    }
    // Longer than any column.
    for reason in short::every_reason() {
        (job.status, job.error) = (JobStatus::Failed, Some(short::example(reason)));
        shown(&job, reason);
    }
    (job.status, job.error, job.stage) = (JobStatus::Canceled, None, "Interrupted on previous close".into());
    shown(&job, "The app was closed");
    (job.status, job.stage) = (JobStatus::Completed, "Completed · 9999 words fixed".into());
    shown(&job, "9999 words fixed");
    job.stage = "Completed · no speech found".into();
    shown(&job, "No speech found");
    // The helpers beside them never transcribe anything.
    for model in crate::models::catalog().into_iter().filter(|m| m.backend.is_some()) {
        job.model_id = model.id.into();
        shown(&job, "Example");
    }
    for (diarize, translate) in [(true, false), (false, true), (false, false)] {
        (job.diarize, job.task_translate) = (diarize, translate);
        shown(&job, "Example");
    }
}
