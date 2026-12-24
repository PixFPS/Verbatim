//! One project open in several copies. Whatever they do, no saved work is lost.
use super::*;
use crate::audio::player::AudioPlayer;
use crate::ui::workbench::WorkbenchState;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

fn line(i: usize) -> TranscriptRow {
    TranscriptRow {
        start: i as f64 * 2.0,
        end: i as f64 * 2.0 + 1.3333333,
        text: format!("line {i}"),
        speaker: i % 3,
        source: "audio".into(),
        needs_review: i.is_multiple_of(4),
        words: vec![WordTiming { start: i as f64 * 2.0, end: i as f64 * 2.0 + 0.7, text: "line".into(), probability: None }],
    }
}

fn project(path: &Path, lines: usize) -> Project {
    let mut p = Project::new_empty("call".into());
    p.names = vec!["Ann".into(), "Bo".into(), "Cy".into()].into();
    p.rows = (0..lines).map(line).collect();
    p.path = Some(path.into());
    p.save().unwrap();
    p
}

fn bench(path: &Path) -> WorkbenchState {
    let mut wb = WorkbenchState::default();
    wb.load_project(Project::load(path).unwrap(), &mut AudioPlayer::silent());
    wb
}

fn p(wb: &mut WorkbenchState) -> &mut Project {
    wb.project.as_mut().unwrap()
}

fn setup() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    project(&path, 10);
    (dir, path)
}

/// As versions before this one save: whatever they have, without the mark.
fn save_like_an_old_version(p: &Project, path: &Path) {
    fs::write(path, serde_json::to_string_pretty(p).unwrap()).unwrap();
}

#[test]
fn changes_to_different_things_are_merged() {
    let (_dir, path) = setup();
    let (mut a, mut b) = (bench(&path), bench(&path));
    a.apply_row_changes(&[2], None, Some("from a".into()), false);
    p(&mut a).names[0] = "Anna".into();
    assert!(a.save_project());
    // B has not seen any of it.
    p(&mut b).title = "from b".into();
    b.apply_row_changes(&[2], Some(0), None, false);
    b.editing_row = Some((7, "  ".into()));
    assert!(b.commit_edit().is_some());
    assert!(a.save_project());
    let now = Project::load(&path).unwrap();
    assert_eq!((now.title.as_str(), now.names[0].as_str(), now.rows.len()), ("from b", "Anna", 9));
    assert_eq!((now.rows[2].text.as_str(), now.rows[2].speaker), ("from a", 0));
    assert_eq!(p(&mut a).rows, now.rows);
    assert_eq!(p(&mut a).other_version, None);
}

#[test]
fn a_copy_without_changes_takes_over_the_newer_file_and_keeps_its_place() {
    let (_dir, path) = setup();
    let (mut a, mut b) = (bench(&path), bench(&path));
    b.apply_row_changes(&[5], None, Some("mine".into()), false);
    a.save_project();
    b.selected_rows = [5, 6].into();
    a.editing_row = Some((1, String::new()));
    a.commit_edit();
    a.apply_row_changes(&[8], None, Some("from a".into()), false);
    let written = fs::read(&path).unwrap();
    assert!(b.save_project());
    assert_eq!(fs::read(&path).unwrap(), written, "only looked");
    assert_eq!(b.took_over, Some(Saved::Loaded));
    assert_eq!(b.selected_rows, [4, 5].into(), "the same lines");
    b.undo().unwrap();
    let texts: Vec<_> = Project::load(&path).unwrap().rows.into_iter().map(|r| r.text).collect();
    assert_eq!(texts, ["line 0", "line 2", "line 3", "line 4", "line 5", "line 6", "line 7", "line 8", "from a"]);
    assert!(b.undo_stack.is_empty());
}

#[test]
fn what_is_being_typed_is_never_put_over_a_newer_line() {
    let (dir, path) = setup();
    let (mut a, mut b) = (bench(&path), bench(&path));
    b.editing_row = Some((3, "typed by b".into()));
    a.apply_row_changes(&[3], None, Some("from a".into()), false);
    b.save_project();
    let other = p(&mut b).other_version.clone();
    assert_eq!(other, Some(path.clone()), "someone has to choose");
    assert_eq!(Project::load(&path).unwrap().rows[3].text, "from a");
    assert_eq!(Project::load(&dir.path().join("call.version-2.verbatim.json")).unwrap().rows[3].text, "typed by b");
}

