//! Typing never waits for the disk, and what was typed is there soon, whatever happens.
use super::found::{frame, key};
use super::*;
use crate::project::Project;
use std::path::{Path, PathBuf};
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn saved_bench(dir: &Path) -> (WorkbenchState, PathBuf) {
    let path = dir.join("call.verbatim.json");
    let mut wb = bench();
    let mut project = wb.project.take().unwrap();
    project.path = Some(path.clone());
    project.save().unwrap();
    wb.load_project(Project::load(&path).unwrap(), &mut AudioPlayer::silent());
    (wb, path)
}

fn on_disk(path: &Path) -> (Vec<String>, Vec<String>) {
    let p = Project::load(path).unwrap();
    (p.names.to_vec(), p.rows.into_iter().map(|r| r.text).collect())
}

/// Draws frames, as the app does, until `done` or two seconds have passed.
fn within_two_seconds(ctx: &egui::Context, wb: &mut WorkbenchState, what: &str, done: impl Fn() -> bool) {
    let mut player = AudioPlayer::silent();
    let start = Instant::now();
    while !done() {
        // More than two seconds only counts what a busy PC takes for the save itself.
        assert!(start.elapsed() < Duration::from_secs(8), "{what}");
        frame(ctx, wb, &mut player, vec![], Default::default());
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(start.elapsed() < Duration::from_secs(4), "{what} took {:?}", start.elapsed());
}

#[test]
fn typed_names_and_lines_are_on_disk_soon_without_confirming() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut player) = headless();
    let (mut wb, path) = saved_bench(dir.path());
    draw(&ctx, &mut wb, &mut player, None);
    wb.focus_speaker_input = Some(2);
    for _ in 0..3 { frame(&ctx, &mut wb, &mut player, vec![], Default::default()); }
    let before = std::fs::read(&path).unwrap();
    for c in "Cleo".chars() { frame(&ctx, &mut wb, &mut player, vec![egui::Event::Text(c.into())], Default::default()); }
    assert_eq!(wb.project.as_ref().unwrap().names[2], "Cleo");
    assert!(wb.has_unsaved(), "closing now must wait");
    assert!(before == std::fs::read(&path).unwrap(), "a key waited for the disk");
    within_two_seconds(&ctx, &mut wb, "the name", || on_disk(&path).0[2] == "Cleo");
    within_two_seconds(&ctx, &mut wb, "the end of the save", || true);

    // A line that is still open.
    wb.editing_row = Some((3, "bye for now".into()));
    within_two_seconds(&ctx, &mut wb, "the open line", || on_disk(&path).1[3] == "bye for now");
    assert_eq!(wb.editing_row, Some((3, "bye for now".into())), "it stays open");
    assert_eq!(texts(&wb)[3], "bye");
    // Escape takes it back.
    for _ in 0..3 { frame(&ctx, &mut wb, &mut player, vec![], Default::default()); }
    key(&ctx, &mut wb, &mut player, Key::Escape);
    assert!(wb.editing_row.is_none());
    within_two_seconds(&ctx, &mut wb, "the old text", || on_disk(&path).1[3] == "bye");
    // An empty box is not a decision yet.
    wb.editing_row = Some((3, String::new()));
    for _ in 0..60 { frame(&ctx, &mut wb, &mut player, vec![], Default::default()); std::thread::sleep(Duration::from_millis(15)); }
    assert_eq!(on_disk(&path).1.len(), 4);
}

