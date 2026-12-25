//! Third test round: two editors on one project, saving in the background while both type.
use super::*;
use std::path::Path;

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % n
    }
}

const LINES: usize = 12;

fn open(path: &Path) -> WorkbenchState {
    let mut wb = WorkbenchState::default();
    wb.load_project(Project::load(path).unwrap(), &mut AudioPlayer::silent());
    wb.in_review = true;
    wb
}

fn project_file(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("call.verbatim.json");
    let mut p = Project::new_empty("call".into());
    p.names = (0..4).map(|i| format!("P{i}")).collect();
    p.rows = (0..LINES).map(|i| row(i as f64 * 2.0, (i % 2) * 2 + i / 2 % 2, &format!("base{i}"))).collect();
    p.expected_speakers = 4;
    p.save_to(&path).unwrap();
    path
}

/// The lines (text, voice, reviewed) that belong to one of the two, by their place in the start.
fn lines_of(p: &Project, who: usize) -> Vec<(usize, String, String, bool)> {
    p.rows.iter().map(|r| ((r.start / 2.0) as usize, r)).filter(|(i, _)| i % 2 == who)
        .map(|(i, r)| (i, r.text.clone(), p.names[r.speaker][..2].to_string(), r.needs_review)).collect()
}

/// Each edits only lines and voices of their own, so nobody may ever be asked, and nothing of
/// the other's may change by typing, Undo, Redo or a save.
fn two_editors(seed: u64, saved: &std::sync::atomic::AtomicUsize) -> Result<(), String> {
    let mut rng = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let dir = tempfile::tempdir().unwrap();
    let path = project_file(dir.path());
    let ctx = egui::Context::default();
    let mut both = [open(&path), open(&path)];
    let mut log: Vec<String> = vec![];
    let fail = |what: String, log: &[String]| Err(format!("seed {seed}: {what}\n{}", log.join("\n")));
    for step in 0..70 {
        let who = rng.below(2);
        let wb = &mut both[who];
        let others = lines_of(wb.project.as_ref().unwrap(), 1 - who);
        let mine: Vec<usize> = wb.project.as_ref().unwrap().rows.iter().enumerate().filter(|(_, r)| (r.start / 2.0) as usize % 2 == who).map(|(i, _)| i).collect();
        let op = rng.below(15);
        let mut saves = false;
        match op {
            0 | 1 if !mine.is_empty() => {
                let at = mine[rng.below(mine.len())];
                wb.commit_edit();
                // It may have moved.
                if wb.project.as_ref().unwrap().rows.len() > at { wb.editing_row = wb.project.as_ref().unwrap().rows.get(at).filter(|r| (r.start / 2.0) as usize % 2 == who).map(|_| (at, format!("t{step}"))); }
            }
            2 if !mine.is_empty() => { wb.commit_edit(); }
            3 if !mine.is_empty() => { wb.apply_row_changes(&[mine[rng.below(mine.len())]], Some(who * 2 + rng.below(2)), None, false); }
            4 => {
                let v = who * 2 + rng.below(2);
                wb.project.as_mut().unwrap().names[v] = format!("P{v}n{step}");
                wb.save_soon();
            }
            5 | 6 => { wb.undo(); }
            7 => { wb.redo(); }
            8 if mine.len() > 2 => { wb.editing_row = None; wb.delete_row(mine[rng.below(mine.len())]); }
            9 | 10 => { wb.saver_is_due(); wb.save_when_due(&ctx); saves = true; }
            11 => { wb.save_when_due(&ctx); saves = true; }
            12 => { wb.finish_saving(); saves = true; }
            13 => { wb.save_typed(); saves = true; }
            14 if rng.below(3) == 0 => { if !wb.save_before_leaving() { return fail(format!("not saved: {}", wb.save_status), &log); } *wb = open(&path); saves = true; }
            _ => {}
        }
        log.push(format!("{step}: {who} does {op}, open {:?}, lines {:?}", wb.editing_row, wb.project.as_ref().unwrap().rows.iter().map(|r| (r.start / 2.0) as usize).collect::<Vec<_>>()));
        let p = wb.project.as_ref().unwrap();
        if p.other_version.is_some() { return fail("asked which version".into(), &log); }
        if p.kept_version.is_some() { return fail("kept a version".into(), &log); }
        if saves { saved.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
        else if lines_of(p, 1 - who) != others { return fail(format!("changed the other's lines\n{others:?}\n{:?}", lines_of(p, 1 - who)), &log); }
        // Lines stay in order and nobody's is there twice.
        if p.rows.windows(2).any(|w| w[0].start >= w[1].start) { return fail(format!("order {:?}", p.rows.iter().map(|r| r.start).collect::<Vec<_>>()), &log); }
        if let Some((at, text)) = &wb.editing_row {
            if p.rows.get(*at).is_none_or(|r| (r.start / 2.0) as usize % 2 != who) { return fail(format!("{text} is open in another line"), &log); }
        }
    }
    let mut want = vec![];
    for (who, wb) in both.iter_mut().enumerate() {
        wb.commit_edit();
        want.push((lines_of(wb.project.as_ref().unwrap(), who), wb.project.as_ref().unwrap().names[who * 2..who * 2 + 2].to_vec()));
    }
    for round in 0..4 {
        if !both[round % 2].save_project() { return fail(format!("not saved: {}", both[round % 2].save_status), &log); }
    }
    let file = Project::load(&path).unwrap();
    for (who, (lines, names)) in want.iter().enumerate() {
        for (what, p) in [("file", &file), ("first", both[0].project.as_ref().unwrap()), ("second", both[1].project.as_ref().unwrap())] {
            if lines_of(p, who) != *lines || p.names[who * 2..who * 2 + 2] != names[..] {
                return fail(format!("{what} has for {who}\n{:?} {:?}, not\n{lines:?} {names:?}", lines_of(p, who), &p.names[..]), &log);
            }
        }
    }
    Ok(())
}

#[test]
fn two_editors_that_save_in_the_background_lose_nothing_of_each_other() {
    let seeds: u64 = std::env::var("SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(120);
    let saved = std::sync::atomic::AtomicUsize::new(0);
    let first: u64 = std::env::var("FIRST_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let next = std::sync::atomic::AtomicU64::new(first);
    let bad = std::sync::Mutex::new(vec![]);
    std::thread::scope(|s| for _ in 0..6 {
        s.spawn(|| loop {
            let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if seed >= first + seeds { return }
            if let Err(e) = two_editors(seed, &saved) { bad.lock().unwrap().push(e); }
        });
    });
    let bad = bad.into_inner().unwrap();
    println!("{seeds} histories, {} saves", saved.into_inner());
    assert!(bad.is_empty(), "{} of {seeds}, the shortest:\n{}", bad.len(), bad.iter().min_by_key(|b| b.len()).unwrap());
}

/// One window stays open while the project is opened, changed and closed `times` times
/// elsewhere. Then the window takes back a change it saved before.
fn undo_after_others_saved(times: usize) -> (String, Option<std::path::PathBuf>, bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = project_file(dir.path());
    let mut wb = open(&path);
    wb.in_review = false;
    wb.apply_row_changes(&[0], None, Some("mistake".into()), false);
    for i in 0..times {
        let mut other = Project::load(&path).unwrap();
        other.rows[1 + i % 10].text = format!("other {i}");
        other.save().unwrap();
    }
    wb.undo();
    let p = wb.project.as_ref().unwrap();
    let text = Project::load(&path).unwrap().rows[0].text.clone();
    (text, p.kept_version.clone(), p.other_version.is_some())
}

#[test]
fn undo_counts_however_often_the_project_was_saved_elsewhere() {
    for times in [1, 14, 15, 16, 17, 40] {
        assert_eq!(undo_after_others_saved(times), ("base0".into(), None, false), "after {times} saves elsewhere");
    }
}

/// Two copies each add a line at the same place, as when both take back a deletion or an
/// extension splits lines. Lines go by time.
#[test]
fn lines_that_two_copies_add_at_one_place_are_in_order() {
    for first in [2.0, 4.0] {
        let dir = tempfile::tempdir().unwrap();
        let path = project_file(dir.path());
        let mut p = Project::load(&path).unwrap();
        p.rows.drain(1..3);
        p.save().unwrap();
        let (mut one, mut two) = (Project::load(&path).unwrap(), Project::load(&path).unwrap());
        one.rows.insert(1, row(first, 0, "one"));
        two.rows.insert(1, row(6.0 - first, 2, "two"));
        one.save().unwrap();
        two.save().unwrap();
        let starts: Vec<_> = Project::load(&path).unwrap().rows.iter().map(|r| r.start).take(4).collect();
        assert_eq!(starts, [0.0, 2.0, 4.0, 6.0], "the first to save added the line at {first}");
    }
}

/// Each step of Review with 50,000 lines of ten words, and a check that it did what it says.
#[test]
#[ignore = "a measurement"]
fn time_of_every_step_with_50_000_lines() {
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
    let time = |what: &str, act: &mut dyn FnMut()| { let t = Instant::now(); act(); println!("{what}: {:.0} ms", t.elapsed().as_secs_f64() * 1e3); };
    use std::time::Instant;
    let mut wb = WorkbenchState::default();
    time("open", &mut || wb = open(&path));
    let text = |wb: &WorkbenchState, i: usize| wb.project.as_ref().unwrap().rows[i].text.clone();
    time("edit one line", &mut || { wb.apply_row_changes(&[25_000], None, Some("changed".into()), false); });
    time("undo it", &mut || { wb.undo(); });
    assert!(text(&wb, 25_000).starts_with("line 25000"));
    time("delete a line", &mut || { wb.delete_row(100); });
    time("undo it", &mut || { wb.undo(); });
    time("replace in all", &mut || { wb.search_query = "hello".into(); wb.replace_with = "bye".into(); wb.replace_all_matches(); });
    assert!((0..50_000).all(|i| text(&wb, i).contains("bye")));
    time("undo it", &mut || { wb.undo(); });
    assert!((0..50_000).all(|i| text(&wb, i).contains("hello")));
    // The whole text of every second line, so those lines go.
    for i in (0..50_000).step_by(2) { wb.project.as_mut().unwrap().rows[i].text = "um".into(); }
    time("replace in all, which empties half of them", &mut || { wb.search_query = "um".into(); wb.replace_with.clear(); wb.replace_all_matches(); });
    assert_eq!(wb.project.as_ref().unwrap().rows.len(), 25_000);
    time("undo it", &mut || { wb.undo(); });
    assert_eq!(wb.project.as_ref().unwrap().rows.len(), 50_000);
    wb.search_query.clear();
    time("merge two voices", &mut || { wb.merge_duplicate_speaker(5, 0); });
    time("undo it", &mut || { wb.undo(); });
    assert_eq!(wb.project.as_ref().unwrap().names.len(), 6);
    time("merge half of the lines", &mut || { wb.selected_rows = (0..25_000).collect(); wb.merge_selected_rows(); });
    assert_eq!(wb.project.as_ref().unwrap().rows.len(), 25_001);
    time("undo it", &mut || { wb.undo(); });
    time("save", &mut || { wb.apply_row_changes(&[7], None, Some("mine".into()), false); assert!(wb.save_project()); });
    let mut other = Project::load(&path).unwrap();
    other.rows[9].text = "theirs".into();
    other.rows.remove(40_000);
    other.save().unwrap();
    time("save with someone else's changes", &mut || { wb.apply_row_changes(&[8], None, Some("mine too".into()), false); assert!(wb.save_project()); });
    assert_eq!([text(&wb, 7), text(&wb, 8), text(&wb, 9)], ["mine", "mine too", "theirs"]);
    assert_eq!(wb.project.as_ref().unwrap().rows.len(), 49_999);
}
