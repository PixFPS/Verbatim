//! Synthetic projects only, saved the way Verbatim saves them.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use crate::project::{Project, TranscriptRow};

struct Bench {
    dir: tempfile::TempDir,
    index: Index,
}

fn project(title: &str, names: &[&str], lines: &[(usize, &str)]) -> Project {
    let mut p = Project::new_empty(title.into());
    p.names = names.iter().map(|n| n.to_string()).collect();
    p.rows = lines
        .iter()
        .enumerate()
        .map(|(i, (speaker, text))| TranscriptRow {
            start: i as f64 * 3.,
            end: i as f64 * 3. + 2.5,
            text: text.to_string(),
            speaker: *speaker,
            source: if *speaker == 0 { "mic" } else { "track_2" }.into(),
            needs_review: false,
            words: vec![],
        })
        .collect();
    p
}

impl Bench {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("projects")).unwrap();
        let index = corrections::open(dir.path()).unwrap();
        Self { dir, index }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(format!("projects/{name}/call.verbatim.json"))
    }
    fn save(&self, name: &str, names: &[&str], lines: &[(usize, &str)]) -> PathBuf {
        let path = self.path(name);
        project(name, names, lines).save_to(&path).unwrap();
        path
    }
    fn refresh(&self) -> Refreshed {
        let done = self.index.refresh(|_| true).unwrap();
        assert!(done.complete);
        done
    }
    /// The text of every hit, with the found words in brackets.
    fn find(&self, text: &str) -> Vec<String> {
        self.with(Query::new(text))
    }
    fn with(&self, query: Query) -> Vec<String> {
        self.index.query(&query).unwrap().iter().map(marked).collect()
    }
}

fn marked(hit: &Hit) -> String {
    let mut out = hit.text.clone();
    for m in hit.marks.iter().rev() {
        out.insert(m.end, ']');
        out.insert(m.start, '[');
    }
    out
}

#[test]
fn finds_words_phrases_and_unfinished_words() {
    let b = Bench::new();
    b.save("One", &["Ann", "Bo"], &[
        (0, "We lost Lijiang Market again."),
        (1, "The market was fine, Lijiang was not."),
        (0, "Größe zählt, sagt Müller."),
        (1, "Don't push O'Brien's door."),
        (0, "我们去丽江吧"),
        (1, "Встретимся в Йошкар-Оле 🎮 at the café"),
    ]);
    b.refresh();
    assert_eq!(b.find("LIJIANG market"), ["We lost [Lijiang Market] again.".replace("[Lijiang Market]", "[Lijiang] [Market]"), "The [market] was fine, [Lijiang] was not.".into()]);
    assert_eq!(b.find("\"lijiang market\""), ["We lost [Lijiang Market] again."]);
    assert_eq!(b.find("„lost lij"), ["We [lost Lijiang] Market again."], "a quote still being typed");
    assert_eq!(b.find("lij").len(), 2);
    assert!(b.find("\"lij\"").is_empty(), "a finished quote is exact");
    assert!(b.with(Query { typing: false, ..Query::new("lij") }).is_empty());
    for (typed, found) in [
        ("grosse", "[Größe] zählt, sagt Müller."),
        ("MULLER", "Größe zählt, sagt [Müller]."),
        ("müller zahlt", "Größe [zählt], sagt [Müller]."),
        ("dont", "[Don't] push O'Brien's door."),
        ("don’t push", "[Don't] [push] O'Brien's door."),
        ("o'brien", "Don't push [O'Brien's] door."),
        ("丽江", "我们去[丽江]吧"),
        ("йошкар-оле", "Встретимся в [Йошкар-Оле] 🎮 at the café"),
        ("cafe", "Встретимся в Йошкар-Оле 🎮 at the [café]"),
    ] {
        let wanted = found.to_string();
        assert!(b.find(typed).contains(&wanted), "{typed}: {:?}", b.find(typed));
    }
    for nothing in ["", "  ", "\"", "!?", "\"\"", "zzzzqqqq", "AND", "* OR \"", "text:x"] {
        assert!(b.find(nothing).is_empty(), "{nothing}: {:?}", b.find(nothing));
    }
}

#[test]
fn a_hit_says_where_it_was_said() {
    let b = Bench::new();
    let path = b.dir.path().join("projects/20261220-200000_panel_Abc12345/meeting.verbatim.json");
    let mut p = project("Meeting", &["Ann", ""], &[(0, "first"), (1, "go to Lijiang now"), (0, "last")]);
    p.audio_sources.insert("mic".into(), path.with_file_name("mic.wav"));
    p.save_to(&path).unwrap();
    b.refresh();
    let hits = b.index.query(&Query::new("lijiang")).unwrap();
    let [h] = hits.as_slice() else { panic!("{hits:?}") };
    assert_eq!((h.project_path.as_path(), h.project_title.as_str()), (path.as_path(), "Meeting"));
    assert_eq!((h.line_index, h.last_line_index, h.speaker_index), (1, 1, 1));
    assert_eq!((h.speaker.as_str(), h.source.as_str(), h.start, h.end), ("Voice 02", "track_2", 3., 5.5));
    assert_eq!(&h.text[h.marks[0].clone()], "Lijiang");
    let (before, after) = (h.context_before.as_ref().unwrap(), h.context_after.as_ref().unwrap());
    assert_eq!((before.speaker.as_str(), before.text.as_str(), after.text.as_str(), after.start), ("Ann", "first", "last", 6.));
    let made = NaiveDateTime::parse_from_str("2026-12-20 20:00", "%Y-%m-%d %H:%M").unwrap().and_utc();
    assert_eq!((h.date, h.date_source), (Some(made.with_timezone(&chrono::Local).naive_local()), Some(recorded::Source::ProjectMade)));
    assert_eq!(b.index.audio_sources(&path).unwrap()["mic"], path.with_file_name("mic.wav"));
    let first = b.index.query(&Query::new("first")).unwrap();
    assert!(first[0].context_before.is_none() && first[0].context_after.is_some());
    assert_eq!(b.index.speakers().unwrap(), ["Ann"], "unnamed voices are not people to choose from");
}