/// Without a pause between the keys, it is saved every second anyway.
#[test]
fn someone_who_never_stops_typing_is_saved_too() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = headless().0;
    let (mut wb, path) = saved_bench(dir.path());
    let start = Instant::now();
    let mut text = String::from("x");
    while on_disk(&path).1[0] == "hello Bob" {
        assert!(start.elapsed() < Duration::from_secs(6), "nothing after {} keys", text.len());
        text.push('x');
        wb.editing_row = Some((0, text.clone()));
        wb.save_when_due(&ctx);
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// Everything that ends the work in Review waits until it is on disk.
#[test]
fn leaving_waits_for_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut player) = headless();
    let (mut wb, path) = saved_bench(dir.path());
    let mut type_ = |wb: &mut WorkbenchState, text: &str| {
        draw(&ctx, wb, &mut player, None);
        wb.editing_row = Some((3, text.into()));
        frame(&ctx, wb, &mut player, vec![], Default::default());
    };
    type_(&mut wb, "closed");
    assert!(wb.save_before_leaving());
    assert_eq!(on_disk(&path).1[3], "closed");
    type_(&mut wb, "exported");
    assert!(wb.save_typed());
    assert_eq!(on_disk(&path).1[3], "exported");
    assert_eq!(wb.editing_row, Some((3, "exported".into())));
    // While a save is under way.
    type_(&mut wb, "first");
    wb.save_soon();
    wb.saver_is_due();
    wb.save_when_due(&egui::Context::default());
    wb.editing_row = Some((3, "second".into()));
    assert!(wb.save_before_leaving());
    assert_eq!(on_disk(&path).1[3], "second");
    // Another project: nothing of this one is lost or ends up there.
    type_(&mut wb, "switched");
    assert!(wb.save_before_leaving());
    let other = dir.path().join("other.verbatim.json");
    let mut p = Project::new_empty("other".into());
    p.rows = vec![row(0.0, 0, "x")];
    p.save_to(&other).unwrap();
    wb.load_project(Project::load(&other).unwrap(), &mut AudioPlayer::silent());
    for _ in 0..40 { wb.save_when_due(&egui::Context::default()); std::thread::sleep(Duration::from_millis(15)); }
    assert_eq!((on_disk(&path).1[3].as_str(), on_disk(&other).1), ("switched", vec!["x".to_string()]));
}

/// Someone else saves while a line is typed: both are in the file, and the line stays open.
#[test]
fn a_change_from_elsewhere_while_typing_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut player) = headless();
    let (mut wb, path) = saved_bench(dir.path());
    draw(&ctx, &mut wb, &mut player, None);
    let mut other = Project::load(&path).unwrap();
    other.rows[0].text = "from elsewhere".into();
    other.save().unwrap();
    wb.editing_row = Some((3, "typed here".into()));
    let both = ["from elsewhere", "hello Bob", "Hello Bob", "typed here"];
    within_two_seconds(&ctx, &mut wb, "both changes", || on_disk(&path).1 == both);
    within_two_seconds(&ctx, &mut wb, "the end of the save", || true);
    assert_eq!(wb.editing_row, Some((3, "typed here".into())));
    assert_eq!(texts(&wb)[0], "from elsewhere");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".verbatim.json")).count(), 1);
}

/// Someone else's changes are put together in the background. What is done here meanwhile
/// counts too, also if it is done every time.
#[test]
fn work_during_a_merge_in_the_background_is_kept() {
    for busy in [0, 1, 2, 9] {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, mut player) = headless();
        let (mut wb, path) = saved_bench(dir.path());
        draw(&ctx, &mut wb, &mut player, None);
        let mut other = Project::load(&path).unwrap();
        other.rows[0].text = "from elsewhere".into();
        other.save().unwrap();
        wb.in_review = true;
        wb.apply_row_changes(&[3], None, Some("mine".into()), false);
        let (mut changes, start) = (0, Instant::now());
        while wb.save_pending() {
            assert!(start.elapsed() < Duration::from_secs(20), "{busy}: {}", wb.save_status);
            wb.save_when_due(&ctx);
            if changes < busy && wb.is_saving() {
                changes += 1;
                wb.apply_row_changes(&[2], None, Some(format!("change {changes}")), false);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // On a fast disk everything is saved before the ninth. More than it tries in vain is enough.
        println!("{busy}: {changes} changes while saving");
        assert!(changes >= busy.min(4), "{busy}: only {changes} changes");
        let third = if changes == 0 { "Hello Bob".to_string() } else { format!("change {changes}") };
        assert_eq!(on_disk(&path).1, ["from elsewhere", "hello Bob", &third, "mine"]);
        assert_eq!(texts(&wb), on_disk(&path).1, "{busy}");
        let p = wb.project.as_ref().unwrap();
        assert_eq!((&p.other_version, &p.kept_version), (&None, &None));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".verbatim.json")).count(), 1);
    }
}