#[test]
fn choosing_my_version_keeps_the_other_as_a_file() {
    let (_dir, path) = setup();
    let (mut a, mut b) = (bench(&path), bench(&path));
    a.apply_row_changes(&[3], None, Some("from a".into()), false);
    b.apply_row_changes(&[3], None, Some("from b".into()), false);
    let mine = p(&mut b).path.clone().unwrap();
    let kept = p(&mut b).swap_versions().unwrap();
    assert!(!mine.exists() && !backup_path(&mine).exists(), "it is the project now");
    assert_eq!(Project::load(&path).unwrap().rows[3].text, "from b");
    assert_eq!(Project::load(&kept).unwrap().rows[3].text, "from a");
    // The other copy had seen its own version only, and has nothing new.
    a.save_project();
    let a = a.project.unwrap();
    assert_eq!((a.rows[3].text.as_str(), a.other_version), ("from b", None));
}

#[test]
fn a_voice_merged_here_and_lines_assigned_there_fit_together() {
    let (_dir, path) = setup();
    let (mut a, mut b) = (bench(&path), bench(&path));
    a.merge_duplicate_speaker(0, 1);
    p(&mut b).names[2] = "Cyra".into();
    b.apply_row_changes(&[0, 1], Some(2), None, false);
    let now = Project::load(&path).unwrap();
    assert_eq!(now.names, ["Bo", "Cyra"]);
    let said = |i: usize| now.speaker_label(now.rows[i].speaker);
    assert_eq!([said(0), said(1), said(2), said(3)], ["Cyra", "Cyra", "Cyra", "Bo"]);
}

#[test]
fn voices_added_on_both_sides_stay_apart_unless_they_have_one_name() {
    let (_dir, path) = setup();
    let (mut a, mut b) = (bench(&path), bench(&path));
    for (wb, names) in [(&mut a, ["Dee", "Eve"]), (&mut b, ["Eve", "Flo"])] {
        for (i, name) in names.into_iter().enumerate() {
            let voice = p(wb).add_speaker(name.into());
            let first = if name == "Dee" || (name == "Eve" && i == 1) { i } else { i + 4 };
            wb.apply_row_changes(&[first], Some(voice), None, false);
        }
    }
    let now = Project::load(&path).unwrap();
    assert_eq!(now.names, ["Ann", "Bo", "Cy", "Dee", "Eve", "Flo"]);
    assert_eq!([0, 1, 4, 5].map(|i| now.speaker_label(now.rows[i].speaker)), ["Dee", "Eve", "Eve", "Flo"]);
}

/// 0.1.16 writes what it has in memory, without looking.
#[test]
fn an_older_version_saving_from_memory_undoes_nothing() {
    let (_dir, path) = setup();
    let mut old = Project::load(&path).unwrap();
    let mut a = bench(&path);
    a.apply_row_changes(&[1], None, Some("from a".into()), false);
    for text in ["old", "old again"] {
        old.rows[4].text = text.into();
        save_like_an_old_version(&old, &path);
        assert!(a.save_project());
        let now = Project::load(&path).unwrap();
        assert_eq!((now.rows[1].text.as_str(), now.rows[4].text.as_str()), ("from a", text));
    }
    assert_eq!(p(&mut a).other_version, None);
}

