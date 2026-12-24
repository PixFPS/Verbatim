//! Fourth test round: what is lost when saving, closing and copying meet something odd.
use super::*;
use crate::audio::recording_file::RecordingWriter;
use std::time::Duration;

/// How loud a copy is, to tell whose sound is in it.
fn first_sample(wav: &std::path::Path) -> f32 {
    let mut reader = hound::WavReader::open(wav).unwrap();
    let first = reader.samples::<i16>().next().unwrap().unwrap();
    f32::from(first) / 32767.0
}

/// Two recordings that the full disk took neither of. "Save a Copy" is offered for the one that
/// the dialog names, and has to be that one.
#[test]
fn a_copy_of_a_recording_that_is_only_in_memory_is_the_one_the_dialog_names() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), vec2(1200.0, 800.0), 1.0, ActiveTab::Record, false);
    // Nothing can be written below a file.
    std::fs::write(dir.path().join("full"), "x").unwrap();
    s.app.recovery.look_in(dir.path().join("full"));
    let loud = [("Interview Ann", 0.25f32), ("Interview Bo", 0.75f32)];
    for (title, level) in loud {
        s.app.recovery.keep_in_memory(title, vec![level; 32_000], None);
    }
    let mut copies = vec![];
    for n in 0..2 {
        let Err(unsaved) = s.app.safe_to_close() else { break };
        let Unsaved::Recording { title, .. } = &unsaved else { panic!("{unsaved:?}") };
        let title = title.clone();
        let dest = dir.path().join(format!("copy {n}.wav"));
        s.app.save_copy(&unsaved, dest.clone(), |_, saved| saved.unwrap());
        s.app.finish_behind(Duration::from_secs(60));
        copies.push((title, first_sample(&dest)));
    }
    println!("{copies:?}");
    for (title, level) in loud {
        let copy = copies.iter().find(|(name, _)| name == title).unwrap_or_else(|| panic!("{title} was never offered: {copies:?}"));
        assert!((copy.1 - level).abs() < 0.01, "the copy called {title} has another recording in it: {copies:?}");
    }
}

/// While a copy of one recording is written, the job of another fails. That one is still only in
/// memory after it.
#[test]
fn a_copy_of_one_recording_never_lets_go_of_another() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), vec2(1200.0, 800.0), 1.0, ActiveTab::Record, false);
    std::fs::write(dir.path().join("full"), "x").unwrap();
    s.app.recovery.look_in(dir.path().join("full"));
    // Both wait for their jobs, which couldn't save the audio yet.
    let gone = |n: &str| dir.path().join(n).join("audio.wav").to_string_lossy().into_owned();
    s.app.recovery.pretend_held("Ann", &gone("ann"), vec![0.25; 32_000]);
    s.app.recovery.pretend_held("Bo", &gone("bo"), vec![0.75; 32_000]);
    let unsaved = s.app.safe_to_close().unwrap_err();
    let dest = dir.path().join("copy.wav");
    crate::ui::later::wait_only(Some(Duration::ZERO));
    s.app.save_copy(&unsaved, dest.clone(), |_, saved| saved.unwrap());
    s.app.recovery.job_failed(&gone("bo"));
    s.app.finish_behind(Duration::from_secs(60));
    crate::ui::later::wait_only(None);
    let copied = first_sample(&dest);
    let left = s.app.recovery.levels_in_memory();
    assert_eq!(left.len(), 1);
    assert!((left[0] - copied).abs() > 0.1, "the copy has {copied}, and so has what is still in memory: {left:?}. The other one is gone");
}