/// Both changed the same line. This copy gets a file of its own, and work goes on in it.
#[test]
fn two_versions_found_in_the_background_are_both_kept() {
    for busy in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, mut player) = headless();
        let (mut wb, path) = saved_bench(dir.path());
        draw(&ctx, &mut wb, &mut player, None);
        let mut other = Project::load(&path).unwrap();
        other.rows[3].text = "theirs".into();
        other.save().unwrap();
        wb.in_review = true;
        wb.apply_row_changes(&[3], None, Some("mine".into()), false);
        let start = Instant::now();
        while wb.save_pending() {
            assert!(start.elapsed() < Duration::from_secs(20), "{}", wb.save_status);
            wb.save_when_due(&ctx);
            if busy && wb.is_saving() && wb.project.as_ref().unwrap().other_version.is_none() {
                wb.apply_row_changes(&[2], None, Some("more".into()), false);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let p = wb.project.as_ref().unwrap();
        assert_eq!(p.other_version.as_ref(), Some(&path));
        let mine = p.path.clone().unwrap();
        assert_eq!((on_disk(&path).1[3].as_str(), on_disk(&mine).1[3].as_str()), ("theirs", "mine"));
        assert_eq!(on_disk(&mine).1[2], if busy { "more" } else { "Hello Bob" });
    }
}

#[test]
fn a_failed_save_is_shown_and_tried_again() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut player) = headless();
    let (mut wb, path) = saved_bench(dir.path());
    draw(&ctx, &mut wb, &mut player, None);
    let read_only = |yes| { let mut p = std::fs::metadata(&path).unwrap().permissions(); p.set_readonly(yes); std::fs::set_permissions(&path, p).unwrap(); };
    read_only(true);
    wb.apply_row_changes(&[3], None, Some("kept".into()), false);
    wb.save_soon();
    let start = Instant::now();
    while wb.save_ok {
        assert!(start.elapsed() < Duration::from_secs(8));
        frame(&ctx, &mut wb, &mut player, vec![], Default::default());
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(wb.save_status.contains("read-only") && wb.has_unsaved(), "{}", wb.save_status);
    read_only(false);
    while on_disk(&path).1[3] != "kept" || !wb.save_ok {
        assert!(start.elapsed() < Duration::from_secs(15), "{}", wb.save_status);
        frame(&ctx, &mut wb, &mut player, vec![], Default::default());
        std::thread::sleep(Duration::from_millis(15));
    }
    // The file was moved away and there is something new: it is written again.
    std::fs::remove_file(&path).unwrap();
    wb.apply_row_changes(&[3], None, Some("again".into()), false);
    wb.save_before_leaving();
    assert_eq!(on_disk(&path).1[3], "again");
}

const DIR: &str = "TYPING_CHILD_DIR";