/// A window that stays open while the project is saved elsewhere more often than a file can
/// list, and then comes back from a backup, or is saved by an older version in between.
#[test]
fn a_window_open_for_long_loses_nothing_whatever_happens_to_the_file() {
    for what in ["nothing", "older file put back", "older version in between"] {
        let (_dir, path) = setup();
        let start = fs::read(&path).unwrap();
        let mut a = bench(&path);
        a.apply_row_changes(&[1], None, Some("from a".into()), false);
        assert!(a.save_project());
        for i in 0..40 {
            let mut other = Project::load(&path).unwrap();
            other.rows[4].text = format!("other {i}");
            if what == "older version in between" && i == 20 { save_like_an_old_version(&other, &path) } else { other.save().unwrap(); }
        }
        if what == "older file put back" {
            fs::write(&path, &start).unwrap();
        }
        a.apply_row_changes(&[2], None, Some("more from a".into()), false);
        assert!(a.save_project(), "{what}");
        let now = Project::load(&path).unwrap();
        assert_eq!((now.rows[1].text.as_str(), now.rows[2].text.as_str()), ("from a", "more from a"), "{what}");
        assert_eq!(now.rows[4].text, if what == "older file put back" { "line 4" } else { "other 39" }, "{what}");
        assert_eq!(p(&mut a).other_version, None, "{what}");
    }
}

/// Saves at the same moment, each from a copy of its own.
#[test]
fn saves_at_the_same_moment_all_arrive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    project(&path, 40);
    let start = Instant::now();
    std::thread::scope(|s| {
        for copy in 0..4 {
            let path = &path;
            s.spawn(move || {
                let mut p = Project::load(path).unwrap();
                for i in 0..10 {
                    let at = p.rows.iter().position(|r| r.start == line(copy * 10 + i).start).unwrap();
                    p.rows[at].text = format!("copy {copy} edit {i}");
                    // On a busy PC the others can take longer than a save waits. The app tries again then, too.
                    let saved = loop {
                        match p.save() {
                            Err(e) if e.to_string().contains("saving this project right now") && start.elapsed() < Duration::from_secs(600) => {}
                            saved => break saved.unwrap(),
                        }
                    };
                    assert_ne!(saved, Saved::TwoVersions);
                }
            });
        }
    });
    let now = Project::load(&path).unwrap();
    for (i, row) in now.rows.iter().enumerate() {
        assert_eq!(row.text, format!("copy {} edit {}", i / 10, i % 10));
    }
    let left: Vec<_> = fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name()).filter(|n| n.to_string_lossy().starts_with("save-")).collect();
    assert!(left.is_empty(), "{left:?}");
}

/// As virus scanners do with files that have just been written.
#[cfg(windows)]
#[test]
fn a_file_held_for_a_moment_does_not_stop_a_save() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    project(&path, 3);
    let mut p = Project::load(&path).unwrap();
    p.rows[0].text = "first".into();
    p.save().unwrap();
    for (held, ms) in [(super::backup_path(&path), 120), (path.clone(), 120), (super::backup_path(&path), 1300), (path.clone(), 1300)] {
        let file = fs::OpenOptions::new().read(true).share_mode(0).open(&held).unwrap();
        let scan = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            drop(file);
        });
        p.rows[0].text = format!("while {} was held for {ms} ms", held.display());
        assert_eq!(p.save().unwrap(), Saved::Written);
        scan.join().unwrap();
        assert_eq!(Project::load(&path).unwrap().rows[0].text, p.rows[0].text);
    }
}

#[test]
fn voicedesk_files_are_merged_too() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.vdesk");
    fs::write(&path, r#"{"title":"t","names":["A"],"rows":[[0.12345,1.98765,"one",0,"audio",false],[2,3,"two",0,"audio",false]]}"#).unwrap();
    let (mut a, mut b) = (Project::load(&path).unwrap(), Project::load(&path).unwrap());
    a.rows[0].text = "from a".into();
    a.save().unwrap();
    b.rows[1].text = "from b".into();
    assert_eq!(b.save().unwrap(), Saved::Merged);
    let now = Project::load(&path).unwrap();
    assert_eq!([&now.rows[0].text, &now.rows[1].text], ["from a", "from b"]);
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % n
    }
}

