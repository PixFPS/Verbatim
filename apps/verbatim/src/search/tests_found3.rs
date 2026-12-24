//! Third round. `ok_` tests are checks that held.
use super::*;
use crate::project::{Project, TranscriptRow};

fn call(title: &str, names: &[&str], lines: &[(usize, &str)]) -> Project {
    let mut p = Project::new_empty(title.into());
    p.names = names.iter().map(|n| n.to_string()).collect::<Vec<_>>().into();
    p.rows = lines.iter().enumerate().map(|(i, (speaker, text))| TranscriptRow {
        start: i as f64 * 3., end: i as f64 * 3. + 2.5, text: text.to_string(), speaker: *speaker, source: "mic".into(), needs_review: false, words: vec![],
    }).collect();
    p
}
fn data() -> (tempfile::TempDir, Index) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("projects")).unwrap();
    let index = corrections::open(dir.path()).unwrap();
    (dir, index)
}

/// Only upper and lower case of the file name change. Windows shows the new name at once.
#[test]
fn a_file_renamed_only_in_case_is_shown_by_its_new_name() {
    let (dir, index) = data();
    let file = dir.path().join("projects/meeting nova.verbatim.json");
    call("", &["Ann"], &[(0, "alpha")]).save_to(&file).unwrap();
    index.refresh(|_| true).unwrap();
    assert_eq!(index.projects().unwrap()[0].title, "meeting nova");
    fs::rename(&file, dir.path().join("projects/Meeting NOVA.verbatim.json")).unwrap();
    for _ in 0..3 { index.refresh(|_| true).unwrap(); }
    let there = fs::read_dir(dir.path().join("projects")).unwrap().flatten().next().unwrap().file_name();
    assert_eq!(there, "Meeting NOVA.verbatim.json");
    let p = &index.projects().unwrap()[0];
    assert_eq!((p.title.as_str(), p.path.file_name().unwrap()), ("Meeting NOVA", there.as_os_str()));
}

/// The list of people must not depend on the order in which the index got to know them. Several
/// threads read the projects, so in a fresh index that order is chance.
#[test]
fn a_name_is_spelled_the_same_whichever_project_was_read_first() {
    let spelled = |order: [&str; 2]| {
        let (dir, index) = data();
        for name in order {
            call(name, &[name], &[(0, "alpha")]).save_to(&dir.path().join(format!("projects/{name} {}.verbatim.json", name.len()))).unwrap();
            index.refresh(|_| true).unwrap();
        }
        index.speakers().unwrap()
    };
    assert_eq!(spelled(["NOVA", "Nova "]), spelled(["Nova ", "NOVA"]), "the same two projects");
}

struct Random(u64);
impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 8) as usize % n
    }
}

/// Everything the index says about each project, by path. `lower` forgets how paths are written,
/// for the known mistake that a rename only in upper and lower case isn't noticed.
fn all_of(dir: &Path) -> std::collections::BTreeMap<String, Vec<String>> {
    let db = Connection::open(dir.join("search").join(fs::read_dir(dir.join("search")).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).find(|n| n.ends_with(".db") || n.ends_with(".sqlite")).unwrap())).unwrap();
    let ok: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
    assert_eq!(ok, "ok");
    let text = |r: &rusqlite::Row, n: usize| (0..n).map(|i| format!("{:?}", r.get::<_, rusqlite::types::Value>(i).unwrap())).collect::<Vec<_>>().join("|");
    let rows = |sql: &str, id: i64, n: usize| -> Vec<String> { db.prepare(sql).unwrap().query_map([id], |r| Ok(text(r, n))).unwrap().map(|r| r.unwrap()).collect() };
    let ids: Vec<(i64, String)> = db.prepare("SELECT id, path FROM projects").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect();
    let orphans: i64 = db.query_row("SELECT (SELECT count(*) FROM lines WHERE id >> 20 NOT IN (SELECT id FROM projects)) + (SELECT count(*) FROM speakers WHERE project NOT IN (SELECT id FROM projects))", [], |r| r.get(0)).unwrap();
    assert_eq!(orphans, 0, "lines of a project that is not there");
    ids.into_iter().map(|(id, path)| {
        let mut all = rows("SELECT title, date, source, correction, lines, audio, problem, size, modified FROM projects WHERE id = ?1", id, 9);
        all.extend(rows("SELECT speaker, name, fold, lines FROM speakers WHERE project = ?1 ORDER BY 1", id, 4));
        all.extend(rows("SELECT id & 1048575, start, end, speaker, source, next, text FROM lines WHERE id >> 20 = ?1 ORDER BY 1", id, 7));
        (path, all)
    }).collect()
}
fn projects_in(folder: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(folder).unwrap().flatten() {
        if e.path().is_dir() { projects_in(&e.path(), out) } else if e.file_name().to_string_lossy().ends_with(".verbatim.json") { out.push(e.path()) }
    }
}