#[test]
fn words_run_on_into_the_speakers_next_line() {
    let b = Bench::new();
    b.save("One", &["Ann", "Bo"], &[
        (0, "we should really go to"),
        (1, "wait"),
        (0, "Lijiang market"),
        (0, "and win there"),
        (1, "maybe not Lijiang"),
    ]);
    b.refresh();
    assert_eq!(b.find("\"go to lijiang\""), ["we should really [go to Lijiang] market"]);
    let hits = b.index.query(&Query::new("\"to lijiang market and\"")).unwrap();
    assert_eq!(hits.len(), 1, "three lines, one hit");
    assert_eq!((hits[0].line_index, hits[0].last_line_index, hits[0].end), (0, 3, 11.5));
    assert_eq!((hits[0].line.index, hits[0].line.end, hits[0].line.text.as_str()), (0, 2.5, "we should really go to"));
    assert_eq!(hits[0].context_after.as_ref().unwrap().text, "maybe not Lijiang");
    assert_eq!(b.find("market"), ["Lijiang [market]"], "a line is not repeated by the one before it");
    assert_eq!(b.find("wait lijiang"), Vec::<String>::new(), "another speaker's words don't count");
    // After a long pause it is a new thought.
    let mut p = project("Pause", &["Ann"], &[(0, "alpha"), (0, "bravo")]);
    p.rows[1].start = 60.;
    p.rows[1].end = 61.;
    p.save_to(&b.path("Pause")).unwrap();
    b.refresh();
    assert!(b.find("\"alpha bravo\"").is_empty());
}

#[test]
fn small_typos_come_after_the_real_word() {
    let b = Bench::new();
    b.save("One", &["Ann"], &[(0, "Lijiang was close"), (0, "Walter jumped"), (0, "it was light"), (0, "Lijang again")]);
    b.refresh();
    assert_eq!(b.find("lijiang"), ["[Lijiang] was close", "[Lijang] again"]);
    let hits = b.index.query(&Query::new("Watler")).unwrap();
    assert!(hits.len() == 1 && hits[0].similar);
    assert_eq!(b.find("waltr jumpd"), ["[Walter] [jumped]"]);
    assert!(b.find("lit").is_empty(), "short words are taken as typed");
    assert!(b.find("\"watler\"").is_empty(), "quotes are exact");
    assert!(!b.index.query(&Query::new("walter")).unwrap()[0].similar);
}

#[test]
fn a_question_finds_its_telling_words() {
    let b = Bench::new();
    b.save("One", &["Ann"], &[(0, "Lijiang was close"), (0, "when did we eat")]);
    b.refresh();
    let r = b.index.search(&Query::new("When did we talk about Lijiang?")).unwrap();
    assert!(r.loose && r.hits.len() == 1);
    assert_eq!(marked(&r.hits[0]), "[Lijiang] was close");
    let r = b.index.search(&Query::new("when did we")).unwrap();
    assert!(!r.loose && r.hits.len() == 1);
    assert_eq!(b.find("wann haben wir über Lijiang geredet"), ["[Lijiang] was close"]);
}

#[test]
fn word_packs_work_as_synonyms() {
    let b = Bench::new();
    let packs = b.dir.path().join("wordpacks");
    fs::create_dir(&packs).unwrap();
    fs::write(packs.join("names.json"), r#"{"name":"Names","words":[
        {"word":"Yuzu","heard_as":["you zoo"],"maybe":["shoes"]},
        {"word":"Route 66","heard_as":"route sixty six"}]}"#).unwrap();
    fs::write(packs.join("broken.json"), "{").unwrap();
    b.save("One", &["Ann"], &[(0, "use Yuzu now"), (0, "he used you zoo there"), (0, "new shoes"), (0, "Route sixty-six is behind")]);
    b.refresh();
    let both = ["use [Yuzu] now", "he used [you zoo] there"];
    assert_eq!(b.find("yuzu"), both);
    assert_eq!(b.find("yuz"), both, "while typing");
    assert_eq!(b.find("you zoo"), both);
    assert_eq!(b.find("used yuzu"), ["he [used] [you zoo] there", "[use] [Yuzu] now"], "near misses last");
    assert_eq!(b.find("route 66 behind"), ["[Route sixty-six] is [behind]"]);
    assert_eq!(b.find("\"yuzu\""), both[..1]);
}

#[test]
fn filters_narrow_the_search() {
    let b = Bench::new();
    b.save("2026-12-01 Meeting", &["Ann", "Bo"], &[(0, "good lunch"), (1, "bad lunch")]);
    b.save("2026-12-05 Workshop", &["BO", "Cy"], &[(0, "long lunch"), (1, "short lunch")]);
    b.refresh();
    let q = || Query::new("lunch");
    let day = |d| NaiveDateTime::parse_from_str(&format!("2026-12-{d:02} 00:00"), "%Y-%m-%d %H:%M").unwrap().date();
    assert_eq!(b.with(q()), ["long [lunch]", "short [lunch]", "good [lunch]", "bad [lunch]"], "newest first, then as said");
    assert_eq!(b.with(Query { speaker: Some("bo".into()), ..q() }), ["long [lunch]", "bad [lunch]"]);
    assert_eq!(b.with(Query { speaker: Some("nobody".into()), ..q() }).len(), 0);
    assert_eq!(b.with(Query { project: Some("workshop".into()), ..q() }), ["long [lunch]", "short [lunch]"]);
    let path = b.path("2026-12-01 Meeting").to_string_lossy().to_uppercase();
    assert_eq!(b.with(Query { project: Some(path), speaker: Some("Ann".into()), ..q() }), ["good [lunch]"]);
    assert_eq!(b.with(Query { from: Some(day(2)), ..q() }).len(), 2);
    assert_eq!(b.with(Query { from: Some(day(1)), to: Some(day(1)), ..q() }), ["good [lunch]", "bad [lunch]"]);
    assert_eq!(b.with(Query { from: Some(day(9)), ..q() }).len(), 0);
    let r = b.index.search(&Query { limit: 3, ..q() }).unwrap();
    assert!(r.more && r.hits.len() == 3);
}