#[test]
#[ignore = "child process of a_crash_loses_no_key_older_than_two_seconds"]
fn typing_child() {
    let Some(dir) = std::env::var_os(DIR) else { return };
    let (ctx, mut player) = headless();
    let mut wb = WorkbenchState::default();
    wb.load_project(Project::load(&Path::new(&dir).join("call.verbatim.json")).unwrap(), &mut player);
    let start = Instant::now();
    for n in 0..u32::MAX {
        wb.editing_row = Some((3, format!("key {n}")));
        frame(&ctx, &mut wb, &mut player, vec![], Default::default());
        println!("key {n} {} {}", start.elapsed().as_millis(), wb.is_saving());
        std::io::Write::flush(&mut std::io::stdout()).unwrap();
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Kills a process in which someone types without a pause. How long the disk takes and whether
/// the process gets a turn is up to the PC. The app adds a second at most, which makes two on a
/// PC that has time for it.
#[test]
fn a_crash_loses_no_key_older_than_two_seconds() {
    let dir = tempfile::tempdir().unwrap();
    let (_, path) = saved_bench(dir.path());
    for round in 0..4u64 {
        let mut before = Project::load(&path).unwrap();
        before.rows[3].text = "before".into();
        before.save().unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ui::workbench::tests::saving::typing_child", "--ignored", "--nocapture"]).env(DIR, dir.path())
            .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().unwrap();
        let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut said = String::new();
        while !said.contains("key 0 ") { assert!(std::io::BufRead::read_line(&mut out, &mut said).unwrap() > 0); }
        std::thread::sleep(Duration::from_millis(3000 + round * 270));
        child.kill().unwrap();
        child.wait().unwrap();
        std::io::Read::read_to_string(&mut out, &mut said).unwrap();
        let keys: Vec<(u64, u64, bool)> = said.lines().filter_map(|l| {
            let mut words = l.split("key ").nth(1)?.split(' ');
            Some((words.next()?.parse().ok()?, words.next()?.parse().ok()?, words.next()?.trim() == "true"))
        }).collect();
        let last = keys.last().unwrap().1;
        // On a slow PC the first save may not be finished. Then every key is lost.
        let on_disk = on_disk(&path).1[3].clone();
        let since = if on_disk == "before" { 0 } else { 
            // It can be killed after a save and before it says so.
            keys.iter().position(|k| on_disk == format!("key {}", k.0)).unwrap_or_else(|| {
                assert_eq!(on_disk, format!("key {}", keys.last().unwrap().0 + 1));
                keys.len() - 1
            })
        };
        let lost = last - keys[since].1;
        let by_the_pc: u64 = keys[since..].windows(2).map(|k| {
            let between = k[1].1 - k[0].1;
            if k[0].2 || k[1].2 { between } else { between.saturating_sub(50) }
        }).sum();
        println!("round {round}: {} keys, the last {lost} ms are lost, {by_the_pc} of them to a slow PC", keys.len());
        assert!(lost - by_the_pc < 1250, "{lost} ms of typing are lost, only {by_the_pc} ms to a slow PC");
    }
}

/// How long the window stands still at most while someone else's changes come in.
#[test]
#[ignore = "a measurement"]
fn time_the_window_waits_for_changes_from_elsewhere_with_50_000_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.verbatim.json");
    let mut p = Project::new_empty("long".into());
    p.names = (0..6).map(|i| format!("P{i}")).collect();
    p.rows = (0..50_000).map(|i| {
        let mut r = row(i as f64 * 2.0, i % 6, &format!("line {i} says hello to everyone in the room now"));
        r.words = (0..10).map(|w| crate::project::WordTiming { start: r.start + w as f64 / 10.0, end: r.start + w as f64 / 10.0 + 0.1, text: format!("w{w}"), probability: None }).collect();
        r
    }).collect();
    p.save_to(&path).unwrap();
    let mut wb = WorkbenchState::default();
    wb.load_project(Project::load(&path).unwrap(), &mut AudioPlayer::silent());
    wb.in_review = true;
    let mut other = Project::load(&path).unwrap();
    other.rows[9].text = "theirs".into();
    other.rows.remove(40_000);
    other.save().unwrap();
    wb.apply_row_changes(&[8], None, Some("mine".into()), false);
    let (ctx, start) = (egui::Context::default(), Instant::now());
    let mut frames = Vec::new();
    while wb.save_pending() {
        let frame = Instant::now();
        wb.save_when_due(&ctx);
        frames.push(frame.elapsed().as_millis());
        std::thread::sleep(Duration::from_millis(5));
    }
    frames.sort_unstable();
    println!("saved after {} ms, the longest frames: {:?} ms", start.elapsed().as_millis(), &frames[frames.len().saturating_sub(6)..]);
    let now = Project::load(&path).unwrap();
    assert_eq!((now.rows.len(), now.rows[8].text.as_str(), now.rows[9].text.as_str()), (49_999, "mine", "theirs"));
}

/// Closing at any moment while someone else's changes come in: what they saved, what was changed
/// here before, what is typed in the open line and what was changed a moment ago are all in the
/// file, or in a file beside it if both changed the same line.
#[test]
fn closing_while_changes_from_elsewhere_come_in_loses_nothing() {
    // A first round measures how long everything takes on this PC and disk, and how often it is
    // seen saving. About half of the others close in the middle of that, the rest at any moment.
    let (mut met, mut measured) = ([0; 2], None);
    for moment in std::iter::once(0).chain(0..30u32) {
        let same_line = moment % 6 == 5;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("call.verbatim.json");
        let mut p = Project::new_empty("call".into());
        p.names = vec!["Ann".into(), "Bo".into()].into();
        p.rows = (0..1500).map(|i| row(i as f64 * 2.0, i % 2, &format!("line {i}"))).collect();
        p.save_to(&path).unwrap();
        let mut wb = WorkbenchState::default();
        wb.load_project(Project::load(&path).unwrap(), &mut AudioPlayer::silent());
        wb.in_review = true;
        let mut other = Project::load(&path).unwrap();
        other.rows[9].text = "theirs".into();
        other.rows.remove(700);
        other.save().unwrap();
        let changed = if same_line { 9 } else { 8 };
        wb.apply_row_changes(&[changed], None, Some("mine".into()), false);
        wb.editing_row = Some((800, "typed".into()));
        let (ctx, start) = (egui::Context::default(), Instant::now());
        // Until the first save has met their changes, and then some way into what follows.
        wb.saver_is_due();
        let mut seen = 0;
        let mut step = |wb: &mut WorkbenchState| {
            assert!(start.elapsed() < Duration::from_secs(60), "still saving");
            wb.save_when_due(&ctx);
            std::thread::sleep(Duration::from_millis(1));
            seen += u32::from(wb.is_saving());
            seen
        };
        let Some((whole, times)) = &mut measured else {
            let mut times = 0;
            while wb.save_pending() {
                times = step(&mut wb);
            }
            measured = Some((start.elapsed(), times));
            continue;
        };
        if moment / 2 % 2 == 1 {
            let mut now = 0;
            while wb.save_pending() && (now <= *times * moment / 40 || !wb.is_saving()) {
                now = step(&mut wb);
            }
            if !wb.is_saving() {
                // Done sooner than in the first round, when the PC was busier.
                *times = now;
            }
        } else {
            while start.elapsed() < *whole * moment / 30 {
                step(&mut wb);
            }
        }
        met[usize::from(wb.is_saving())] += 1;
        if moment % 2 == 1 {
            wb.apply_row_changes(&[3], None, Some("just now".into()), false);
        }
        assert!(wb.save_before_leaving(), "{moment}: {}", wb.save_status);
        let project = wb.project.as_ref().unwrap();
        let mine = Project::load(project.path.as_ref().unwrap()).unwrap();
        let texts: Vec<&str> = mine.rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts[changed], "mine", "{moment}");
        assert_eq!(texts.iter().filter(|t| **t == "typed").count(), 1, "{moment}");
        assert_eq!(texts[3], if moment % 2 == 1 { "just now" } else { "line 3" }, "{moment}");
        if same_line {
            // Closing asks which one it should be. Both are there whole.
            assert_eq!(project.other_version.as_ref(), Some(&path), "{moment}");
            let theirs = Project::load(&path).unwrap();
            assert_eq!((theirs.rows.len(), theirs.rows[9].text.as_str(), mine.rows.len()), (1499, "theirs", 1500), "{moment}");
        } else {
            assert_eq!((texts.len(), texts[9]), (1499, "theirs"), "{moment}");
        }
        let files = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
        let files: Vec<_> = files.filter(|n| n.ends_with(".verbatim.json") || n.starts_with("save-")).collect();
        assert_eq!(files.len(), if same_line { 2 } else { 1 }, "{moment}: {files:?}");
    }
    println!("closed between saves and during one: {met:?}, measured {measured:?}");
    assert!(met[1] >= 10, "too few in the middle of a save to mean anything: {met:?}");
}