/// What another copy does until it is killed.
#[test]
#[ignore = "started by the test below"]
fn child() {
    let Some(dir) = std::env::var_os("TC3_DIR") else { return };
    let index = corrections::open(Path::new(&dir)).unwrap();
    println!("ready");
    loop { let _ = index.refresh(|_| true); }
}

/// Files and folders made, edited, renamed (also only in case), moved, swapped, deleted and
/// dated; folders of Search added and removed; files in use; clocks set back. Three copies read
/// them, two of which are killed at any moment.
#[test]
fn ok_after_kills_and_any_history_the_index_is_as_a_fresh_one() {
    let seeds: u64 = std::env::var("SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(8);
    std::thread::scope(|s| for part in 0..2 { s.spawn(move || for seed in (0..seeds).filter(|x| x % 2 == part) { history(seed) }); });
}
fn history(seed: u64) {
    use std::os::windows::fs::OpenOptionsExt;
    let mut random = Random(seed.wrapping_mul(7919) + 3);
    let (dir, index) = data();
    let (root, extra) = (dir.path().join("projects"), dir.path().join("extra"));
    fs::create_dir(&extra).unwrap();
    let words = ["ruby", "door", "Straße", "tank", "丽江", "left"];
    let spawn = || {
        let mut c = std::process::Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "search::tests_found3::child", "--ignored", "--nocapture"]).env("TC3_DIR", dir.path());
        c.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap()
    };
    let mut others = [spawn(), spawn()];
    let mut log = vec![];
    let mut added = false;
    let mut deleted = vec![];
    for step in 0..80 {
        let mut have = vec![];
        projects_in(&root, &mut have);
        projects_in(&extra, &mut have);
        have.sort();
        let what = if have.len() < 3 { 0 } else { random.below(14) };
        let at = have.get(random.below(have.len().max(1))).cloned().unwrap_or_default();
        log.push(format!("{step}: {what} {}", at.display()));
        let place = |r: &mut Random| {
            let folder = [&root, &extra][r.below(2)].join(format!("f{}", r.below(4)));
            fs::create_dir_all(&folder).unwrap();
            folder.join(format!("p{step} 2026-0{}-11.verbatim.json", 1 + r.below(9)))
        };
        match what {
            0 | 1 => {
                let lines: Vec<(usize, String)> = (0..1 + random.below(5)).map(|_| (random.below(3), format!("{} {}", words[random.below(6)], words[random.below(6)]))).collect();
                let lines: Vec<(usize, &str)> = lines.iter().map(|(s, t)| (*s, t.as_str())).collect();
                call(["", "Meeting"][random.below(2)], &["Ann", "BO"], &lines).save_to(&place(&mut random)).unwrap();
            }
            2..=4 => if let Ok(mut p) = Project::load(&at) {
                let i = random.below(p.rows.len());
                // Of the same length, so size alone doesn't tell.
                p.rows[i].text = format!("edit{step:03}");
                if random.below(3) == 0 { p.names[0] = format!("N{step}") }
                let _ = p.save();
                if random.below(3) == 0 {
                    // The clock of this PC, or of the NAS, was set back.
                    let old = SystemTime::now() - Duration::from_secs(60 * random.below(300) as u64);
                    let _ = fs::File::options().write(true).open(&at).and_then(|f| f.set_modified(old));
                }
            },
            5 => { let _ = corrections::correct(&at, corrections::typed(&format!("2025-0{}-02 10:00", 1 + random.below(9)))); }
            6 => { let _ = corrections::correct(&at, None); }
            7 => { let _ = fs::rename(&at, place(&mut random)); }
            8 => {
                let folder = at.parent().unwrap();
                let _ = fs::rename(folder, folder.with_file_name(format!("g{step}")));
            }
            9 => {
                let other = &have[random.below(have.len())];
                let between = at.with_extension("between");
                if *other != at && fs::rename(&at, &between).is_ok() {
                    let _ = fs::rename(other, &at);
                    let _ = fs::rename(&between, other);
                }
            }
            10 => {
                if let Ok(p) = Project::load(&at) { deleted.extend(p.rows.iter().filter(|r| r.text.starts_with("edit")).map(|r| r.text.clone())) }
                for f in crate::project::owned_files(&at, &at) { let _ = fs::remove_file(f); }
            }
            11 => {
                if added { index.remove_folder(&extra).unwrap() } else { index.add_folder(&extra).unwrap() }
                added = !added;
            }
            12 => {
                let held = fs::File::options().read(true).share_mode(0).open(&at);
                let _ = index.refresh(|_| true);
                drop(held);
            }
            _ => {
                let i = random.below(2);
                std::thread::sleep(Duration::from_millis(random.below(120) as u64));
                others[i].kill().unwrap();
                others[i].wait().unwrap();
                others[i] = spawn();
            }
        }
        if random.below(3) == 0 { index.refresh(|_| true).unwrap(); }
    }
    for o in &mut others { o.kill().unwrap(); o.wait().unwrap(); }
    if !added { index.add_folder(&extra).unwrap() }
    for _ in 0..2 { index.refresh(|_| true).unwrap(); }
    // What is still said somewhere, for example in a copy from before, may be found.
    let mut have = vec![];
    projects_in(&root, &mut have);
    projects_in(&extra, &mut have);
    let there: String = have.iter().map(|f| fs::read_to_string(f).unwrap()).collect();
    for word in deleted.iter().filter(|w| !there.contains(*w)) {
        assert_eq!(index.query(&Query::new(format!("\"{word}\""))).unwrap().len(), 0, "seed {seed}: {word} is found, its project was deleted");
    }
    drop(index);
    let old = all_of(dir.path());
    let index = corrections::open(dir.path()).unwrap();
    index.reset().unwrap();
    index.refresh(|_| true).unwrap();
    drop(index);
    let fresh = all_of(dir.path());
    assert_eq!(fresh.len(), have.len());
    let wrong: Vec<_> = old.iter().filter(|(k, v)| fresh.get(*k) != Some(v)).chain(fresh.iter().filter(|(k, _)| !old.contains_key(*k))).collect();
    assert!(wrong.is_empty(), "seed {seed}: {wrong:#?}\n{}", log.join("\n"));
}