#[test]
fn marks_a_lookalike_only_when_the_word_itself_is_missing() {
    let b = Bench::new();
    b.save("One", &["Ann"], &[(0, "next round take the high ground"), (0, "next round is ours")]);
    b.refresh();
    assert_eq!(b.find("ground"), ["next round take the high [ground]", "next [round] is ours"]);
}

#[test]
fn uses_and_follows_the_recording_date() {
    use recorded::Source;
    use crate::recorded::{Recorded, RecordedFrom};
    let b = Bench::new();
    let at = |day: u32| chrono::DateTime::parse_from_rfc3339(&format!("2026-11-{day:02}T12:00:00Z")).unwrap();
    let day = |d| chrono::NaiveDate::from_ymd_opt(2026, 11, d);
    let undated = b.save("Undated", &["Ann"], &[(0, "undated lunch")]);
    let titled = b.save("Meeting 2026-11-10", &["Ann"], &[(0, "titled lunch")]);
    let mut p = project("Import", &["Ann"], &[(0, "imported lunch")]);
    p.recorded = Some(Recorded { at: at(5), from: RecordedFrom::Container });
    let imported = b.path("Import");
    p.save_to(&imported).unwrap();
    b.refresh();
    let q = || Query::new("lunch");
    let dates = |b: &Bench| b.index.query(&q()).unwrap().iter().map(|h| (h.text.clone(), h.date.map(|d| d.date()), h.date_source)).collect::<Vec<_>>();
    let undated_row = || ("undated lunch".to_string(), None, None);
    assert_eq!(dates(&b), [
        ("titled lunch".into(), day(10), Some(Source::Title)),
        ("imported lunch".into(), day(5), Some(Source::Container)),
        undated_row(),
    ], "newest first, and without a date last");
    let listed: Vec<_> = b.index.projects().unwrap().iter().map(|p| p.date_source).collect();
    assert_eq!(listed, [Some(Source::Title), Some(Source::Container), None]);
    assert_eq!(b.with(Query { from: day(1), ..q() }).len(), 2, "no date is not in any range");
    assert_eq!(b.with(Query { project: Some("undated".into()), ..q() }), ["undated [lunch]"]);

    // Corrected: the project file stays the same, and the search follows.
    corrections::correct(&imported, Some(at(20))).unwrap();
    corrections::correct(&undated, Some(at(15))).unwrap();
    let done = b.refresh();
    assert_eq!((done.read, done.dated), (0, 2));
    assert_eq!(dates(&b), [
        ("imported lunch".into(), day(20), Some(Source::Corrected)),
        ("undated lunch".into(), day(15), Some(Source::Corrected)),
        ("titled lunch".into(), day(10), Some(Source::Title)),
    ]);
    assert_eq!(b.with(Query { from: day(20), to: day(20), ..q() }), ["imported [lunch]"]);
    assert!(b.with(Query { from: day(5), to: day(5), ..q() }).is_empty());
    assert_eq!(b.refresh(), Refreshed { complete: true, ..Default::default() }, "nothing left to do");
    corrections::correct(&imported, Some(at(2))).unwrap();
    assert_eq!(b.refresh().dated, 1);
    assert_eq!(b.with(Query { to: day(2), ..q() }), ["imported [lunch]"]);

    // An edit or a move keeps the correction. Taking it back brings the found date.
    p.rows[0].text = "imported long lunch".into();
    p.save_to(&imported).unwrap();
    assert_eq!(b.refresh().read, 1);
    assert_eq!(b.with(Query { to: day(2), ..q() }), ["imported long [lunch]"]);
    let moved = b.path("Elsewhere");
    fs::rename(imported.parent().unwrap(), moved.parent().unwrap()).unwrap();
    assert_eq!(b.refresh().moved, 1);
    assert_eq!(b.with(Query { to: day(2), ..q() }), ["imported long [lunch]"]);
    corrections::correct(&moved, None).unwrap();
    assert_eq!(b.refresh().dated, 1);
    assert_eq!(b.with(Query { from: day(5), to: day(5), ..q() }), ["imported long [lunch]"]);

    // A damaged correction doesn't count, and is looked at again until it is fixed.
    fs::write(corrections::correction_file(&titled), "{").unwrap();
    assert_eq!(b.refresh().dated, 0);
    corrections::correct(&titled, Some(at(1))).unwrap();
    assert_eq!(b.refresh().dated, 1);
    assert_eq!(b.with(Query { to: day(1), ..q() }), ["titled [lunch]"]);
    b.index.reset().unwrap();
    b.refresh();
    assert_eq!(b.with(Query { to: day(1), ..q() }), ["titled [lunch]"], "a new index finds the same");
}