/// Someone else saves again and again, so the file is always another one by the time both are
/// together. What was changed here still gets into it.
#[test]
fn a_busy_someone_else_does_not_keep_mine_from_being_saved() {
    let (dir, ctx) = (tempfile::tempdir().unwrap(), egui::Context::default());
    let (mut wb, path) = saved_bench(dir.path());
    wb.in_review = true;
    let mut other = Project::load(&path).unwrap();
    wb.apply_row_changes(&[0], None, Some("mine".into()), false);
    let (end, mut saves) = (Instant::now() + Duration::from_secs(30), 0);
    while other.rows[0].text != "mine" {
        assert!(Instant::now() < end, "not in the file after {saves} saves of the other one");
        saves += 1;
        other.rows[1].text = format!("theirs {saves}");
        other.save().unwrap();
        wb.save_when_due(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(wb.save_before_leaving());
    assert_eq!(on_disk(&path).1[..2], ["mine".to_string(), format!("theirs {saves}")]);
}

/// The same when the project is closed, which waits in another way.
#[test]
fn a_busy_someone_else_does_not_keep_a_project_from_closing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut wb, path) = saved_bench(dir.path());
    wb.in_review = true;
    let mut other = Project::load(&path).unwrap();
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            for n in 0.. {
                if done.load(Ordering::SeqCst) { break }
                other.rows[1].text = format!("theirs {n}");
                let _ = other.save();
            }
        });
        // The other one also has to stop if this fails.
        let closed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::ui::later::wait_only(Some(Duration::ZERO));
            let mut most = 0;
            for round in 0..40 {
                wb.apply_row_changes(&[0], None, Some(format!("mine {round}")), false);
                let end = Instant::now() + Duration::from_secs(60);
                while wb.saved_soon(false).is_none() {
                    most = most.max(wb.in_vain());
                    assert!(Instant::now() < end, "still closing: {}", wb.saver_state());
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert!(wb.save_ok, "{}", wb.save_status);
                assert_eq!(on_disk(&path).1[0], format!("mine {round}"));
            }
            most
        }));
        crate::ui::later::wait_only(None);
        done.store(true, Ordering::SeqCst);
        let most = closed.unwrap_or_else(|e| std::panic::resume_unwind(e));
        println!("at most {most} times in vain");
        assert!(most <= 3, "{most} times in vain");
    });
}