/// 5,000 projects: read, read again, searched while another copy is killed, some deleted.
#[test]
#[ignore = "takes a while; prints times"]
fn ok_five_thousand_projects() {
    let (dir, index) = data();
    let root = dir.path().join("projects");
    let made = std::time::Instant::now();
    std::thread::scope(|s| for part in 0..4 { let root = &root; s.spawn(move || for n in (part..5000).step_by(4) {
        let folder = root.join(format!("20261221-{n:06}_call_Abc12345"));
        fs::create_dir(&folder).unwrap();
        let said: Vec<String> = (0..20).map(|i| format!("word{n} line{i} push the door on the left")).collect();
        let lines: Vec<(usize, &str)> = said.iter().enumerate().map(|(i, t)| (i % 3, t.as_str())).collect();
        fs::write(folder.join("call.verbatim.json"), serde_json::to_vec(&call(&format!("Call {n}"), &["Ann", "Bo"], &lines)).unwrap()).unwrap();
    }); });
    println!("made in {:?}", made.elapsed());
    let time = |what: &str, act: &mut dyn FnMut()| { let at = std::time::Instant::now(); act(); println!("{what}: {:?}", at.elapsed()); };
    let mut killed = 0;
    time("first read with a copy killed 8 times", &mut || {
        for wait in [50, 200, 400, 700, 100, 900, 300, 1500] {
            let mut c = std::process::Command::new(std::env::current_exe().unwrap());
            c.args(["--exact", "search::tests_found3::child", "--ignored", "--nocapture"]).env("TC3_DIR", dir.path());
            let mut c = c.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
            std::thread::sleep(Duration::from_millis(wait));
            c.kill().unwrap();
            c.wait().unwrap();
            killed += 1;
        }
        let done = index.refresh(|_| true).unwrap();
        println!("after {killed} kills {done:?}");
    });
    time("nothing changed", &mut || { let d = index.refresh(|_| true).unwrap(); assert_eq!((d.read, d.removed, d.moved), (0, 0, 0)); });
    time("search word4321", &mut || assert_eq!(index.query(&Query::new("word4321")).unwrap().len(), 20));
    time("search push the door", &mut || assert!(!index.query(&Query::new("push the door")).unwrap().is_empty()));
    for n in 0..500 { fs::remove_dir_all(root.join(format!("20261221-{n:06}_call_Abc12345"))).unwrap(); }
    time("500 deleted", &mut || assert_eq!(index.refresh(|_| true).unwrap().removed, 500));
    assert_eq!(index.projects().unwrap().len(), 4500);
    assert_eq!(index.query(&Query::new("word123")).unwrap().iter().filter(|h| h.text.contains("word123 ")).count(), 0);
    drop(index);
    for e in fs::read_dir(dir.path().join("search")).unwrap().flatten() {
        let raw = fs::read(e.path()).unwrap_or_default();
        assert!(!raw.windows(8).any(|w| w == b"word123 "), "{:?} still has the words of a deleted project", e.file_name());
    }
    let old = all_of(dir.path());
    let index = corrections::open(dir.path()).unwrap();
    index.reset().unwrap();
    index.refresh(|_| true).unwrap();
    drop(index);
    assert!(old == all_of(dir.path()));
}