/// What someone did to a project, as things that can be looked for in it. Names, texts and
/// titles are all made up only once. Who said a line and that it is gone only count while
/// names stay the same.
fn facts(p: &Project, names_stay: bool) -> BTreeSet<String> {
    let mut facts = BTreeSet::from([format!("title {}", p.title)]);
    for name in &p.names {
        facts.insert(format!("name {name}"));
    }
    for row in &p.rows {
        facts.extend(row.text.split_whitespace().filter(|w| w.starts_with('#')).map(|w| format!("text {w}")));
        if names_stay {
            facts.insert(format!("{} said by {}", row.start, p.speaker_label(row.speaker)));
        }
    }
    if names_stay {
        facts.extend((0..LINES).map(line).filter(|l| !p.rows.iter().any(|r| r.start == l.start)).map(|l| format!("{} is gone", l.start)));
    }
    facts
}

const LINES: usize = 14;

/// Random work in two copies, and with `old` also in one from before this version. Every edit
/// is in the project or in a kept version, until someone who saw it changes it.
fn random_work(seeds: std::ops::Range<u64>, names_stay: bool, old: bool) {
    let each = (seeds.end - seeds.start).div_ceil(4);
    let parts = seeds.clone().step_by(each as usize).map(|start| start..(start + each).min(seeds.end));
    let done: Vec<_> = std::thread::scope(|s| {
        let running: Vec<_> = parts.map(|part| s.spawn(move || random_part(part, names_stay, old))).collect();
        running.into_iter().map(|r| r.join().unwrap()).collect()
    });
    println!("{} edits, asked {} times", done.iter().map(|d| d.0).sum::<usize>(), done.iter().map(|d| d.1).sum::<usize>());
}

fn random_part(seeds: std::ops::Range<u64>, names_stay: bool, old: bool) -> (usize, usize) {
    let (mut edits, mut asked) = (0, 0);
    for seed in seeds {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("call.verbatim.json");
        project(&path, LINES);
        let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut copies = [bench(&path), bench(&path)];
        let mut old_copy = Project::load(&path).unwrap();
        let mut expected = BTreeSet::new();
        let mut log = Vec::new();
        for step in 0..60 {
            let id = format!("{seed}.{step}");
            if old && random.below(4) == 0 {
                if random.below(5) == 0 {
                    // Both apps have to have looked, or nobody could know what it overwrites.
                    old_copy = Project::load(&path).unwrap();
                }
                let before = facts(&old_copy, names_stay);
                let at = random.below(old_copy.rows.len());
                old_copy.rows[at].text = format!("#{id}");
                note(&mut expected, before, facts(&old_copy, names_stay));
                save_like_an_old_version(&old_copy, &path);
                log.push(format!("{step}: old version writes line {at}"));
                for wb in &mut copies {
                    assert!(wb.save_project());
                    settle(wb, &mut random, &path, &mut asked, &mut log);
                }
                edits += 1;
            } else {
                let who = random.below(2);
                let wb = &mut copies[who];
                let before = facts(p(wb), names_stay);
                // Without a file nothing is saved or taken over yet, so this is only the edit.
                let file = p(wb).path.take();
                let rows = p(wb).rows.len();
                let at = random.below(rows.max(1));
                let what = random.below(if names_stay { 8 } else { 12 });
                // Without a save, as while typing a name.
                let title = random.below(6) == 0;
                if title {
                    p(wb).title = format!("title #{id}");
                }
                match what {
                    _ if rows < 4 => { p(wb).title = format!("title #{id}"); }
                    0..=2 => { wb.apply_row_changes(&[at], None, Some(format!("#{id}")), false); }
                    3 | 4 => {
                        let voice = random.below(p(wb).names.len());
                        wb.apply_row_changes(&[at, (at + 1) % rows], Some(voice), None, false);
                    }
                    5 => {
                        wb.editing_row = Some((at, String::new()));
                        wb.commit_edit();
                    }
                    6 => {
                        wb.selected_rows = [at, (at + 1) % rows].into();
                        wb.merge_selected_rows();
                    }
                    7 => { if random.below(3) == 0 { wb.redo(); } else { wb.undo(); } }
                    8 | 9 => {
                        let voice = random.below(p(wb).names.len());
                        p(wb).names[voice] = format!("#{id}");
                    }
                    10 => {
                        let voice = p(wb).add_speaker(format!("#{id}"));
                        wb.apply_row_changes(&[at], Some(voice), None, false);
                    }
                    _ => {
                        let voices = p(wb).names.len();
                        if voices > 2 {
                            wb.merge_duplicate_speaker(random.below(voices), random.below(voices));
                        }
                    }
                }
                note(&mut expected, before, facts(p(wb), names_stay));
                p(wb).path = file;
                assert!(wb.save_project(), "{}", wb.save_status);
                log.push(format!("{step}: copy {who} does {what} at {at}, title {title}, took over {:?}", wb.took_over));
                settle(wb, &mut random, &path, &mut asked, &mut log);
                edits += 1;
            }
            let kept: BTreeSet<String> = fs::read_dir(dir.path()).unwrap().flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".verbatim.json"))
                .flat_map(|e| facts(&Project::load(&e.path()).unwrap(), names_stay)).collect();
            let lost: Vec<_> = expected.difference(&kept).collect();
            assert!(lost.is_empty(), "seed {seed}: lost {lost:?}\n{}", log.join("\n"));
        }
    }
    (edits, asked)
}