#[test]
fn follows_edits_moves_and_deletions() {
    let b = Bench::new();
    let one = b.save("One", &["Ann"], &[(0, "alpha")]);
    let two = b.save("Two", &["Ann"], &[(0, "bravo")]);
    assert_eq!(b.refresh().read, 2);
    assert_eq!(b.refresh(), Refreshed { complete: true, ..Default::default() });
    // Same contents, newer time.
    let bytes = fs::read(&one).unwrap();
    fs::write(&one, &bytes).unwrap();
    assert_eq!(b.refresh().read, 0);
    b.save("One", &["Ann"], &[(0, "charlie"), (0, "delta")]);
    assert_eq!(b.refresh().read, 1);
    assert!(b.find("alpha").is_empty() && b.find("delta").len() == 1);
    let moved = b.path("Renamed");
    fs::rename(two.parent().unwrap(), moved.parent().unwrap()).unwrap();
    let done = b.refresh();
    assert_eq!((done.read, done.moved, done.removed), (0, 1, 0));
    assert_eq!(b.index.query(&Query::new("bravo")).unwrap()[0].project_path, moved);
    // A copy is another project.
    fs::create_dir(b.path("Copy").parent().unwrap()).unwrap();
    fs::copy(&moved, b.path("Copy")).unwrap();
    assert_eq!(b.refresh().read, 1);
    assert_eq!(b.find("bravo").len(), 2);
    fs::remove_dir_all(b.path("Copy").parent().unwrap()).unwrap();
    fs::remove_file(&moved).unwrap();
    assert_eq!(b.refresh().removed, 2);
    assert!(b.find("bravo").is_empty());
    assert_eq!(b.index.projects().unwrap().len(), 1);
    b.index.reset().unwrap();
    assert!(b.find("delta").is_empty());
    assert_eq!(b.refresh().read, 1);
    assert_eq!(b.find("delta").len(), 1);
}

