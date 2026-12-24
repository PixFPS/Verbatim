//! The Search page in the real window layout, without a window or audio device.
//! One test function, because a process runs one app.
use std::path::{Path, PathBuf};
use verbatim::{
    egui::{self, epaint::ClippedShape},
    ext::ActiveTab,
    project::{Project, TranscriptRow},
    ui::VerbatimApp,
};

/// Far longer than anything takes, because a busy PC may leave a thread waiting for seconds.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

struct Window {
    ctx: egui::Context,
    app: VerbatimApp,
    size: egui::Vec2,
    time: f64,
}
impl Window {
    fn frame(&mut self, mut events: Vec<egui::Event>) -> Vec<ClippedShape> {
        // Slow enough that two clicks are never a double click.
        self.time += 0.2;
        let modifiers = events.iter().find_map(|e| match e {
            egui::Event::Key { modifiers, .. } => Some(*modifiers),
            _ => None,
        });
        events.insert(0, egui::Event::ModifiersChanged(modifiers.unwrap_or_default()));
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        self.app.headless_frame(&self.ctx, input).shapes
    }
    fn texts(&mut self) -> Vec<(String, egui::Pos2)> {
        fn collect(shape: &egui::Shape, clip: egui::Rect, out: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Text(t) => {
                    // Right-aligned text reaches left of its position.
                    let center = t.galley.rect.translate(t.pos.to_vec2()).center();
                    if clip.contains(center) {
                        out.push((t.galley.text().to_string(), center));
                    }
                }
                egui::Shape::Vec(all) => all.iter().for_each(|s| collect(s, clip, out)),
                _ => {}
            }
        }
        for _ in 0..3 {
            self.frame(vec![]);
        }
        let mut out = Vec::new();
        for s in self.frame(vec![]) {
            collect(&s.shape, s.clip_rect, &mut out);
        }
        out
    }
    /// The left edge of every text.
    fn lefts(&mut self) -> Vec<(String, f32)> {
        fn collect(shape: &egui::Shape, out: &mut Vec<(String, f32)>) {
            match shape {
                egui::Shape::Text(t) => out.push((t.galley.text().to_string(), t.pos.x)),
                egui::Shape::Vec(all) => all.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        self.frame(vec![]).iter().for_each(|s| collect(&s.shape, &mut out));
        out
    }
    /// The line Review has marked: the one level with the mark at its left edge.
    fn selected_line(&mut self) -> String {
        let bar = self.frame(vec![]).iter().find_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.fill == verbatim::theme::accent() && r.rect.width() == 2.5 && r.rect.left() > 200. => Some(r.rect),
            _ => None,
        });
        let bar = bar.expect("a marked line");
        let level: Vec<_> = self.texts().into_iter().filter(|(_, p)| bar.y_range().contains(p.y) && p.x > bar.left()).collect();
        level.into_iter().map(|t| t.0).max_by_key(|t| t.len()).unwrap()
    }
    fn at(&mut self, wanted: &str) -> Vec<egui::Pos2> {
        self.texts().into_iter().filter(|(t, _)| t == wanted).map(|(_, p)| p).collect()
    }
    fn shows(&mut self, wanted: &str) -> bool {
        self.texts().iter().any(|(t, _)| t.contains(wanted))
    }
    fn press(&mut self, pos: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
        self.frame(vec![egui::Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
        for _ in 0..3 {
            self.frame(vec![]);
        }
    }
    fn click(&mut self, wanted: &str) {
        let Some(pos) = self.at(wanted).first().copied() else { panic!("{wanted} is not shown: {:?}", self.texts()) };
        self.press(pos);
    }
    /// Chooses from an open menu, which is drawn over the page.
    fn pick(&mut self, wanted: &str) {
        let pos = *self.at(wanted).last().unwrap();
        self.press(pos);
    }
    fn wait_for(&mut self, wanted: &str) {
        self.wait(wanted, true);
    }
    fn wait(&mut self, wanted: &str, there: bool) {
        let started = std::time::Instant::now();
        while started.elapsed() < PATIENCE {
            if self.shows(wanted) == there {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{wanted}, wanted {there}: {:?}", self.texts());
    }
    fn write(&mut self, text: &str) {
        self.frame(vec![egui::Event::Text(text.into())]);
    }
    fn key(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
        let event = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        self.frame(vec![event(true)]);
        self.frame(vec![event(false)]);
    }
    fn search(&mut self, text: &str) {
        self.key(egui::Key::F, egui::Modifiers::COMMAND);
        self.write(text);
    }
}

fn save(dir: &Path, name: &str, lines: &[(usize, &str)], audio: bool) -> PathBuf {
    let folder = dir.join("projects").join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let mut p = Project::new_empty(name.into());
    p.names = vec!["Ana".into(), "Bo".into()].into();
    p.rows = lines.iter().enumerate().map(|(i, (speaker, text))| TranscriptRow {
        start: i as f64 * 2., end: i as f64 * 2. + 1.5, speaker: *speaker, text: text.to_string(),
        source: "audio".into(), needs_review: false, words: vec![],
    }).collect();
    if audio {
        let wav = folder.join("audio.wav");
        let mut raw = b"RIFF\x24\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x80\x3e\x00\x00\x00\x7d\x00\x00\x02\x00\x10\x00data\x00\x00\x00\x00".to_vec();
        raw.truncate(44);
        std::fs::write(&wav, raw).unwrap();
        p.audio_sources.insert("audio".into(), wav);
    }
    let file = folder.join("call.verbatim.json");
    p.save_to(&file).unwrap();
    file
}

#[test]
fn the_search_page_works_in_the_window() {
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: this is the only test in the process and no other thread runs yet.
    unsafe { std::env::set_var("VERBATIM_DATA_DIR", dir.path()) };
    verbatim::spec::install(verbatim::VERBATIM);
    let ctx = egui::Context::default();
    let app = VerbatimApp::headless(&ctx);
    let mut w = Window { ctx, app, size: egui::vec2(1380., 840.), time: 0. };

    w.click("Search");
    assert_eq!(w.app.tab(), ActiveTab::Search);
    w.wait_for("No Projects Yet");

    save(dir.path(), "2026-12-01 First", &[(0, "hello"), (0, "we missed Lijiang again"), (1, "sorry")], true);
    let second = save(dir.path(), "2026-12-05 Second", &[(1, "Größe"), (0, "nothing"), (1, "Lijiang market"), (0, "go there"), (1, "LIJIANG!")], false);
    let bytes = std::fs::read(&second).unwrap();
    std::fs::create_dir_all(dir.path().join("projects/bad")).unwrap();
    std::fs::write(dir.path().join("projects/bad/bad.verbatim.json"), "{").unwrap();
    // Coming back to the page looks for new projects right away.
    w.click("Settings");
    w.click("Search");
    w.wait_for("8 lines from 2 projects are ready");
    w.wait_for("1 project can't be read");

    // The box has the keyboard. Results come while typing.
    w.write("liji");
    w.wait_for("3 lines");
    let open = w.at("Open");
    assert_eq!(open.len(), 3);
    assert!(open.iter().all(|p| p.x == open[0].x), "the buttons line up");
    let texts = w.texts();
    let y = |t: &str| texts.iter().find(|(x, _)| x == t).unwrap_or_else(|| panic!("{t}: {texts:?}")).1.y;
    assert!(y("2026-12-05 Second") < y("2026-12-01 First"), "newest first");
    assert!(y("Ana: nothing") < y("Lijiang market") && y("Lijiang market") < y("Ana: go there"), "with the lines around it");
    assert!(w.shows("00:00:04") && w.shows("Ctrl+Enter"));

    // Typing more or clearing the box doesn't move it.
    w.search("grosse");
    // Until the answer comes, the lines of the search before stay.
    w.wait_for("Größe");
    w.search("zebra");
    w.wait_for("Nothing Found");
    w.search("when did we talk about lijiang");
    w.wait_for("everyday words were left out");

    // Filters.
    w.search("lijiang");
    w.wait_for("3 lines");
    w.click("Anyone");
    w.pick("Ana");
    w.wait("3 lines", false);
    assert!(w.shows("we missed Lijiang again") && w.at("Open").len() == 1);
    w.click("Ana");
    w.pick("Anyone");
    w.wait_for("3 lines");
    w.click("Any Time");
    w.pick("From / To");
    assert!(w.shows("2026-12-31") && w.at("Open").len() == 3);
    w.click("From / To");
    w.pick("Any Time");

    // Without its audio a line can't be played, and says why.
    w.key(egui::Key::Enter, egui::Modifiers::COMMAND);
    w.wait_for("The audio of this line is missing.");
    // No device in tests: the player answers, so the right file was found.
    for _ in 0..2 {
        w.key(egui::Key::ArrowDown, egui::Modifiers::NONE);
    }
    w.key(egui::Key::Enter, egui::Modifiers::COMMAND);
    w.wait_for("Audio playback error");
    assert_eq!(w.app.tab(), ActiveTab::Search);

    // Up, then Enter opens the second line found in the second project, in Review.
    w.key(egui::Key::ArrowUp, egui::Modifiers::NONE);
    w.key(egui::Key::Enter, egui::Modifiers::NONE);
    assert_eq!(w.app.tab(), ActiveTab::Review);
    assert!(w.shows("LIJIANG!") && w.shows("Größe"));
    // The heading starts where the lines under it do.
    let lefts = w.lefts();
    let left = |part: &str| lefts.iter().filter(|(t, _)| t.contains(part)).map(|(_, x)| *x).fold(0.0, f32::max);
    assert!((left("Transcript") - left("LIJIANG!")).abs() < 0.6, "{lefts:?}");

    // The search is still there. Clicking Open works too.
    w.click("Search");
    w.wait_for("3 lines");
    let open = w.at("Open");
    w.press(open[2]);
    assert_eq!(w.app.tab(), ActiveTab::Review);
    assert!(w.shows("sorry"));

    // A project deleted meanwhile is not opened, and leaves the results.
    w.click("Search");
    w.wait_for("3 lines");
    let open = w.at("Open");
    // While the index can't be written, the list can't notice and move another line there.
    let index = rusqlite::Connection::open(dir.path().join("search").join("index-6.sqlite")).unwrap();
    index.busy_timeout(PATIENCE).unwrap();
    index.execute_batch("BEGIN IMMEDIATE").unwrap();
    std::fs::remove_file(&second).unwrap();
    w.press(open[0]);
    drop(index);
    assert_eq!(w.app.tab(), ActiveTab::Search);
    w.wait("3 lines", false);
    w.wait_for("1 line");
    std::fs::write(&second, bytes).unwrap();

    // Two people talking at once: Review marks the one whose words were found.
    let both = save(dir.path(), "2026-12-07 Third", &[(0, "turn at the bakery"), (1, "wait for dessert")], false);
    let mut p = Project::load(&both).unwrap();
    (p.rows[0].start, p.rows[0].end, p.rows[1].start, p.rows[1].end) = (5., 11., 6., 7.);
    p.save_to(&both).unwrap();
    // Coming back looks right away; an open page looks only every few seconds.
    w.click("Settings");
    w.click("Search");
    w.search("bakery");
    w.wait_for("turn at the bakery");
    for (words, line) in [("bakery", "turn at the bakery"), ("dessert", "wait for dessert")] {
        w.click("Settings");
        w.click("Search");
        // Enter right after typing waits for the answer instead of opening an earlier one.
        w.search(words);
        w.key(egui::Key::Enter, egui::Modifiers::NONE);
        let started = std::time::Instant::now();
        while started.elapsed() < PATIENCE {
            if w.app.tab() == ActiveTab::Review {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            w.frame(vec![]);
        }
        assert_eq!(w.app.tab(), ActiveTab::Review);
        assert!(w.shows("1 selected"));
        assert_eq!(w.selected_line(), line);
    }
    w.click("Search");
    w.search("lijiang");
    w.wait_for("3 lines");

    // Another copy makes the index anew. Until every project was read, the page doesn't say
    // that nothing was found, and then finds it by itself.
    let other = verbatim::search::Index::open(dir.path()).unwrap();
    let index = rusqlite::Connection::open(dir.path().join("search").join("index-6.sqlite")).unwrap();
    index.busy_timeout(PATIENCE).unwrap();
    loop {
        other.reset().unwrap();
        index.execute_batch("BEGIN IMMEDIATE").unwrap();
        if !other.is_filled().unwrap() {
            break;
        }
        // The page was faster.
        index.execute_batch("ROLLBACK").unwrap();
    }
    w.search("lijiang market");
    w.wait_for("Reading Your Projects");
    assert!(!w.shows("Nothing Found"));
    index.execute_batch("ROLLBACK").unwrap();
    drop((index, other));
    w.wait_for("Lijiang market");
    w.search("lijiang");
    w.wait_for("3 lines");

    // Folders.
    w.click("Folders");
    assert!(w.shows("Where to Search") && w.shows("Verbatim projects") && w.shows("bad.verbatim.json"));
    w.click("Read Everything Again");

    // The smallest window. The lines go and come back while everything is read again.
    w.size = egui::vec2(960., 620.);
    let started = std::time::Instant::now();
    let open = loop {
        let texts = w.texts();
        let open: Vec<_> = texts.iter().filter(|(t, _)| t == "Open").map(|(_, p)| *p).collect();
        if !open.is_empty() && texts.iter().any(|(t, _)| t.contains("3 lines")) {
            break open;
        }
        assert!(started.elapsed() < PATIENCE, "the lines never came back: {texts:?}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert!(open.iter().all(|p| p.x < 960.));

    // A long name and a long line stay inside the page, at any size.
    let title = format!("2026-12-08 {}", "Garden committee summer planning ".repeat(8));
    let mut p = Project::load(&both).unwrap();
    p.title = title.clone();
    p.rows[0].text = format!("{} marmalade", "stay on the ground and wait ".repeat(30));
    p.save_to(&both).unwrap();
    w.click("Settings");
    w.click("Search");
    w.search("marmalade");
    w.wait_for("1 line");
    for size in [egui::vec2(960., 620.), egui::vec2(1380., 840.)] {
        w.size = size;
        w.search("ground wait");
        let in_order = |w: &mut Window| {
            let shapes = w.frame(vec![]);
            let mark = |s: &egui::Shape| matches!(s, egui::Shape::Rect(r) if r.fill == verbatim::theme::primary_bg() && r.rect.height() < 22.);
            let words = shapes.iter().position(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().ends_with("marmalade")));
            (shapes.iter().filter(|s| mark(&s.shape)).count(), shapes.iter().rposition(|s| mark(&s.shape)) < words)
        };
        // 30 times two words, some of them outside the view.
        let found = (0..6000).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            Some(in_order(&mut w)).filter(|f| f.0 == 60)
        });
        assert_eq!(found, Some((60, true)), "every mark is under all of the text");
        w.search("marmalade");
        w.wait_for("1 line");
        let texts = w.texts();
        let x = |t: &str| texts.iter().find(|(x, _)| x == t).unwrap_or_else(|| panic!("{t}: {texts:?}")).1.x;
        assert!(x("Open") < size.x - 40. && x("08 Dec 2026") < x("·  1 line") && x("·  1 line") < size.x - 40.);
    }
}