/// The small file with the index's fingerprint is in use when the app starts. That is no reason to
/// read every project again.
#[test]
fn a_fingerprint_in_use_does_not_cost_the_index() {
    use std::os::windows::fs::OpenOptionsExt;
    let (dir, index) = data();
    call("One", &["Ann"], &[(0, "alpha")]).save_to(&dir.path().join("projects/one.verbatim.json")).unwrap();
    index.refresh(|_| true).unwrap();
    drop(index);
    let held = fs::File::options().read(true).share_mode(0).open(dir.path().join("search/index-6.check")).unwrap();
    assert!(corrections::open(dir.path()).is_err(), "nobody can tell whether it is whole");
    drop(held);
    let index = corrections::open(dir.path()).unwrap();
    assert_eq!(index.query(&Query::new("alpha")).unwrap().len(), 1, "still there without reading the projects");
}

#[test]
fn the_spelling_used_most_is_shown_then_the_newest() {
    let (dir, index) = data();
    let add = |file: &str, name: &str, lines: usize| {
        let lines: Vec<_> = (0..lines).map(|_| (0, "alpha")).collect();
        call("", &[name], &lines).save_to(&dir.path().join(format!("projects/{file}.verbatim.json"))).unwrap();
        index.refresh(|_| true).unwrap();
        index.speakers().unwrap()
    };
    assert_eq!(add("2026-05-01 a", "nova", 2), ["nova"]);
    assert_eq!(add("2026-04-01 b", "NOVA", 2), ["nova"], "an older recording");
    assert_eq!(add("2026-06-01 c", "Nova", 2), ["Nova"], "a newer one");
    assert_eq!(add("2025-06-01 d", "NOVA", 1), ["NOVA"], "used most");
}