#[test]
fn a_damaged_or_half_written_project_harms_nothing() {
    let b = Bench::new();
    let good = b.save("Good", &["Ann"], &[(0, "alpha")]);
    b.save("Other", &["Ann"], &[(0, "bravo")]);
    fs::create_dir(b.path("Bad").parent().unwrap()).unwrap();
    fs::write(b.path("Bad"), b"{\"title\":\"Bad\",\"rows\":[{\xff").unwrap();
    fs::create_dir(b.path("Empty").parent().unwrap()).unwrap();
    fs::write(b.path("Empty"), "").unwrap();
    fs::create_dir(b.path("Old").parent().unwrap()).unwrap();
    fs::write(b.path("Old").with_file_name("old.vdesk"), r#"{"title":"Old","names":["Ann"],"rows":[[0,1,"echo",0,"mic",false]]}"#).unwrap();
    assert_eq!(b.refresh().read, 3);
    let bad = |b: &Bench| b.index.projects().unwrap().into_iter().filter(|p| p.problem.is_some()).count();
    assert_eq!(bad(&b), 2);
    assert_eq!(b.find("echo").len(), 1);
    // Half of a save: the last good version stays until the file can be read again.
    let whole = fs::read(&good).unwrap();
    fs::write(&good, &whole[..whole.len() / 2]).unwrap();
    b.refresh();
    assert_eq!((b.find("alpha").len(), bad(&b)), (1, 3));
    fs::write(&good, &whole).unwrap();
    b.refresh();
    assert_eq!((b.find("alpha").len(), bad(&b)), (1, 2));
    b.save("Bad", &["Ann"], &[(0, "foxtrot")]);
    b.refresh();
    assert_eq!((b.find("foxtrot").len(), bad(&b)), (1, 1));
}

#[test]
fn searches_other_apps_and_added_folders_without_writing_there() {
    let b = Bench::new();
    let other = tempfile::tempdir().unwrap();
    let theirs = other.path().join("other/projects/a/a.verbatim.json");
    let added = other.path().join("Recordings/2026/deep/b.verbatim.json");
    project("A", &["Ann"], &[(0, "alpha")]).save_to(&theirs).unwrap();
    project("B", &["Ann"], &[(0, "bravo")]).save_to(&added).unwrap();
    let state = |p: &Path| (fs::read(p).unwrap(), fs::metadata(p).unwrap().modified().unwrap(), fs::read_dir(p.parent().unwrap()).unwrap().count());
    let before = (state(&theirs), state(&added));
    b.index.set_app("Other", Some(other.path().join("other"))).unwrap();
    b.index.add_folder(&other.path().join("Recordings")).unwrap();
    b.index.add_folder(&other.path().join("Recordings").join(".")).unwrap();
    assert!(b.index.add_folder(&added).is_err());
    assert_eq!(b.index.folders().added.len(), 1);
    assert_eq!(b.refresh().read, 2);
    // Another copy knows the same folders.
    assert_eq!(corrections::open(b.dir.path()).unwrap().folders(), b.index.folders());
    assert_eq!((state(&theirs), state(&added)), before);
    // An unplugged drive is not a deletion.
    let away = other.path().join("Away");
    fs::rename(other.path().join("Recordings"), &away).unwrap();
    assert_eq!(b.refresh().removed, 0);
    assert_eq!(b.find("bravo").len(), 1);
    fs::rename(&away, other.path().join("Recordings")).unwrap();
    assert_eq!(b.refresh().read, 0);
    b.index.remove_folder(&other.path().join("Recordings")).unwrap();
    assert_eq!(b.refresh().removed, 1);
    b.index.set_app("Other", None).unwrap();
    assert_eq!(b.refresh().removed, 1);
    assert!(b.find("alpha").is_empty() && theirs.is_file() && added.is_file());
}

/// Words are found without their accents, people are not.
#[test]
fn an_accent_makes_two_people() {
    let b = Bench::new();
    b.save("Call", &["Zoe", "Zoë", "ZOE "], &[(0, "alpha one"), (1, "alpha two"), (1, "alpha three"), (2, "alpha four")]);
    b.refresh();
    let names = b.index.speakers().unwrap();
    assert_eq!(names.iter().map(|n| n.trim().to_lowercase()).collect::<Vec<_>>(), ["zoe", "zoë"]);
    let said = |who: &str| b.with(Query { speaker: Some(who.into()), ..Query::new("alpha") }).len();
    assert_eq!((said("Zoe"), said("Zoë"), said("zoë")), (2, 2, 2));
}

/// Two apps share the index, and only one of them lets people correct dates. The other one leaves
/// those dates alone, whatever it reads.
#[test]
fn an_app_without_corrected_dates_keeps_those_of_another() {
    let b = Bench::new();
    let plain = Index::open(b.dir.path()).unwrap();
    let day = |i: &Index| i.projects().unwrap().iter().map(|p| (p.date.map(|d| d.date().to_string()), p.date_source)).collect::<Vec<_>>();
    let file = b.save("Meeting 2026-11-10", &["Ann"], &[(0, "alpha")]);
    corrections::correct(&file, corrections::typed("2026-03-01 21:00")).unwrap();
    // It finds the project first, and can't know about the correction.
    plain.refresh(|_| true).unwrap();
    assert_eq!(day(&plain), [(Some("2026-11-10".into()), Some(recorded::Source::Title))]);
    assert_eq!(b.refresh().dated, 1);
    let corrected = [(Some("2026-03-01".to_string()), Some(recorded::Source::Corrected))];
    assert_eq!(day(&plain), corrected);
    let settled = |i: &Index| assert_eq!(i.refresh(|_| true).unwrap(), Refreshed { complete: true, ..Default::default() }, "the two undo each other's work");
    settled(&plain);
    settled(&b.index);
    // Edited, then moved, and read by the app without dates each time.
    project("Meeting 2026-11-10", &["Ann"], &[(0, "alpha two")]).save_to(&file).unwrap();
    assert_eq!(plain.refresh(|_| true).unwrap().read, 1);
    assert_eq!(day(&plain), corrected);
    let moved = b.path("Elsewhere");
    fs::rename(file.parent().unwrap(), moved.parent().unwrap()).unwrap();
    assert_eq!(plain.refresh(|_| true).unwrap().moved, 1);
    assert_eq!(day(&plain), corrected);
    settled(&b.index);
    corrections::correct(&moved, None).unwrap();
    plain.refresh(|_| true).unwrap();
    assert_eq!(b.refresh().dated, 1);
    settled(&plain);
    assert_eq!(day(&plain), [(Some("2026-11-10".into()), Some(recorded::Source::Title))]);
}

/// What was said in a deleted project is gone, whichever app deleted it and whichever looks next.
/// That also goes for an app that was removed with all its data.
#[test]
fn projects_of_another_app_leave_the_index_with_it() {
    let b = Bench::new();
    let other = tempfile::tempdir().unwrap();
    let theirs = other.path().join("data");
    let file = |n: &str| theirs.join(format!("projects/{n}/call.verbatim.json"));
    for n in ["one", "two"] {
        project(n, &["Ann"], &[(0, "alpha")]).save_to(&file(n)).unwrap();
    }
    b.index.set_app("Other", Some(theirs.clone())).unwrap();
    assert_eq!(b.refresh().read, 2);
    let same = corrections::open(b.dir.path()).unwrap();
    assert_eq!(same.query(&Query::new("alpha")).unwrap().len(), 2);
    fs::remove_dir_all(file("one").parent().unwrap()).unwrap();
    assert_eq!(same.refresh(|_| true).unwrap().removed, 1);
    assert_eq!(b.find("alpha").len(), 1);
    fs::remove_dir_all(&theirs).unwrap();
    assert_eq!(b.refresh().removed, 1);
    assert!(b.find("alpha").is_empty());
}

#[test]
fn a_damaged_index_is_made_again() {
    let b = Bench::new();
    b.save("One", &["Ann"], &[(0, "alpha")]);
    b.refresh();
    let Bench { dir, index } = b;
    drop(index);
    fs::write(index_file(dir.path()), "this is not a database, but it is long enough to look like a file").unwrap();
    let index = corrections::open(dir.path()).unwrap();
    assert_eq!(index.refresh(|_| true).unwrap().read, 1);
    assert_eq!(index.query(&Query::new("alpha")).unwrap().len(), 1);
    // Damage in the middle, found while in use.
    drop(index);
    let mut raw = fs::read(index_file(dir.path())).unwrap();
    raw[4096..].fill(0xa5);
    fs::write(index_file(dir.path()), raw).unwrap();
    let index = corrections::open(dir.path()).unwrap();
    index.refresh(|_| true).unwrap();
    assert_eq!(index.query(&Query::new("alpha")).unwrap().len(), 1);
}

/// SQLite has other words than "damaged" for these.
#[test]
fn an_index_with_a_damaged_header_is_made_again() {
    for (at, to) in [(47, 5), (18, 0x7F), (19, 0x7F)] {
        let b = Bench::new();
        b.save("One", &["Ann"], &[(0, "alpha")]);
        b.refresh();
        b.save("Two", &["Ann"], &[(0, "alpha")]);
        let Bench { dir, index } = b;
        drop(index);
        let mut raw = fs::read(index_file(dir.path())).unwrap();
        raw[at] = to;
        fs::write(index_file(dir.path()), raw).unwrap();
        let index = corrections::open(dir.path()).unwrap_or_else(|e| panic!("byte {at}: {e:#}"));
        index.refresh(|_| true).unwrap_or_else(|e| panic!("byte {at}: {e:#}"));
        assert_eq!(index.query(&Query::new("alpha")).unwrap().len(), 2, "byte {at}");
    }
}

/// A crash or a power cut comes before the fingerprint. What was read until then stays, unless it
/// is damaged.
#[test]
fn an_index_that_was_cut_off_is_checked_and_kept() {
    let b = Bench::new();
    for i in 0..3 {
        b.save(&format!("P{i}"), &["Ann"], &[(0, "alpha"), (0, "beta")]);
    }
    b.refresh();
    let Bench { dir, index } = b;
    drop(index);
    let check = index_file(dir.path()).with_extension("check");
    let cut = || fs::write(&check, r#"{"state":1,"file":1}"#).unwrap();
    cut();
    let index = corrections::open(dir.path()).unwrap();
    assert_eq!(index.projects().unwrap().len(), 3);
    assert_eq!(index.refresh(|_| true).unwrap().read, 0);
    assert!(check::is_sealed(dir.path(), &lock(&index.reader).db).unwrap());
    // A line without its words, which SQLite doesn't mind.
    lock(&index.reader).db.execute("DELETE FROM words WHERE rowid = (SELECT max(id) FROM lines)", []).unwrap();
    drop(index);
    cut();
    let index = corrections::open(dir.path()).unwrap();
    assert_eq!(index.projects().unwrap().len(), 0);
    assert_eq!(index.refresh(|_| true).unwrap().read, 3);
}

/// Apps of different versions each keep their index. One that nobody uses goes, with what was
/// said in projects that are deleted by now.
#[test]
fn an_index_of_another_version_stays_while_an_app_uses_it() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("search");
    fs::create_dir_all(&folder).unwrap();
    let make = |version: i64, users: &[(&str, u64)]| {
        for ending in ["sqlite", "sqlite-wal", "check", "lock", "seal"] {
            fs::write(folder.join(format!("index-{version}.{ending}")), "").unwrap();
        }
        for (user, days) in users {
            let marker = fs::File::create(folder.join(format!("index-{version}.used-by-{user}"))).unwrap();
            marker.set_modified(SystemTime::now() - Duration::from_secs(days * 86_400)).unwrap();
        }
    };
    let left = || { let mut all: Vec<_> = fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect(); all.sort(); all };
    fs::write(folder.join("folders.json"), "{}").unwrap();
    make(VERSION, &[]);
    let mine = left();
    // Used by this app only, by nobody for a long time, and by nobody that is known.
    make(1, &[("one", 0)]);
    make(2, &[("one", 0), ("two", 61)]);
    make(3, &[]);
    delete_unused(dir.path(), "one");
    assert_eq!(left(), mine);
    // Another app still uses it, or has it open.
    make(1, &[("one", 0), ("two", 59)]);
    make(999, &[]);
    let open = Connection::open(folder.join("index-999.sqlite")).unwrap();
    open.execute_batch("CREATE TABLE t(x)").unwrap();
    delete_unused(dir.path(), "one");
    let now = left();
    assert!(now.contains(&"index-1.sqlite".into()) && now.contains(&"index-1.used-by-two".into()) && !now.contains(&"index-1.used-by-one".into()), "{now:?}");
    assert!(now.contains(&"index-999.sqlite".into()) && now.contains(&"index-999.check".into()), "{now:?}");
    drop(open);
    delete_unused(dir.path(), "two");
    assert_eq!(left(), mine);
    // Each start notes that it uses its own.
    let marker = used_by(dir.path(), "one");
    note_use(&marker);
    assert!(age(&marker).unwrap() < Duration::from_secs(60));
}

/// Moves what was written into the index file, as any copy of the app may at any time, and
/// looks whether a copy that starts now takes the index for damaged. That would empty it.
fn a_start_meanwhile_finds(dir: &Path, count: usize) {
    check::empty_journal(&Connection::open(index_file(dir)).unwrap()).unwrap();
    let index = corrections::open(dir).unwrap();
    assert_eq!(index.projects().unwrap().len(), count, "the index was emptied");
}

/// A change was written and has no fingerprint yet, or the one another copy just made.
#[test]
fn a_change_under_way_is_not_taken_for_damage() {
    let b = Bench::new();
    for name in ["One", "Two", "Three"] {
        b.save(name, &["Ann"], &[(0, "alpha"), (0, name)]);
    }
    b.refresh();
    fs::remove_dir_all(b.path("Three").parent().unwrap()).unwrap();
    let (dir, steps) = (b.dir.path().to_path_buf(), std::rc::Rc::new(std::cell::RefCell::new(Vec::new())));
    let did = steps.clone();
    MEANWHILE.set(Some(Box::new(move |step| {
        did.borrow_mut().push(step.to_string());
        if step == "before purged" {
            // Another copy finishes the change that has been written so far.
            check::seal(&dir, &mut Connection::open(index_file(&dir)).unwrap()).unwrap();
        }
        a_start_meanwhile_finds(&dir, 2);
    })));
    assert_eq!(b.refresh().removed, 1);
    MEANWHILE.take();
    assert_eq!(*steps.borrow(), ["before purged", "changed"]);
    a_start_meanwhile_finds(b.dir.path(), 2);
    assert_eq!(b.find("alpha").len(), 2);
}

/// One copy empties a damaged index, and another has filled it before the first is done.
#[test]
fn an_index_filled_while_it_is_tidied_stays() {
    let b = Bench::new();
    b.save("One", &["Ann"], &[(0, "alpha")]);
    b.refresh();
    let (dir, steps) = (b.dir.path().to_path_buf(), std::rc::Rc::new(std::cell::RefCell::new(Vec::new())));
    let did = steps.clone();
    // This copy has it open, so it can only be emptied and not deleted.
    let open = corrections::open(b.dir.path()).unwrap();
    MEANWHILE.set(Some(Box::new(move |step| {
        did.borrow_mut().push(step.to_string());
        if step == "cleared" {
            open.refresh(|_| true).unwrap();
        }
        a_start_meanwhile_finds(&dir, 1);
    })));
    b.index.reset().unwrap();
    MEANWHILE.take();
    assert_eq!(steps.borrow()[..2], ["cleared", "tidied"]);
    assert_eq!(b.find("alpha").len(), 1);
    a_start_meanwhile_finds(b.dir.path(), 1);
}

/// While someone reads for a long time, the file can't get its fingerprint.
#[test]
fn a_long_search_beside_a_change_is_no_damage() {
    let b = Bench::new();
    b.save("One", &["Ann"], &[(0, "alpha")]);
    b.refresh();
    let reader = Connection::open(index_file(b.dir.path())).unwrap();
    reader.execute_batch("BEGIN; SELECT count(*) FROM projects").unwrap();
    b.save("Two", &["Ann"], &[(0, "alpha")]);
    b.refresh();
    a_start_meanwhile_finds(b.dir.path(), 2);
    reader.execute_batch("ROLLBACK").unwrap();
    a_start_meanwhile_finds(b.dir.path(), 2);
    // Then the next look around makes it, and damage is noticed again.
    assert_eq!(b.refresh().read, 0);
    let Bench { dir, index } = b;
    assert!(check::is_sealed(dir.path(), &lock(&index.reader).db).unwrap());
}

/// Nothing found means something else before every project was read.
#[test]
fn a_search_says_that_projects_are_still_being_read() {
    let b = Bench::new();
    let filling = |b: &Bench| b.index.search(&Query::new("alpha")).unwrap().filling;
    assert!(filling(&b));
    for i in 0..6 {
        b.save(&format!("P{i}"), &["Ann"], &[(0, "alpha")]);
    }
    assert!(!b.index.refresh(|p| p.done < 3).unwrap().complete);
    assert!(filling(&b) && !b.index.is_filled().unwrap());
    b.refresh();
    assert!(!filling(&b));
    // Also when another copy starts over.
    corrections::open(b.dir.path()).unwrap().reset().unwrap();
    assert!(filling(&b));
    // And when no project or speaker fits.
    assert!(b.index.search(&Query { speaker: Some("Bo".into()), ..Query::new("alpha") }).unwrap().filling);
    b.refresh();
    assert!(!filling(&b));
}

#[test]
fn stopping_keeps_what_was_read() {
    let b = Bench::new();
    for i in 0..12 {
        b.save(&format!("P{i}"), &["Ann"], &[(0, "alpha")]);
    }
    let done = b.index.refresh(|p| p.done < 5).unwrap();
    assert!(!done.complete && done.read == 5);
    assert_eq!(b.find("alpha").len(), 5);
    assert_eq!(b.refresh().read, 7);
}

/// Two apps save projects while two copies update one index and a third searches it.
#[test]
fn many_programs_at_once() {
    let b = Bench::new();
    for i in 0..8 {
        b.save(&format!("P{i}"), &["Ann"], &[(0, "steady word"), (0, "take 0")]);
    }
    b.refresh();
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        let savers: Vec<_> = (0..2)
            .map(|app| {
                let b = &b;
                s.spawn(move || {
                    for take in 1..=60 {
                        // Both apps save the same projects.
                        let name = format!("P{}", (take + app) % 8);
                        let lines = [(0, "steady word".to_string()), (0, format!("take {take} of app {app}"))];
                        let lines: Vec<_> = lines.iter().map(|(s, t)| (*s, t.as_str())).collect();
                        // The two apps can collide with each other, as they do without an index.
                        let _ = project(&name, &["Ann"], &lines).save_to(&b.path(&name));
                    }
                })
            })
            .collect();
        for _ in 0..2 {
            s.spawn(|| {
                let index = corrections::open(b.dir.path()).unwrap();
                while !stop.load(Ordering::Relaxed) {
                    index.refresh(|_| true).unwrap();
                }
            });
        }
        s.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                assert_eq!(b.find("steady").len(), 8, "a project never disappears while it is saved");
            }
        });
        let failed = savers.into_iter().any(|t| t.join().is_err());
        stop.store(true, Ordering::Relaxed);
        assert!(!failed);
    });
    b.refresh();
    for i in 0..8 {
        let saved = Project::load(&b.path(&format!("P{i}"))).unwrap();
        let q = Query { project: Some(format!("P{i}")), ..Query::new("take") };
        assert_eq!(b.index.query(&q).unwrap()[0].text, saved.rows[1].text);
    }
    let count = |sql: &str| b.index.read(|r| Ok(r.db.query_row(sql, [], |r| r.get::<_, i64>(0))?)).unwrap();
    assert_eq!((count("SELECT count(*) FROM lines"), count("SELECT count(*) FROM projects")), (16, 8));
}

