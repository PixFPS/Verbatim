//! Second round, on 69b3589. A test here fails and shows one bug. `ok_` tests are checks that held.
use super::*;
use std::collections::BTreeSet;
use crate::project::{Project, TranscriptRow};

fn call(title: &str, names: &[String], lines: &[(usize, String)]) -> Project {
    let mut p = Project::new_empty(title.into());
    p.names = names.to_vec().into();
    p.rows = lines.iter().enumerate().map(|(i, (speaker, text))| TranscriptRow {
        start: i as f64 * 3., end: i as f64 * 3. + 2.5, text: text.clone(), speaker: *speaker, source: "mic".into(), needs_review: false, words: vec![],
    }).collect();
    p
}
fn data() -> (tempfile::TempDir, Index) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("projects")).unwrap();
    let index = corrections::open(dir.path()).unwrap();
    (dir, index)
}
fn say(dir: &Path, name: &str, text: &str) -> PathBuf {
    let file = dir.join(format!("projects/{name}.verbatim.json"));
    call(name, &["Ann".into()], &[(0, text.into())]).save_to(&file).unwrap();
    file
}
fn age(file: &Path) {
    fs::File::options().write(true).open(file).unwrap().set_modified(SystemTime::now() - Duration::from_secs(3 * 86_400)).unwrap();
}

/// A damaged project is replaced by a copy of it from before under another name.
#[test]
fn a_restored_copy_is_not_called_unreadable() {
    let (dir, index) = data();
    let file = say(dir.path(), "call", "alpha");
    let good = fs::read(&file).unwrap();
    index.refresh(|_| true).unwrap();
    fs::write(&file, "damaged").unwrap();
    index.refresh(|_| true).unwrap();
    assert!(index.projects().unwrap()[0].problem.is_some());
    fs::remove_file(&file).unwrap();
    let restored = file.with_file_name("call restored.verbatim.json");
    fs::write(&restored, good).unwrap();
    age(&restored); // copies keep their time
    for _ in 0..3 {
        index.refresh(|_| true).unwrap();
    }
    let p = &index.projects().unwrap()[0];
    assert_eq!((p.path.as_path(), p.lines), (restored.as_path(), 1));
    assert_eq!(p.problem, None, "Search says that a project can't be read, though it can");
}

/// Words taken out of a project by an edit.
#[test]
fn words_edited_out_leave_the_index_file() {
    let (dir, index) = data();
    let file = say(dir.path(), "call", "zyxwvut secret");
    index.refresh(|_| true).unwrap();
    let raw = |dir: &Path| fs::read_dir(dir.join("search")).unwrap().flatten().filter(|e| {
        fs::read(e.path()).is_ok_and(|raw| raw.windows(7).any(|w| w == b"zyxwvut"))
    }).map(|e| e.file_name().into_string().unwrap()).collect::<Vec<_>>();
    assert!(!raw(dir.path()).is_empty());
    let mut p = Project::load(&file).unwrap();
    for text in ["one", "two"] {
        // Twice, so the project's own backup doesn't have it any more either.
        p.rows[0].text = text.into();
        p.save().unwrap();
        index.refresh(|_| true).unwrap();
    }
    assert!(!fs::read_to_string(crate::project::backup_path(&file)).unwrap().contains("zyxwvut"));
    drop(index);
    assert_eq!(raw(dir.path()), Vec::<String>::new(), "no project has the word any more, but the index does");
}

/// Every app puts its own folder on the list at every start, while folders are added on the page.
#[test]
fn adding_a_folder_while_the_command_line_starts_is_not_lost() {
    let (dir, index) = data();
    let more = tempfile::tempdir().unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let mut added = vec![];
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut n = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                n += 1;
                // What `Index::open_app` does.
                let other = corrections::open(dir.path()).unwrap();
                let _ = other.set_app("Other", Some(more.path().join(format!("other{}", n % 2))));
            }
        });
        for i in 0..300 {
            let folder = more.path().join(i.to_string());
            fs::create_dir(&folder).unwrap();
            if index.add_folder(&folder).is_ok() { added.push(folder) }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let there = index.folders().added;
    let lost = added.iter().filter(|f| !there.contains(f)).count();
    assert_eq!(lost, 0, "of {} folders", added.len());
}