/// An edit made things so, and other things no longer so.
fn note(expected: &mut BTreeSet<String>, before: BTreeSet<String>, after: BTreeSet<String>) {
    before.difference(&after).for_each(|f| { expected.remove(f); });
    expected.extend(after.difference(&before).cloned());
}

/// Answers the question which version to go on with.
fn settle(wb: &mut WorkbenchState, random: &mut Random, path: &Path, asked: &mut usize, log: &mut Vec<String>) {
    wb.took_over = None;
    if p(wb).other_version.is_none() {
        return;
    }
    *asked += 1;
    let mine = random.below(2) == 0;
    log.push(format!("   asked, chose {}", if mine { "mine" } else { "theirs" }));
    if mine {
        p(wb).swap_versions().unwrap();
        wb.save_project();
    } else {
        *wb = bench(path);
    }
}

#[test]
fn random_work_in_two_copies_is_never_lost() {
    random_work(0..45, false, false);
}

#[test]
fn random_lines_and_voices_in_two_copies_are_never_lost() {
    random_work(100..145, true, false);
}

#[test]
fn random_work_beside_an_older_version_is_never_lost() {
    random_work(200..230, false, true);
}

/// Another copy that saves to a slow drive, or several one after another.
#[test]
fn a_save_waits_for_a_slow_one() {
    let (_dir, path) = setup();
    let mut mine = Project::load(&path).unwrap();
    mine.rows[0].text = "after the slow one".into();
    let held = Lock::take(&path).unwrap();
    std::thread::scope(|s| {
        s.spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(5500));
            drop(held);
        });
        s.spawn(|| mine.save().unwrap());
    });
    assert_eq!(Project::load(&path).unwrap().rows[0].text, "after the slow one");
}

/// Each save removes the lock file, and for that moment Windows refuses everyone. Whoever had
/// waited for half a second then went on without a lock, together with someone who had it.
#[cfg(windows)]
#[test]
fn a_long_wait_never_ends_without_the_lock() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
    let (_dir, path) = setup();
    drop(Lock::take(&path).unwrap());
    let before: BTreeSet<_> = fs::read_dir(path.parent().unwrap()).unwrap().flatten().map(|e| e.path()).collect();
    let held = Lock::take(&path).unwrap();
    let lock_file = fs::read_dir(path.parent().unwrap()).unwrap().flatten().map(|e| e.path()).find(|p| !before.contains(p)).unwrap();
    drop(held);
    // Being removed, and kept in that state.
    let share = FILE_SHARE_DELETE | FILE_SHARE_READ | FILE_SHARE_WRITE;
    let keeps = fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(share).open(&lock_file).unwrap();
    drop(fs::OpenOptions::new().read(true).access_mode(0x8001_0000).share_mode(share).custom_flags(FILE_FLAG_DELETE_ON_CLOSE).open(&lock_file).unwrap());
    let free = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        drop(keeps);
    });
    let start = std::time::Instant::now();
    let _mine = Lock::take(&path).unwrap();
    assert!(start.elapsed() > std::time::Duration::from_millis(1000), "went on after {:?}", start.elapsed());
    assert!(lock_file.exists() && fs::OpenOptions::new().read(true).open(&lock_file).is_err(), "nobody holds the lock");
    free.join().unwrap();
}