/// One app saving over and over never gets an error from the index reading along.
#[test]
fn reading_never_blocks_a_save() {
    let b = Bench::new();
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                b.index.refresh(|_| true).unwrap();
            }
        });
        let saved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for take in 0..150 {
                b.save("One", &["Ann"], &[(0, &format!("take {take}"))]);
            }
        }));
        stop.store(true, Ordering::Relaxed);
        assert!(saved.is_ok());
    });
    b.refresh();
    assert_eq!(b.find("\"take 149\"").len(), 1);
}

/// `cargo test --release -p verbatim search_speed -- --ignored --nocapture`
#[test]
#[ignore = "measures speed with a million words; run it in release"]
fn search_speed() {
    const PROJECTS: usize = 600;
    const LINES: usize = 200;
    let b = Bench::new();
    // Word frequencies like speech: a few words make up most of it.
    let mut seed = 7_u64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let syllables = ["ka", "lo", "mi", "ter", "san", "du", "ver", "pol", "eng", "ri", "zu", "bach", "ne", "tio", "gra", "wis"];
    let common = ["the", "we", "go", "and", "to", "push", "lunch", "right", "they", "have", "point", "now"];
    let vocabulary: Vec<String> = (0..30_000).map(|_| (0..2 + random() % 3).map(|_| syllables[random() as usize % 16]).collect()).collect();
    let mut words = 0;
    let mut bytes = 0;
    for p in 0..PROJECTS {
        let mut saved = project(&format!("Session {p}"), &["Ann", "Bo", "Cy", "Dee"], &[]);
        for l in 0..LINES {
            let text: Vec<&str> = (0..9)
                .map(|_| if random() % 2 == 0 { common[random() as usize % 12] } else {
                    // Squared, so low positions come up far more often.
                    let at = (random() % 1000) as f64 / 1000.;
                    &vocabulary[(at * at * at * 30_000.) as usize]
                })
                .collect();
            let mut text = text.join(" ");
            if p % 40 == 7 && l == 100 {
                text += " Lijiang Market";
            }
            let start = l as f64 * 2.;
            let timing = |(i, w): (usize, &str)| crate::project::WordTiming { start: start + i as f64 * 0.2, end: start + i as f64 * 0.2 + 0.2, text: w.into(), probability: Some(0.9) };
            let timings: Vec<_> = text.split(' ').enumerate().map(timing).collect();
            words += timings.len();
            saved.rows.push(TranscriptRow { start, end: start + 2., speaker: random() as usize % 4, source: "track_1".into(), needs_review: false, words: timings, text });
        }
        let path = b.path(&format!("S{p}"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let raw = serde_json::to_vec_pretty(&saved).unwrap();
        bytes += raw.len();
        fs::write(path, raw).unwrap();
    }
    let ms = |t: std::time::Instant| t.elapsed().as_secs_f64() * 1000.;
    println!("{PROJECTS} projects, {} lines, {words} words, {} MB", PROJECTS * LINES, bytes >> 20);
    let t = std::time::Instant::now();
    assert_eq!(b.refresh().read, PROJECTS);
    println!("first index      {:8.0} ms, {} MB", ms(t), fs::metadata(index_file(b.dir.path())).unwrap().len() >> 20);
    let t = std::time::Instant::now();
    assert_eq!(b.refresh().read, 0);
    println!("nothing changed  {:8.1} ms", ms(t));
    b.save("S5", &["Ann"], &[(0, "changed")]);
    let t = std::time::Instant::now();
    assert_eq!(b.refresh().read, 1);
    println!("one changed      {:8.1} ms", ms(t));
    let t = std::time::Instant::now();
    b.index.warm().unwrap();
    println!("typo lookup      {:8.1} ms", ms(t));
    let mut worst: f64 = 0.;
    let ann = || Some("Ann".to_string());
    for (name, q) in [
        ("rare word", Query::new("lijiang")),
        ("unfinished", Query::new("lij")),
        ("two letters", Query::new("li")),
        ("typo", Query::new("lijang towr")),
        ("phrase", Query::new("\"lijiang market\"")),
        ("common word", Query::new("push")),
        ("three common", Query::new("we push point")),
        ("common phrase", Query::new("\"push the point\"")),
        ("common, one speaker", Query { speaker: ann(), ..Query::new("lunch") }),
        ("common, one project", Query { project: Some("Session 100".into()), ..Query::new("lunch") }),
        ("question", Query::new("when did we talk about lijiang")),
        ("nothing", Query::new("qqqqqqq")),
    ] {
        let mut times: Vec<f64> = (0..15).map(|_| { let t = std::time::Instant::now(); b.index.search(&q).unwrap(); ms(t) }).collect();
        times.sort_by(f64::total_cmp);
        let hits = b.index.search(&q).unwrap().hits.len();
        println!("{name:20} median {:6.1} ms, slowest {:6.1} ms, {hits} hits", times[7], times[14]);
        worst = worst.max(times[7]);
    }
    assert!(worst < 250., "a search should feel instant");
}

/// Projects name the files beside them, and old ones hold full paths, so both survive a move.
#[test]
fn the_audio_is_found_after_the_project_moved() {
    let b = Bench::new();
    let folder = b.dir.path().join("projects/first place");
    let file = folder.join("call.verbatim.json");
    let mut p = project("Call", &["Ann"], &[(0, "bread and butter")]);
    p.audio_sources.insert("mic".into(), folder.join("Ann's microphone.wav"));
    p.save_to(&file).unwrap();
    fs::write(folder.join("Ann's microphone.wav"), "sound").unwrap();
    assert!(!fs::read_to_string(&file).unwrap().contains("first place"), "only the file name is saved");

    let old = b.path("old");
    let gone = b.dir.path().join("another PC").join("old mic.wav");
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    saved["audio_sources"]["mic"] = gone.to_string_lossy().into();
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    fs::write(&old, saved.to_string()).unwrap();
    fs::write(old.with_file_name("old mic.wav"), "sound").unwrap();
    b.refresh();

    let moved = b.dir.path().join("projects/second place");
    fs::rename(&folder, &moved).unwrap();
    b.refresh();
    let mut found: Vec<_> = b.index.query(&Query::new("butter")).unwrap().into_iter().map(|h| {
        // As the Search page, Review and the session pages look for it.
        let mut listed = Project::new_empty(String::new());
        listed.path = Some(h.project_path.clone());
        listed.audio_sources = b.index.audio_sources(&h.project_path).unwrap().into_iter().collect();
        let audio = listed.resolve_audio_path(&h.source).expect("the audio is beside the project");
        assert_eq!(Project::load(&h.project_path).unwrap().resolve_audio_path(&h.source), Some(audio.clone()));
        assert_eq!(fs::read(&audio).unwrap(), b"sound");
        audio.file_name().unwrap().to_string_lossy().into_owned()
    }).collect();
    found.sort();
    assert_eq!(found, ["Ann's microphone.wav", "old mic.wav"]);
}
