//! Each test here fails on 456c9bc and shows one bug. `ok_` tests are checks that held, `race_` ones fail now and then.
use super::*;
use crate::project::{Project, TranscriptRow};

struct Bench {
    dir: tempfile::TempDir,
    index: Index,
}
fn row(start: f64, speaker: usize, text: &str) -> TranscriptRow {
    TranscriptRow { start, end: start + 1.5, text: text.into(), speaker, source: "track_2".into(), needs_review: false, words: vec![] }
}
impl Bench {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("projects")).unwrap();
        let index = corrections::open(dir.path()).unwrap();
        Self { dir, index }
    }
    fn save(&self, title: &str, names: &[&str], rows: Vec<TranscriptRow>) -> PathBuf {
        let path = self.dir.path().join(format!("projects/{title}/call.verbatim.json"));
        let mut p = Project::new_empty(title.into());
        p.names = names.iter().map(|n| n.to_string()).collect();
        p.rows = rows;
        p.save_to(&path).unwrap();
        path
    }
    fn say(&self, title: &str, lines: &[&str]) -> PathBuf {
        self.save(title, &["Ann"], lines.iter().enumerate().map(|(i, t)| row(i as f64 * 20., 0, t)).collect())
    }
    fn count(&self, text: &str) -> usize {
        self.index.query(&Query::new(text)).unwrap().len()
    }
}