/// Somebody else saves all the time. A change here is written after a few tries, also if the
/// app had just looked at the file by itself, which it does as soon as they saved.
#[test]
fn a_busy_someone_else_does_not_keep_mine_from_being_saved_after_the_app_looked_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    let mut p = Project::new_empty("call".into());
    p.names = vec!["Ann".into()].into();
    p.rows = (0..20).map(|i| TranscriptRow { start: i as f64, end: i as f64 + 1.0, text: format!("line {i}"), speaker: 0, source: "audio".into(), needs_review: false, words: vec![] }).collect();
    p.save_to(&path).unwrap();
    let mut wb = WorkbenchState::default();
    wb.load_project(Project::load(&path).unwrap(), &mut AudioPlayer::silent());
    let mut other = Project::load(&path).unwrap();
    let ctx = Context::default();
    crate::ui::later::wait_only(Some(Duration::ZERO));
    wb.apply_row_changes(&[0], None, Some("mine".into()), false);
    // As `follow_changes_elsewhere` does.
    wb.save_now();
    let (start, mut saves) = (std::time::Instant::now(), 0);
    while other.rows[0].text != "mine" && start.elapsed() < Duration::from_secs(15) {
        saves += 1;
        other.rows[1].text = format!("theirs {saves}");
        other.save().unwrap();
        wb.save_when_due(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    crate::ui::later::wait_only(None);
    assert_eq!(other.rows[0].text, "mine", "not in the file after {saves} saves of the other one");
}

/// Names a person can give a project, and what the files of it are called then.
#[test]
fn odd_titles_give_files_that_can_be_written() {
    use crate::project::export::{export_new, ExportFormat, ExportOptions};
    let dir = tempfile::tempdir().unwrap();
    let long = "Ein sehr langer Titel mit ü ".repeat(20);
    let titles = ["CON", "nul.txt", "aux ", "a/b\\c:d*e?f\"g<h>i|j", "...", " ", "", "Call.", "COM¹", "مقابلة مع سارة", "ראיון: 12", "👩‍💻 日本語", "tab\there", "line\nbreak", &long, "\u{202E}gpj.exe", "a\u{0}b", "CONIN$"];
    let mut bad = vec![];
    for title in titles {
        let mut p = Project::new_empty(title.into());
        p.names = vec!["Ann".into()].into();
        p.rows.push(TranscriptRow { start: 0.0, end: 1.0, text: "hello".into(), speaker: 0, source: "audio".into(), needs_review: false, words: vec![] });
        let stem = crate::worker::file_stem_for(title);
        println!("{title:?} -> {stem:?}");
        for &format in ExportFormat::ALL {
            match export_new(&p, dir.path(), &stem, &ExportOptions { format, ..Default::default() }) {
                Ok(path) if std::fs::read_dir(dir.path()).unwrap().flatten().any(|e| Some(e.file_name().as_os_str()) == path.file_name()) => {}
                other => bad.push(format!("{title:?}: {other:?}")),
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// A crash in the middle of a recording, then a start: it is offered whole, once, and discarding
/// or recovering is possible while the disk has only half of the last sample.
#[test]
fn a_recording_cut_in_the_middle_of_a_sample_comes_back() {
    let root = tempfile::tempdir().unwrap();
    let samples = std::sync::Arc::new(parking_lot::Mutex::new(vec![0.5; 32_000]));
    let dir = RecordingWriter::start(root.path(), "Cut", samples).finish().dir.clone();
    let audio = crate::audio::recording_file::audio_path(&dir);
    let len = std::fs::metadata(&audio).unwrap().len();
    std::fs::OpenOptions::new().write(true).open(&audio).unwrap().set_len(len - 3).unwrap();
    std::fs::write(dir.join("recording.json"), [0u8; 200]).unwrap();
    let found = crate::audio::recording_file::find_unfinished(root.path());
    assert_eq!(found.len(), 1);
    assert_eq!(crate::audio::recording_file::RecordingFile::claim(&dir).unwrap().read_samples().unwrap().len(), 31_998);
}

/// A long project in two places, and the other one saves again `pause` after each save, as when
/// someone types there without a stop. How long a change here takes to get into the file, how
/// often the other one saved until then, and how long its slowest save took.
fn long_project_beside_someone_typing(lines: usize, looked: bool, pause: Option<Duration>) -> (Option<Duration>, u32, Duration) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    let mut p = Project::new_empty("call".into());
    p.names = vec!["Ann".into()].into();
    p.rows = (0..lines).map(|i| TranscriptRow { start: i as f64, end: i as f64 + 1.0, text: format!("line {i} with a few more words in it"), speaker: 0, source: "audio".into(), needs_review: false, words: vec![] }).collect();
    p.save_to(&path).unwrap();
    let mut wb = WorkbenchState::default();
    wb.load_project(Project::load(&path).unwrap(), &mut AudioPlayer::silent());
    let mut other = Project::load(&path).unwrap();
    let ctx = Context::default();
    crate::ui::later::wait_only(Some(Duration::from_millis(200)));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let typing = pause.map(|pause| {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let (mut n, mut slowest) = (0, Duration::ZERO);
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                n += 1;
                other.rows[1].text = format!("theirs {n}");
                let start = std::time::Instant::now();
                other.save().unwrap();
                slowest = slowest.max(start.elapsed());
                std::thread::sleep(pause);
            }
            (n, slowest)
        })
    });
    std::thread::sleep(Duration::from_millis(300));
    wb.project.as_mut().unwrap().rows[0].text = "mine".into();
    let start = std::time::Instant::now();
    if looked { let _ = wb.save_now(); } else { wb.save_at_once(); }
    let mut came = None;
    while came.is_none() && start.elapsed() < Duration::from_secs(40) {
        wb.save_when_due(&ctx);
        if !wb.save_pending() && wb.save_ok {
            came = Some(start.elapsed());
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let (n, slowest) = typing.map_or((0, Duration::ZERO), |t| t.join().unwrap());
    if came.is_some() {
        assert_eq!(Project::load(&path).unwrap().rows[0].text, "mine");
    }
    (came, n, slowest)
}

#[test]
#[ignore = "a measurement"]
fn how_long_a_long_project_waits_beside_someone_typing() {
    let second = Some(Duration::from_secs(1));
    for lines in [500, 5000] {
        std::thread::scope(|s| {
            for (what, looked, pause) in [("nobody else", false, None), ("after an edit", false, second), ("after the app looked by itself", true, second)] {
                s.spawn(move || println!("{lines} lines, {what}: {:?}", long_project_beside_someone_typing(lines, looked, pause)));
            }
        });
    }
}

#[test]
#[ignore = "a measurement"]
fn how_long_a_save_takes_by_length() {
    for lines in [5_000, 10_000, 20_000, 50_000] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("call.verbatim.json");
        let mut p = Project::new_empty("call".into());
        p.names = vec!["Ann".into()].into();
        p.rows = (0..lines).map(|i| TranscriptRow { start: i as f64, end: i as f64 + 1.0, text: format!("line {i} with a few more words in it"), speaker: 0, source: "audio".into(), needs_review: false, words: vec![] }).collect();
        let timed = |what: &str, start: std::time::Instant| println!("{lines} lines, {what}: {:?}", start.elapsed());
        let start = std::time::Instant::now();
        let text = serde_json::to_vec_pretty(&p).unwrap();
        timed("only as text", start);
        println!("{lines} lines: {} KB", text.len() / 1024);
        let start = std::time::Instant::now();
        p.save_to(&path).unwrap();
        timed("first save", start);
        let start = std::time::Instant::now();
        let mut p = Project::load(&path).unwrap();
        timed("load", start);
        for _ in 0..2 {
            p.rows[0].text.push('x');
            let start = std::time::Instant::now();
            p.save().unwrap();
            timed("save after an edit", start);
        }
        let mut wb = WorkbenchState::default();
        wb.load_project(Project::load(&path).unwrap(), &mut AudioPlayer::silent());
        wb.project.as_mut().unwrap().rows[0].text = "mine".into();
        let start = std::time::Instant::now();
        wb.save_at_once();
        while wb.save_pending() {
            wb.save_when_due(&Context::default());
            std::thread::sleep(Duration::from_millis(5));
        }
        timed("save in Review", start);
    }
}

/// The project code of 0.1.16 in a program of its own (`T4_OLD`): it has the project open, and
/// changes a line and saves once `between` is done here.
fn beside_0_1_16(path: &std::path::Path, line: usize, text: &str, between: impl FnOnce()) -> String {
    use std::io::{BufRead, Write};
    let mut old = std::process::Command::new(std::env::var("T4_OLD").unwrap())
        .arg(path).arg(line.to_string()).arg(text)
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut said = String::new();
    std::io::BufReader::new(old.stdout.take().unwrap()).read_line(&mut said).unwrap();
    between();
    old.stdin.take().unwrap().write_all(b"\n").unwrap();
    assert!(old.wait().unwrap().success());
    said
}

#[test]
#[ignore = "needs T4_OLD"]
fn a_project_open_in_0_1_16_and_here_loses_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    std::fs::write(dir.path().join("track_1.wav"), "x").unwrap();
    let mut p = Project::new_empty("Gespräch مرحبا".into());
    p.names = vec!["Ann".into(), "Bo".into()].into();
    p.audio_sources = [("audio".to_string(), dir.path().join("track_1.wav"))].into();
    p.rows = (0..10).map(|i| TranscriptRow { start: i as f64, end: i as f64 + 1.0, text: format!("line {i}"), speaker: i % 2, source: "audio".into(), needs_review: false, words: vec![] }).collect();
    p.save_to(&path).unwrap();
    let all = || {
        let mut texts = Vec::new();
        for file in std::fs::read_dir(dir.path()).unwrap().flatten().map(|f| f.path()) {
            if file.to_string_lossy().ends_with(".verbatim.json") {
                let p = Project::load(&file).unwrap();
                texts.push((file.file_name().unwrap().to_string_lossy().into_owned(), p.names.len(), p.rows.into_iter().map(|r| r.text).collect::<Vec<_>>()));
            }
        }
        texts
    };
    let mut here = Project::load(&path).unwrap();
    // 0.1.16 saves while this copy has a change that isn't saved.
    let said = beside_0_1_16(&path, 5, "from 0.1.16", || ());
    println!("0.1.16 says {said}");
    here.rows[2].text = "from here".into();
    println!("{:?} {:?}", here.save().unwrap(), all());
    // 0.1.16 has it open from before this copy's save, and saves over it.
    let mut here = Project::load(&path).unwrap();
    beside_0_1_16(&path, 6, "from 0.1.16 too", || {
        here.rows[3].text = "saved here before".into();
        here.save().unwrap();
    });
    println!("after 0.1.16 saved over it: {:?}", all());
    here.rows[4].text = "and after".into();
    println!("{:?} {:?}", here.save().unwrap(), all());
    let everything = format!("{:?}", all());
    for text in ["from 0.1.16\"", "from here", "from 0.1.16 too", "saved here before", "and after"] {
        assert!(everything.contains(text), "{text} is lost");
    }
}