/// Without any change of the app's folder, which is how it is on one PC.
#[test]
fn adding_a_folder_while_the_command_line_starts_with_the_same_folder() {
    let (dir, index) = data();
    let more = tempfile::tempdir().unwrap();
    let theirs = more.path().join("other");
    index.set_app("Other", Some(theirs.clone())).unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let mut added = vec![];
    std::thread::scope(|s| {
        s.spawn(|| {
            let other = corrections::open(dir.path()).unwrap();
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = other.set_app("Other", Some(theirs.clone()));
            }
        });
        for i in 0..300 {
            let folder = more.path().join(i.to_string());
            fs::create_dir(&folder).unwrap();
            if index.add_folder(&folder).is_ok() { added.push(folder) }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let there = index.folders().added;
    let lost = added.iter().filter(|f| !there.contains(f)).count();
    assert_eq!(lost, 0, "of {} folders", added.len());
}

/// An added folder that is gone may be on a drive that is unplugged, so what was said there stays in
/// the index. Nobody can tell that from a folder someone deleted.
#[test]
fn a_deleted_added_folder_stays_in_the_index() {
    let (_dir, index) = data();
    let more = tempfile::tempdir().unwrap();
    let folder = more.path().join("Calls");
    fs::create_dir(&folder).unwrap();
    call("call", &["Ann".into()], &[(0, "zyxwvut".into())]).save_to(&folder.join("call.verbatim.json")).unwrap();
    index.add_folder(&folder).unwrap();
    index.refresh(|_| true).unwrap();
    fs::remove_dir_all(&folder).unwrap();
    for _ in 0..2 { index.refresh(|_| true).unwrap(); }
    assert_eq!(index.query(&Query::new("zyxwvut")).unwrap().len(), 1, "gone from the index as if it had been deleted");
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

fn plain(v: rusqlite::types::ValueRef<'_>) -> String {
    match v {
        rusqlite::types::ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        other => format!("{other:?}"),
    }
}

/// Everything an index holds, apart from ids and times of looking.
fn contents(index: &Index) -> BTreeSet<String> {
    index.read(|r| {
        let mut all = BTreeSet::new();
        let mut q = r.db.prepare("SELECT id, path, title, titled, date, source, noted, correction, lines, audio, problem, size, modified FROM projects")?;
        let rows: Vec<(i64, String)> = q.query_map([], |r| Ok((r.get(0)?, (1..13).map(|i| format!("{}|", plain(r.get_ref(i).unwrap()))).collect())))?.collect::<rusqlite::Result<_>>()?;
        for (id, about) in rows {
            all.insert(about.clone());
            let path = about.split('|').next().unwrap().to_string();
            let mut q = r.db.prepare("SELECT speaker, name, fold, lines FROM speakers WHERE project = ?1")?;
            let v: Vec<String> = q.query_map([id], |r| Ok((0..4).map(|i| format!("{}|", plain(r.get_ref(i).unwrap()))).collect()))?.collect::<rusqlite::Result<_>>()?;
            all.extend(v.into_iter().map(|v| format!("{path} speaker {v}")));
            let mut q = r.db.prepare("SELECT id & 1048575, start, end, speaker, source, next, text FROM lines WHERE id >> 20 = ?1")?;
            let v: Vec<String> = q.query_map([id], |r| Ok((0..7).map(|i| format!("{}|", plain(r.get_ref(i).unwrap()))).collect()))?.collect::<rusqlite::Result<_>>()?;
            all.extend(v.into_iter().map(|v| format!("{path} line {v}")));
        }
        let orphans: i64 = r.db.query_row("SELECT (SELECT count(*) FROM lines WHERE id >> 20 NOT IN (SELECT id FROM projects)) + (SELECT count(*) FROM speakers WHERE project NOT IN (SELECT id FROM projects))", [], |r| r.get(0))?;
        assert_eq!(orphans, 0);
        let mut q = r.db.prepare("SELECT term, doc, cnt FROM temp.vocabulary")?;
        let v: Vec<String> = q.query_map([], |r| Ok(format!("word {} {} {}", plain(r.get_ref(0)?), plain(r.get_ref(1)?), plain(r.get_ref(2)?))))?.collect::<rusqlite::Result<_>>()?;
        all.extend(v);
        Ok(all)
    }).unwrap()
}

/// Projects made, edited, dated, damaged, repaired, renamed, moved, copied, deleted and read by two copies
/// of the index's program that may stop at any project. In the end the index is as a fresh one.
#[test]
fn ok_after_any_history_the_index_is_as_a_fresh_one() {
    let seeds: u64 = std::env::var("SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(24);
    std::thread::scope(|s| for part in 0..4 { s.spawn(move || for seed in (0..seeds).filter(|x| x % 4 == part) { history(seed) }); });
}
fn history(seed: u64) {
    let mut random = Random((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let (dir, one) = data();
    let root = dir.path().join("projects");
    let extra = dir.path().join("extra");
    fs::create_dir_all(extra.join("sub")).unwrap();
    one.add_folder(&extra).unwrap();
    let two = corrections::open(dir.path()).unwrap();
    let words = ["push", "door", "café", "Lijiang", "tank", "丽江"];
    let mut log = vec![];
    let files = || {
        let mut all = vec![];
        for d in [&root, &extra, &extra.join("sub")] {
            all.extend(fs::read_dir(d).unwrap().flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(".verbatim.json")));
        }
        all.sort();
        all
    };
    let place = |random: &mut Random, step: usize| [&root, &extra, &extra.join("sub")][random.below(3)].join(format!("c{step} 2026-0{}-11.verbatim.json", 1 + random.below(9)));
    for step in 0..60 {
        let have = files();
        let what = if have.is_empty() { 0 } else { random.below(13) };
        let at = have.get(random.below(have.len().max(1))).cloned().unwrap_or_default();
        log.push(format!("{step}: {what} {}", at.display()));
        let text = |random: &mut Random| (0..1 + random.below(4)).map(|_| words[random.below(words.len())]).collect::<Vec<_>>().join(" ");
        match what {
            0 | 1 => {
                let n = 1 + random.below(5);
                let lines: Vec<_> = (0..n).map(|_| (random.below(3), text(&mut random))).collect();
                let title = ["", "Meeting", "2026-12-20 20-15-03"][random.below(3)];
                call(title, &["Ann".into(), "Bo".into()], &lines).save_to(&place(&mut random, step)).unwrap();
            }
            2 | 3 => if let Ok(mut p) = Project::load(&at) {
                let i = random.below(p.rows.len().max(1));
                match random.below(4) {
                    0 if p.rows.len() > 1 => { p.rows.remove(i); }
                    1 => p.names[0] = format!("Name{step}"),
                    2 => p.title = format!("Title {step}"),
                    _ => p.rows[i].text = text(&mut random),
                }
                p.save().unwrap();
            },
            4 => { let _ = corrections::correct(&at, corrections::typed(&format!("2025-0{}-02 10:00", 1 + random.below(9)))); }
            5 => { let _ = corrections::correct(&at, None); }
            6 => fs::write(&at, "{\"damaged").unwrap(),
            7 | 8 => {
                let to = place(&mut random, step);
                fs::rename(&at, &to).unwrap();
                // Someone who moves files by hand may take the date along, or not.
                if random.below(2) == 0 { let _ = fs::rename(corrections::correction_file(&at), corrections::correction_file(&to)); }
            }
            9 => { let to = place(&mut random, step); fs::copy(&at, &to).unwrap(); if random.below(2) == 0 { age(&to) } }
            10 => for f in crate::project::owned_files(&at, &at) { fs::remove_file(f).unwrap() },
            11 => { fs::remove_file(&at).unwrap(); }
            _ => { let b = crate::project::backup_path(&at); if b.exists() { fs::copy(&b, &at).unwrap(); } }
        }
        let index = if random.below(2) == 0 { &one } else { &two };
        match random.below(5) {
            0 => { let mut left = random.below(6); index.refresh(|_| { left = left.saturating_sub(1); left > 0 }).unwrap(); }
            1 | 2 => { index.refresh(|_| true).unwrap(); }
            3 => std::thread::scope(|s| for i in [&one, &two] { s.spawn(|| i.refresh(|_| true).unwrap()); }),
            _ => {}
        }
    }
    one.refresh(|_| true).unwrap();
    let mut got = contents(&two);
    let other = tempfile::tempdir().unwrap();
    fs::create_dir(other.path().join("projects")).unwrap();
    let fresh = corrections::open(other.path()).unwrap();
    fresh.add_folder(&root).unwrap();
    fresh.add_folder(&extra).unwrap();
    fresh.refresh(|_| true).unwrap();
    let mut want = contents(&fresh);
    // By design a damaged project keeps its last readable version.
    let broken: Vec<String> = fresh.projects().unwrap().into_iter().filter(|p| p.problem.is_some()).map(|p| p.path.to_string_lossy().into_owned()).collect();
    if !broken.is_empty() {
        for all in [&mut got, &mut want] { all.retain(|l| !l.starts_with("word ") && !broken.iter().any(|b| l.contains(b.as_str()))); }
    }
    let (extra, missing): (Vec<_>, Vec<_>) = (got.difference(&want).collect(), want.difference(&got).collect());
    assert!(extra.is_empty() && missing.is_empty(), "seed {seed}\nonly in the old index {extra:#?}\nonly in the fresh one {missing:#?}\n{}", log.join("\n"));
}

/// The index knows what the clock showed. In another time zone that is another day, also for
/// projects that didn't change.
#[test]
fn dates_follow_the_time_zone_of_this_pc() {
    let (dir, index) = data();
    let file = say(dir.path(), "call", "alpha");
    let at = corrections::typed("2026-03-01 21:00").unwrap();
    corrections::correct(&file, Some(at)).unwrap();
    index.refresh(|_| true).unwrap();
    let there = |index: &Index| index.projects().unwrap()[0].date.unwrap().to_string();
    assert_eq!(there(&index), "2026-03-01 21:00:00");
    // As it was in a zone nine hours ahead.
    let db = connect(dir.path()).unwrap();
    db.execute("UPDATE projects SET date = date + 9 * 3600", []).unwrap();
    db.execute("UPDATE meta SET zone = zone + 1", []).unwrap();
    drop(db);
    assert_eq!(there(&index), "2026-03-02 06:00:00");
    let done = index.refresh(|_| true).unwrap();
    assert_eq!((done.read, done.dated), (0, 1), "no project is read again");
    assert_eq!(there(&index), "2026-03-01 21:00:00");
}

#[test]
fn what_a_cut_off_save_left_beside_a_project_goes() {
    let (dir, index) = data();
    let file = say(dir.path(), "call", "alpha");
    let left = |folder: &Path| {
        let path = folder.join(".tmpAb12Cd");
        fs::write(&path, "{}").unwrap();
        age(&path);
        path
    };
    let elsewhere = dir.path().join("projects/no project here");
    fs::create_dir_all(&elsewhere).unwrap();
    let (ours, others) = (left(file.parent().unwrap()), left(&elsewhere));
    index.refresh(|_| true).unwrap();
    assert!(!ours.exists() && others.exists());
}