#[test]
fn a_higher_limit_shows_every_line() {
    let b = Bench::new();
    let lines: Vec<String> = (0..3000).map(|i| format!("push number{i}")).collect();
    b.say("Long", &lines.iter().map(String::as_str).collect::<Vec<_>>());
    b.index.refresh(|_| true).unwrap();
    let r = b.index.search(&Query { limit: 5000, ..Query::new("push") }).unwrap();
    assert_eq!((r.hits.len(), r.more), (3000, false), "a command line says \"raise --limit\", which can't help");
}
#[test]
fn greek_capitals_and_final_sigma_match() {
    let b = Bench::new();
    b.say("One", &["ο δρόμος είναι ανοιχτός"]);
    b.index.refresh(|_| true).unwrap();
    assert_eq!((b.count("\"δρομος\""), b.count("\"ΔΡΟΜΟΣ\"")), (1, 1));
}
#[test]
fn half_width_katakana_matches_the_usual_kind() {
    let b = Bench::new();
    b.say("One", &["ゲンジが来た", "ｹﾞﾝｼﾞ"]);
    b.index.refresh(|_| true).unwrap();
    assert_eq!((b.count("ゲンジ"), b.count("ｹﾞﾝｼﾞ")), (2, 2));
}
#[test]
fn a_renamed_file_without_a_title_gets_its_new_name() {
    let b = Bench::new();
    let old = b.dir.path().join("projects/old name.vdesk");
    fs::write(&old, r#"{"names":["Ann"],"rows":[[0,1,"echo",0,"mic",false]]}"#).unwrap();
    b.index.refresh(|_| true).unwrap();
    assert_eq!(b.index.query(&Query::new("echo")).unwrap()[0].project_title, "old name");
    fs::rename(&old, old.with_file_name("new name.vdesk")).unwrap();
    b.index.refresh(|_| true).unwrap();
    assert_eq!(b.index.query(&Query::new("echo")).unwrap()[0].project_title, "new name");
}
#[test]
fn the_words_of_a_deleted_project_leave_the_index_file() {
    let b = Bench::new();
    let gone = b.say("Private", &["the zyxwvut secret plan"]);
    b.say("Other", &["hello"]);
    b.index.refresh(|_| true).unwrap();
    fs::remove_dir_all(gone.parent().unwrap()).unwrap();
    assert_eq!(b.index.refresh(|_| true).unwrap().removed, 1);
    assert_eq!(b.count("zyxwvut"), 0);
    let Bench { dir, index } = b;
    drop(index);
    // Closed, so nothing waits in the -wal file.
    let raw = fs::read(index_file(dir.path())).unwrap();
    assert!(!raw.windows(20).any(|w| w == b"the zyxwvut secret p"), "the line is still readable in search/index.sqlite");
}

const WORDS: [&str; 34] = ["push", "pushes", "point", "Lijiang", "Größe", "Straße", "Łódź", "żółw", "naïve", "café", "丽江", "我们", "東京", "カタカナ", "don't", "O'Brien’s",
    "Müller", "the", "we", "a", "und", "5-4", "76", "ok", "zażółć", "ęśąćż", "İstanbul", "ærø", "Привет", "go", "goes", "tank", "tanks", "e\u{301}te\u{301}"];

/// What the README promises, read straight from the lines: every word is in the line, apart
/// from case, accents and apostrophes. Written without the index's own code.
fn plain(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    for c in text.replace('İ', "i").to_lowercase().chars() {
        let folded: String = match c {
            'ß' => "ss".into(), 'ł' | 'Ł' => "l".into(), 'æ' | 'Æ' => "ae".into(), 'ø' | 'Ø' => "o".into(), 'İ' => "i".into(),
            'ö' | 'ó' => "o".into(), 'ü' => "u".into(), 'ź' | 'ż' => "z".into(), 'ï' => "i".into(), 'é' | 'ę' => "e".into(), 'ć' => "c".into(), 'ś' => "s".into(), 'ą' => "a".into(),
            '\u{301}' | '\'' | '’' => continue,
            c if ('\u{3040}'..='\u{9fff}').contains(&c) => { out.push(c.into()); out.push(String::new()); continue }
            c if c.is_alphanumeric() => c.to_lowercase().collect(),
            _ => { out.push(String::new()); continue }
        };
        out.last_mut().unwrap().push_str(&folded);
    }
    out.retain(|w| !w.is_empty());
    out
}
fn has(line: &[String], wanted: &[String]) -> bool {
    line.windows(wanted.len()).any(|w| w == wanted)
}

/// 12 sets of projects, 400 queries each, with filters, against a plain scan of the files.
#[test]
fn ok_a_plain_scan_finds_the_same_lines() {
    let mut asked = 0;
    for seed in 1..=12_u64 {
        let mut r = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let b = Bench::new();
        let names = ["Ann", "Bö", "", "Łukasz"];
        let mut paths = vec![];
        for p in 0..5 {
            let rows = (0..40).map(|i| {
                let n = 1 + r.below(6);
                let text: Vec<_> = (0..n).map(|_| WORDS[r.below(34) as usize]).collect();
                // Far apart, so no line runs on into the next.
                row(i as f64 * 20., r.below(4) as usize, &text.join([" ", ", ", " - "][r.below(3) as usize]))
            }).collect();
            paths.push(b.save(&format!("2026-12-{:02} P{p}", p + 1), &names, rows));
        }
        b.index.refresh(|_| true).unwrap();
        let all: Vec<(PathBuf, Project)> = paths.iter().map(|p| (p.clone(), Project::load(p).unwrap())).collect();
        for _ in 0..400 {
            asked += 1;
            let n = 1 + r.below(3) as usize;
            let picked: Vec<&str> = (0..n).map(|_| WORDS[r.below(34) as usize]).collect();
            let quoted = r.below(3) == 0;
            let shout = r.below(2) == 0;
            let text = picked.join(" ");
            let text = if shout { text.to_uppercase() } else { text };
            let who = (r.below(3) == 0).then(|| r.below(4) as usize).filter(|w| !names[*w].is_empty());
            let first = 1 + r.below(5) as u32;
            let dates = r.below(3) == 0;
            let q = Query { typing: false, limit: 1000, speaker: who.map(|w| names[w].to_lowercase()), from: dates.then(|| chrono::NaiveDate::from_ymd_opt(2026, 12, first).unwrap()),
                to: dates.then(|| chrono::NaiveDate::from_ymd_opt(2026, 12, first + 1).unwrap()), ..Query::new(if quoted { format!("\"{text}\"") } else { text.clone() }) };
            let found = b.index.search(&q).unwrap();
            let got: HashSet<(PathBuf, usize)> = found.hits.iter().map(|h| (h.project_path.clone(), h.line_index)).collect();
            let parts: Vec<Vec<String>> = if quoted { vec![plain(&text)] } else { picked.iter().map(|w| plain(w)).collect() };
            let mut exact = 0;
            for (n, (path, p)) in all.iter().enumerate() {
                for (i, l) in p.rows.iter().enumerate() {
                    let line = plain(&l.text);
                    let inside = who.is_none_or(|w| l.speaker == w) && (!dates || (n as u32 + 1 == first || n as u32 + 1 == first + 1));
                    let hit = inside && parts.iter().all(|p| has(&line, p));
                    exact += usize::from(hit);
                    let here = got.contains(&(path.clone(), i));
                    assert!(!hit || here, "seed {seed}: {q:?} misses line {i} {:?}", l.text);
                    assert!(!here || inside, "seed {seed}: {q:?} ignores its filter");
                    if quoted { assert_eq!(hit, here, "seed {seed}: {q:?} {:?}", l.text) }
                }
            }
            for h in &found.hits {
                let p = &all.iter().find(|a| a.0 == h.project_path).unwrap().1;
                let l = &p.rows[h.line_index];
                assert_eq!((h.text.as_str(), h.start, h.end, h.speaker_index), (l.text.as_str(), l.start, l.end, l.speaker));
                assert!(!h.marks.is_empty() && h.marks.windows(2).all(|m| m[0].end <= m[1].start));
                h.marks.iter().for_each(|m| { let _ = &h.text[m.clone()]; });
            }
            assert!(found.hits.len() >= exact);
        }
    }
    println!("{asked} queries");
}

/// Any text at all: no error, no panic, marks on letter boundaries.
#[test]
fn ok_any_query_is_answered() {
    let b = Bench::new();
    let odd = ["½ cup", "⑴ first ⒈", "ŉ ĳ ǆ", "a\u{0}b", "\u{200d}\u{200c}x", "ﾞ", "々 人々", "नमस्ते दोस्त", "สวัสดีครับ", "한국어 말", "\u{1f3ae}", "a'b'c'", "'''", "ﷺ", "İİ", "ﬃ"];
    b.say("Odd", &odd);
    b.index.refresh(|_| true).unwrap();
    for text in odd {
        let n = b.count(text);
        let letters = text.chars().any(char::is_alphabetic);
        if letters && n == 0 { println!("typed as said, not found: {text:?}"); }
    }
    let bits = ["\"", "'", "*", "(", ")", "AND", "OR", "NOT", "NEAR(", "^", ":", "-", "+", "{", "½", "⑴", "ﷺ", "\u{0}", "\u{301}", "々", "ﾞ", "a", "push", "„", "»", "\u{200d}", "\\", "%", "_", ";"];
    for seed in 1..=6000_u64 {
        let mut r = Rng(seed.wrapping_mul(0x2545_f491_4f6c_dd1d) | 1);
        let text: String = (0..1 + r.below(6)).map(|_| format!("{}{}", bits[r.below(bits.len() as u64) as usize], ["", " "][r.below(2) as usize])).collect();
        let q = Query { typing: r.below(2) == 0, speaker: (r.below(4) == 0).then(|| text.clone()), project: (r.below(4) == 0).then(|| text.clone()), ..Query::new(text.clone()) };
        for h in b.index.query(&q).unwrap_or_else(|e| panic!("{text:?}: {e:#}")) {
            h.marks.iter().for_each(|m| { let _ = &h.text[m.clone()]; });
        }
    }
}

/// Projects are edited, renamed, deleted and damaged while two copies index and search.
#[test]
fn race_a_refresh_never_fails_because_another_copy_was_faster() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let b = Bench::new();
    for i in 0..30 { b.say(&format!("P{i}"), &["alpha start", &format!("unique{i}")]); }
    let done = AtomicBool::new(false);
    let problems = Mutex::new(vec![]);
    std::thread::scope(|s| {
        let readers: Vec<_> = (0..3).map(|_| s.spawn(|| {
            let other = corrections::open(b.dir.path()).unwrap();
            let mut n = 0;
            while !done.load(Ordering::Relaxed) {
                if let Err(e) = other.refresh(|_| true) { problems.lock().unwrap().push(format!("{e:#}")); }
                for q in ["alpha", "beta", "\"alpha start\"", "alhpa"] { n += other.search(&Query::new(q)).unwrap().hits.len(); }
            }
            n
        })).collect();
        let mut rng = Rng(11);
        let root = b.dir.path().join("projects");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(12);
        let mut n = 0;
        while std::time::Instant::now() < until {
            n += 1;
            let dir = root.join(format!("P{}", rng.below(30)));
            let file = dir.join("call.verbatim.json");
            match rng.below(5) {
                0 => { let _ = fs::remove_file(&file); }
                1 => { let _ = fs::write(&file, "{ damaged"); }
                2 => { let _ = fs::rename(&file, dir.join(format!("renamed{n}.verbatim.json"))); }
                _ => { let title = dir.file_name().unwrap().to_string_lossy().into_owned();
                       let mut p = Project::new_empty(title); p.names = vec!["Ann".into()].into();
                       p.rows = vec![row(0., 0, &format!("beta number{n}")), row(9., 0, "alpha start")];
                       let _ = p.save_to(&file); }
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        done.store(true, Ordering::Relaxed);
        println!("{n} changes, hits {:?}", readers.into_iter().map(|r| r.join().unwrap()).collect::<Vec<_>>());
    });
    // Damaged files may keep their last readable version, so they go before comparing.
    for d in fs::read_dir(b.dir.path().join("projects")).unwrap().flatten() {
        for f in fs::read_dir(d.path()).unwrap().flatten() {
            if fs::read(f.path()).unwrap() == b"{ damaged" { fs::remove_file(f.path()).unwrap(); }
        }
    }
    b.index.refresh(|_| true).unwrap();
    let fresh_dir = tempfile::tempdir().unwrap();
    let fresh = corrections::open(fresh_dir.path()).unwrap();
    fresh.add_folder(&b.dir.path().join("projects")).unwrap();
    fresh.refresh(|_| true).unwrap();
    let list = |i: &Index, q: &str| { let mut v: Vec<_> = i.search(&Query { limit: 1000, ..Query::new(q) }).unwrap().hits.into_iter().map(|h| (h.project_path, h.start as i64, h.text)).collect(); v.sort(); v };
    for q in ["alpha", "beta", "start", "unique3"] { assert_eq!(list(&b.index, q), list(&fresh, q), "{q}"); }
    let problems = problems.into_inner().unwrap();
    assert!(problems.is_empty(), "the index ended up right, but {} refreshes failed: {:?}", problems.len(), problems[0]);
}

/// The index file with random bytes changed. It can always be made again from the projects.
#[test]
fn a_damaged_index_is_always_made_again() {
    let left = std::sync::Mutex::new(1..=60);
    let bad = std::sync::Mutex::new(vec![]);
    // Six at a time, since each of them writes a whole index.
    let work = || loop {
        let Some(seed) = left.lock().unwrap().next() else { break };
        let b = Bench::new();
        for i in 0..12 {
            let lines: Vec<String> = (0..40).map(|l| format!("alpha word{} thing{l}", i * 40 + l)).collect();
            b.say(&format!("P{i}"), &lines.iter().map(String::as_str).collect::<Vec<_>>());
        }
        b.index.refresh(|_| true).unwrap();
        let Bench { dir, index } = b;
        drop(index);
        let file = index_file(dir.path());
        let mut raw = fs::read(&file).unwrap();
        let mut rng = Rng(seed);
        let at = 4096 + rng.below(raw.len() as u64 - 8192) as usize;
        for x in &mut raw[at..at + 3000] { *x = rng.below(256) as u8; }
        fs::write(&file, raw).unwrap();
        let mut problem = String::new();
        // Started three times, as an owner would.
        for _ in 0..3 {
            let step = (|| -> Result<usize> {
                let i = corrections::open(dir.path())?;
                i.refresh(|_| true)?;
                Ok(i.search(&Query { limit: 1000, ..Query::new("alpha") })?.hits.len())
            })();
            problem = match step { Ok(480) => { problem.clear(); break } Ok(n) => format!("{n} of 480 lines found, no error"), Err(e) => format!("{e:#}") };
        }
        if !problem.is_empty() { bad.lock().unwrap().push(format!("seed {seed}, byte {at}: {problem}")); }
    };
    std::thread::scope(|s| for _ in 0..6 { s.spawn(work); });
    let bad = bad.into_inner().unwrap();
    assert!(bad.is_empty(), "{} of 60 stay broken after three starts:\n{}", bad.len(), bad.join("\n"));
}
#[test]
fn a_damaged_folder_list_is_not_dropped_silently() {
    let b = Bench::new();
    let more = tempfile::tempdir().unwrap();
    b.index.add_folder(more.path()).unwrap();
    let file = b.dir.path().join("search/folders.json");
    let mut raw = fs::read(&file).unwrap();
    raw.pop();
    fs::write(&file, &raw).unwrap();
    // What every start of the app does.
    let again = corrections::open(b.dir.path()).unwrap();
    let r = again.set_app("Other", Some(b.dir.path().join("elsewhere")));
    assert!(r.is_err() || fs::read_to_string(&file).unwrap().contains(&*more.path().file_name().unwrap().to_string_lossy()), "the added folder is gone for good: {}", fs::read_to_string(&file).unwrap());
}
/// The race above, step by step: another copy removed the project before this one could move it.
#[test]
fn moving_a_project_another_copy_removed_is_not_an_error() {
    let b = Bench::new();
    let file = b.say("One", &["alpha"]);
    let found = FoundFile { path: file.clone(), size: 1, modified: 1, since: 0, correction: Some(String::new()) };
    let db = connect(b.dir.path()).unwrap();
    let r = relocate(&db, 77, &key(&file), &found, Some(&corrections::DATES));
    assert!(matches!(r, Ok(false)), "its comment promises `false`, got {:?}", r.map_err(|e| e.to_string()));
}
#[test]
fn ok_read_everything_again_repairs_any_damage() {
    for seed in 1..=40 {
        let b = Bench::new();
        for i in 0..6 { b.say(&format!("P{i}"), &(0..40).map(|_| "alpha beta gamma").collect::<Vec<_>>()); }
        b.index.refresh(|_| true).unwrap();
        let Bench { dir, index } = b;
        drop(index);
        let file = index_file(dir.path());
        let mut raw = fs::read(&file).unwrap();
        let mut rng = Rng(seed);
        let at = 4096 + rng.below(raw.len() as u64 - 8192) as usize;
        for x in &mut raw[at..at + 3000] { *x = rng.below(256) as u8; }
        fs::write(&file, raw).unwrap();
        let i = corrections::open(dir.path()).unwrap();
        i.reset().unwrap();
        i.refresh(|_| true).unwrap();
        assert_eq!(i.search(&Query { limit: 1000, ..Query::new("alpha") }).unwrap().hits.len(), 240, "seed {seed}");
    }
}
/// Two saves of the same length in one tick of the clock, with a read in between. The clock of
/// a NAS may be wrong in both directions.
#[test]
fn a_save_that_looks_like_the_last_one_is_noticed() {
    for clock in [0, 600, -600, 90_000] {
        let b = Bench::new();
        let file = b.say("One", &["alpha"]);
        let refresh = || b.index.refresh(|_| true).unwrap();
        let now = SystemTime::now();
        let time = if clock < 0 { now - Duration::from_secs(600) } else { now + Duration::from_secs(clock as u64) };
        let write = |text: &str| {
            fs::write(&file, fs::read_to_string(&file).unwrap().replace("alpha", text).replace("gamma", text)).unwrap();
            fs::File::options().write(true).open(&file).unwrap().set_modified(time).unwrap();
        };
        // The first saves here come within one tick, also on a PC that takes longer for them.
        let db = connect(b.dir.path()).unwrap();
        let since = || db.query_row("SELECT since FROM projects", [], |r| r.get::<_, i64>(0)).unwrap();
        let within_the_tick = || {
            assert!(since() > 0);
            // Later than now counts as now.
            db.execute("UPDATE projects SET since = since + ?1", [DAY]).unwrap();
        };
        write("alpha");
        refresh();
        within_the_tick();
        write("gamma");
        refresh();
        assert_eq!((b.count("gamma"), b.count("alpha")), (1, 0), "clock off by {clock} s");
        // Again after a refresh that found nothing new, still within the tick.
        within_the_tick();
        refresh();
        within_the_tick();
        write("omega");
        refresh();
        assert_eq!((b.count("omega"), b.count("gamma")), (1, 0), "clock off by {clock} s");
        // Once a tick has passed, it is read one last time and then left alone.
        assert!(since() > 0);
        db.execute("UPDATE projects SET since = since - ?1", [TICK + 1]).unwrap();
        refresh();
        assert_eq!(since(), 0);
        let mut told = 0;
        b.index.refresh(|p| { told += p.total; true }).unwrap();
        assert_eq!(told, 0, "an unchanged project was read again");
    }
}
#[test]
fn old_files_are_read_once() {
    let b = Bench::new();
    let file = b.say("One", &["alpha"]);
    fs::File::options().write(true).open(&file).unwrap().set_modified(SystemTime::now() - Duration::from_secs(200_000)).unwrap();
    b.index.refresh(|_| true).unwrap();
    let mut told = 0;
    b.index.refresh(|p| { told += p.total; true }).unwrap();
    assert_eq!(told, 0);
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 11) % n
    }
}