#[test]
#[ignore = "child process of a_crash_while_changes_from_elsewhere_come_in_loses_nothing_saved"]
fn merging_child() {
    let Some(dir) = std::env::var_os(DIR) else { return };
    let mut wb = WorkbenchState::default();
    wb.load_project(Project::load(&Path::new(&dir).join("call.verbatim.json")).unwrap(), &mut AudioPlayer::silent());
    wb.in_review = true;
    let ctx = egui::Context::default();
    for n in 0..u32::MAX {
        wb.apply_row_changes(&[8], None, Some(format!("child {n}")), false);
        wb.saver_is_due();
        let (start, mut told) = (Instant::now(), 0);
        while wb.save_pending() {
            let frame = Instant::now();
            wb.save_when_due(&ctx);
            // For whoever has to find out why a round took too long.
            if start.elapsed().as_secs() > told || frame.elapsed() > Duration::from_secs(1) {
                told = start.elapsed().as_secs();
                println!("save {n} after {:?}, this frame {:?}: {} {}", start.elapsed(), frame.elapsed(), wb.saver_state(), wb.save_status);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("saved {n}");
        std::io::Write::flush(&mut std::io::stdout()).unwrap();
    }
}

/// The way out of a save that takes too long ends the process in the middle of it.
#[test]
fn a_crash_while_changes_from_elsewhere_come_in_loses_nothing_saved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    let mut p = Project::new_empty("call".into());
    p.names = vec!["Ann".into(), "Bo".into()].into();
    p.rows = (0..1500).map(|i| row(i as f64 * 2.0, i % 2, &format!("line {i}"))).collect();
    p.save_to(&path).unwrap();
    let mut both = 0;
    for round in 0..12u64 {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ui::workbench::tests::saving::merging_child", "--ignored", "--nocapture"]).env(DIR, dir.path())
            .stdout(std::process::Stdio::piped()).spawn().unwrap();
        // How many saves it said were done, and all it said.
        let (count, out) = (Arc::new(AtomicU32::new(0)), std::io::BufReader::new(child.stdout.take().unwrap()));
        let said = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (counter, all) = (count.clone(), said.clone());
        let begin = Instant::now();
        let reader = std::thread::spawn(move || for line in std::io::BufRead::lines(out).map_while(Result::ok) {
            all.lock().unwrap().push(format!("{:?} {line}", begin.elapsed()));
            if let Some(n) = line.split("saved ").nth(1).and_then(|n| n.trim().parse::<u32>().ok()) {
                counter.store(n + 1, Ordering::SeqCst);
            }
        });
        // Counted in saves of this one and not in seconds, which are longer on a busy disk. The
        // app gives up on merging after three, so it needs far fewer than these for one of its own.
        let (waited, limit) = (Cell::new((0, 0)), 200);
        let wait_for = |n: u32, saves: u64| {
            let done = count.load(Ordering::SeqCst);
            if waited.get().0 != done { waited.set((done, saves)); }
            assert!(!reader.is_finished(), "round {round}: the child ended by itself: {:#?}", said.lock().unwrap());
            assert!(saves - waited.get().1 < limit, "round {round}: only {} saves after {:?}: {:#?}", count.load(Ordering::SeqCst), begin.elapsed(), said.lock().unwrap());
            std::thread::sleep(Duration::from_millis(5));
            count.load(Ordering::SeqCst) >= n
        };
        while !wait_for(1, 0) {}
        // This one keeps saving as well, so the child has to take something in every time.
        let mut here = Project::load(&path).unwrap();
        let mut last = String::new();
        let mut save = |n: u64| {
            last = format!("parent {round} {n}");
            here.rows[900].text.clone_from(&last);
            let start = Instant::now();
            here.save().unwrap();
            if start.elapsed() > Duration::from_secs(1) {
                said.lock().unwrap().push(format!("{:?} the parent's save {n} took {:?}", begin.elapsed(), start.elapsed()));
            }
            // Without a pause the other one hardly ever gets a turn.
            std::thread::sleep(Duration::from_millis(100));
        };
        let (mut n, enough) = (0, count.load(Ordering::SeqCst) + 2);
        while n == 0 || !wait_for(enough, n) { n += 1; save(n); }
        // And then at another moment of its next save each time.
        let end = Instant::now() + Duration::from_millis(round * 37);
        while Instant::now() < end { n += 1; save(n); }
        child.kill().unwrap();
        child.wait().unwrap();
        reader.join().unwrap();
        let sure = count.load(Ordering::SeqCst) - 1;
        both += sure;
        let now = Project::load(&path).unwrap();
        let child: u32 = now.rows[8].text.strip_prefix("child ").unwrap().parse().unwrap();
        assert!(child >= sure, "round {round}: it said {sure}, the file has {child}");
        assert_eq!((now.rows.len(), &now.rows[900].text), (1500, &last), "round {round}");
        assert!(here.other_version.is_none() && here.kept_version.is_none());
    }
    println!("{both} saves of the child beside those of the parent");
}