/// The fast way to read a file gives the same as the thorough one or nothing, also for files that
/// are damaged, edited by hand or from another app.
#[test]
fn both_ways_to_read_a_project_give_the_same() {
    let (dir, path) = setup();
    let mut p = Project::load(&path).unwrap();
    p.title = "Käse \"quoted\" \\ \u{1F9C0}\n".into();
    p.audio_sources.insert("audio".into(), dir.path().join("audio.wav"));
    p.duration_secs = Some(0.1 + 0.2);
    p.rows[1].words[0].probability = Some(0.123_456_79);
    p.rows[2].end = 1e300;
    p.rows[3].text = "\u{0}\u{FEFF}".into();
    p.save().unwrap();
    let ours = fs::read_to_string(&path).unwrap();
    let vdesk = r#"{"title":"t","expected":1,"names":["A"],"saves":"0000000a:1","rows":[[0.1,1.9,"one",0,"audio",false]]}"#;
    let mixed = r#"{"title":"t","expected":1,"expected_speakers":1,"names":["A"],"saves":"0000000a:1","rows":[[0.1,1.9,"one",0,"audio",false]]}"#;
    let mut files = vec![ours.clone(), vdesk.into(), mixed.into(), String::new(), "null".into(), "[]".into(), ours.replace("\"saves\"", "\"other\"")];
    for (from, to) in [("\"voices\": [", "\"voices\": 7, \"x\": ["), ("\"speaker\": 1", "\"speaker\": 1.0"), ("\"speaker\": 1", "\"speaker\": -1"), ("\"title\"", "\"title\": \"twice\", \"title\""), ("\"rows\": [", "\"rows\": null, \"old\": ["), ("\"start\": 2.0", "\"start\": 2e0"), ("\"start\": 2.0", "\"start\": \"2\"")] {
        assert!(ours.contains(from), "{from}");
        files.push(ours.replace(from, to));
    }
    // Any byte of a real file changed or left out.
    let mut random = Random(7);
    for _ in 0..4000 {
        let mut bytes = ours.clone().into_bytes();
        let at = random.below(bytes.len());
        match random.below(3) {
            0 => { bytes.remove(at); }
            1 => bytes[at] = b"0{}[]\",:-e9 n\\"[random.below(14)],
            _ => bytes.truncate(at),
        }
        files.extend(String::from_utf8(bytes));
    }
    let mut fast = 0;
    for json in &files {
        let Some(quick) = Project::parse_ours(&path, json) else { continue };
        fast += 1;
        let thorough = Project::parse_any(&path, json).unwrap_or_else(|e| panic!("only the fast way reads {json}: {e:#}"));
        let say = |(p, m): (Project, Marks)| format!("{p:?} {:?} {:?} {:?}", m.saves, m.voices, m.merged_voices);
        assert_eq!(say(quick), say(thorough), "{json}");
    }
    assert!(Project::parse_ours(&path, &ours).is_some());
    assert!([vdesk, mixed].iter().all(|json| Project::parse_ours(&path, json).is_none()));
    println!("{fast} of {} files the fast way", files.len());
    assert!(fast > 300, "{fast}");
}

#[test]
#[ignore = "a measurement"]
fn time_of_both_ways_to_read_50_000_lines() {
    let (_dir, path) = setup();
    let mut p = Project::load(&path).unwrap();
    p.rows = p.rows.iter().cycle().take(50_000).cloned().collect();
    p.save().unwrap();
    let json = fs::read_to_string(&path).unwrap();
    for _ in 0..5 {
        let start = std::time::Instant::now();
        let quick = Project::parse_ours(&path, &json).unwrap();
        let middle = std::time::Instant::now();
        let thorough = Project::parse_any(&path, &json).unwrap();
        println!("{} MB, the fast way {:?}, the thorough way {:?}", json.len() / 1_000_000, middle - start, middle.elapsed());
        drop((quick, thorough));
    }
}
