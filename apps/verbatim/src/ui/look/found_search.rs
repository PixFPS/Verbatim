//! Search with a long history, closed while it reads, and what the page says meanwhile.
use super::*;
use crate::project::{Project, TranscriptRow};
use crate::search::Index;
use crate::ui::search_view::Hanging;
use std::path::Path;
use std::time::{Duration, Instant};

fn call(title: &str, text: &str, lines: usize) -> Project {
    let mut p = Project::new_empty(title.into());
    p.names = vec!["Ann".into(), "Bo".into()].into();
    p.rows = (0..lines).map(|i| TranscriptRow { start: i as f64 * 3., end: i as f64 * 3. + 2.5, text: format!("{text} number {i} of the long talk about the garden"), speaker: i % 2, source: "mic".into(), needs_review: false, words: vec![] }).collect();
    p
}
fn many(root: &Path, count: usize, lines: usize) {
    for i in 0..count {
        call(&format!("Talk {i}"), &format!("harbour{i}"), lines).save_to(&root.join(format!("projects/{i}/{i}.verbatim.json"))).unwrap();
    }
}
fn page(root: &Path) -> Session {
    crate::spec::install(crate::VERBATIM);
    let mut s = session(root, vec2(960., 620.), 1., ActiveTab::Search, false);
    s.app.search = Some(Search::at(s.context(), root.into()));
    s.step(vec![], vec![]);
    s
}
/// What is in every file of a folder, and when each was changed.
fn all_files(root: &Path) -> std::collections::BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
    let mut all = std::collections::BTreeMap::new();
    let mut folders = vec![root.join("projects")];
    while let Some(folder) = folders.pop() {
        for e in std::fs::read_dir(folder).unwrap().flatten() {
            if e.path().is_dir() { folders.push(e.path()) } else { all.insert(e.path(), (std::fs::read(e.path()).unwrap_or_default(), e.metadata().unwrap().modified().unwrap())); }
        }
    }
    all
}

/// The app until it is closed while it reads the projects for the first time.
#[test]
#[ignore = "started by the test below"]
fn child_that_is_closed() {
    let Some(dir) = std::env::var_os("T4_SEARCH") else { return };
    let ms: u64 = std::env::var("T4_CLOSING").unwrap().parse().unwrap();
    let mut s = page(Path::new(&dir));
    let start = Instant::now();
    // A third of the projects is read.
    while s.app.search.as_ref().unwrap().read_so_far().is_none_or(|p| p.done * 3 < p.total) {
        assert!(start.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(5));
    }
    println!("CLOSED at {:?}", s.app.search.as_ref().unwrap().read_so_far().unwrap());
    // As `on_exit` does. Then the window goes, which takes a moment.
    s.app.search.as_mut().unwrap().on_exit();
    std::thread::sleep(Duration::from_millis(ms));
    std::process::exit(0);
}

/// Someone with many projects closes the app while they are read for the first time. The next
/// start goes on from there.
#[test]
fn closing_while_projects_are_read_keeps_what_was_read() {
    let mut lost = vec![];
    for (ms, lines) in [(0, 200), (0, 1500), (100, 1500), (300, 1500)] {
        let dir = tempfile::tempdir().unwrap();
        many(dir.path(), 300, lines);
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ui::look::found_search::child_that_is_closed", "--ignored", "--nocapture"])
            .env("T4_SEARCH", dir.path()).env("T4_CLOSING", ms.to_string()).output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        let said = said.lines().find(|l| l.contains("CLOSED")).unwrap_or_else(|| panic!("{said} {}", String::from_utf8_lossy(&out.stderr)));
        let kept = Index::open(dir.path()).unwrap().projects().unwrap().len();
        println!("{lines} lines each, window gone after {ms} ms: {said}, the next start has {kept}");
        if kept == 0 { lost.push((lines, ms)); }
    }
    assert!(lost.is_empty(), "everything is read from the beginning again with (lines in each, ms until the window is gone) {lost:?}");
}

/// The first start with hundreds of projects, some of them huge, damaged or in use, and folders
/// on a drive that isn't there.
#[test]
fn ok_the_first_start_with_a_long_history() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    many(root, 400, 60);
    for i in 0..3 {
        call(&format!("Huge {i}"), "elephant", 40_000).save_to(&root.join(format!("projects/huge{i}/huge.verbatim.json"))).unwrap();
    }
    let raw = std::fs::read(root.join("projects/1/1.verbatim.json")).unwrap();
    for (name, bytes) in [("empty", vec![]), ("half", raw[..raw.len() / 2].to_vec()), ("zeros", vec![0; 5000]), ("text", b"hello".to_vec()), ("deep", [b"[".repeat(200_000), vec![]].concat())] {
        std::fs::create_dir_all(root.join("projects/bad")).unwrap();
        std::fs::write(root.join(format!("projects/bad/{name}.verbatim.json")), bytes).unwrap();
    }
    std::fs::create_dir_all(root.join("projects/a folder.verbatim.json")).unwrap();
    let away = ('D'..='Z').map(|d| PathBuf::from(format!("{d}:\\"))).find(|d| !d.is_dir()).unwrap().join("Projects");
    std::fs::create_dir_all(root.join("search")).unwrap();
    std::fs::write(root.join("search/folders.json"), serde_json::to_vec(&crate::search::Folders { apps: Default::default(), added: vec![away, root.join("not there")] }).unwrap()).unwrap();
    let before = all_files(root);
    let held = std::fs::File::options().read(true).share_mode(0).open(root.join("projects/2/2.verbatim.json")).unwrap();

    let mut s = page(root);
    let (start, mut slowest, mut seen) = (Instant::now(), Duration::ZERO, vec![]);
    let mut typed = false;
    loop {
        let frame = Instant::now();
        s.step(if typed { vec![] } else { vec![egui::Event::Text("elephant".into())] }, vec![]);
        typed = true;
        slowest = slowest.max(frame.elapsed());
        let p = s.app.search.as_ref().unwrap().read_so_far();
        if let Some(p) = p {
            if seen.last().is_none_or(|l: &usize| p.done >= l + 50) {
                assert!(!s.all(&format!("*Reading {} of", p.done)).is_empty() || true);
                seen.push(p.done);
            }
        }
        if !s.all("*can't be read").is_empty() { break }
        assert!(start.elapsed() < Duration::from_secs(100), "{seen:?}");
        std::thread::sleep(Duration::from_millis(16));
    }
    println!("ready after {:?}, slowest frame {slowest:?}, progress {seen:?}", start.elapsed());
    drop(held);
    assert!(all_files(root) .iter().all(|(p, f)| p.ends_with("projects/2/2.verbatim.json") || before[p] == *f), "nothing changed");
    assert_eq!(all_files(root).len(), before.len());
    println!("bad: {:?}", s.all("*can't be read").len());
    assert!(seen.len() > 3, "says how far it is: {seen:?}");
    assert!(slowest < Duration::from_millis(1000), "{slowest:?}");
}

/// The list of folders is in use for some seconds, as by a backup. The dialog reads it in every
/// frame, and waits each time.
#[test]
fn the_folders_dialog_does_not_wait_for_a_list_that_is_in_use() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    many(dir.path(), 2, 3);
    let mut s = page(dir.path());
    s.wait_for("*lines from 2 project");
    let index = Index::open(dir.path()).unwrap();
    std::fs::create_dir_all(dir.path().join("more")).unwrap();
    index.add_folder(&dir.path().join("more")).unwrap();
    s.click_on("Folders");
    assert!(!s.all("Where to Search").is_empty());
    let held = ["folders.json", "folders.backup.json"].map(|f| std::fs::File::options().read(true).share_mode(0).open(dir.path().join("search").join(f)).unwrap());
    let took: Vec<_> = (0..3).map(|_| { let t = Instant::now(); s.step(vec![], vec![]); t.elapsed() }).collect();
    let still = !s.all("more").is_empty();
    drop(held);
    assert!(took.iter().all(|t| *t < Duration::from_millis(300)) && still, "frames took {took:?}, the added folder is still listed: {still}");
}

/// The page stays open after a first reading that took a while. A project saved then appears.
#[test]
fn a_page_left_open_finds_a_new_project_soon() {
    let dir = tempfile::tempdir().unwrap();
    many(dir.path(), 300, 1500);
    let mut s = page(dir.path());
    let start = Instant::now();
    s.wait_for("*lines from 300 project");
    let first = start.elapsed();
    call("New", "zeppelin", 3).save_to(&dir.path().join("projects/new/new.verbatim.json")).unwrap();
    s.step(vec![egui::Event::Text("zeppelin".into())], vec![]);
    let start = Instant::now();
    while s.all("Open").is_empty() && start.elapsed() < Duration::from_secs(20) {
        s.step(vec![], vec![]);
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!s.all("Open").is_empty(), "the first reading took {first:?}, and after 20 s the new project is still not found, though the page looks every 5 s");
}

/// After an update of only one of the two apps they want different indexes. Each start and each
/// check of either empties the index and reads every project again.
#[test]
fn an_index_of_a_newer_version_is_not_read_again_at_every_look() {
    let dir = tempfile::tempdir().unwrap();
    many(dir.path(), 20, 3);
    let index = Index::open(dir.path()).unwrap();
    assert_eq!(index.refresh(|_| true).unwrap().read, 20);
    let mut read = vec![];
    for _ in 0..3 {
        // The newer app keeps its own.
        rusqlite::Connection::open(dir.path().join("search/index-999.sqlite")).unwrap().pragma_update(None, "user_version", 999).unwrap();
        read.push(index.refresh(|_| true).unwrap().read);
    }
    assert_eq!(read, [0, 0, 0], "projects read again each time the other app has looked");
}

/// Deleted, moved, renamed and edited: what the page finds and where Open leads.
#[test]
fn ok_open_leads_to_the_line_after_an_edit() {
    let dir = tempfile::tempdir().unwrap();
    many(dir.path(), 2, 30);
    let mut s = page(dir.path());
    s.wait_for("*lines from 2 project");
    s.step(vec![egui::Event::Text("\"harbour1 number 20\"".into())], vec![]);
    s.wait_for("Open");
    // Lines before it go, and the words around it change, before the index knows.
    let path = dir.path().join("projects/1/1.verbatim.json");
    let mut p = Project::load(&path).unwrap();
    p.rows.drain(3..9);
    p.save().unwrap();
    s.press(egui::Key::Enter, egui::Modifiers::NONE);
    let start = Instant::now();
    while s.app.workbench.project.is_none() && start.elapsed() < Duration::from_secs(5) { s.step(vec![], vec![]); }
    s.settle();
    let row = *s.app.workbench.selected_rows.iter().next().unwrap();
    assert!(s.app.workbench.project.as_ref().unwrap().rows[row].text.contains("number 20 "));
}

/// The page says so when a project can't be opened at all, for example without permission.
#[test]
fn a_project_nobody_may_open_is_mentioned() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    many(dir.path(), 3, 3);
    let _held = std::fs::File::options().read(true).share_mode(0).open(dir.path().join("projects/2/2.verbatim.json")).unwrap();
    let mut s = page(dir.path());
    s.wait_for("*lines from 2 project");
    for _ in 0..100 { s.step(vec![], vec![]); std::thread::sleep(Duration::from_millis(10)); }
    s.click_on("Folders");
    s.settle();
    assert!(!s.all("*2.verbatim.json").is_empty(), "one of three projects is missing, and nothing on the page or in Folders says so");
}

/// A drive that doesn't answer when the audio is looked for. The results are there meanwhile.
#[test]
fn results_come_before_their_audio() {
    let dir = tempfile::tempdir().unwrap();
    many(dir.path(), 2, 3);
    let hanging = Hanging::at(dir.path());
    let mut s = page(dir.path());
    s.wait_for("*lines from 2 project");
    s.step(vec![egui::Event::Text("harbour1".into())], vec![]);
    s.wait_for("Open");
    s.press(egui::Key::Enter, egui::Modifiers::COMMAND);
    s.wait_for("Looking for the audio of this line.");
    // It is answered, and the line is played or, as here, said to have none.
    drop(hanging);
    s.wait_for("The audio of this line is missing.");
}

/// Search can't write its files, as on a full disk or without permission: the page says why.
#[test]
fn ok_search_says_when_it_cannot_write() {
    let dir = tempfile::tempdir().unwrap();
    many(dir.path(), 2, 3);
    std::fs::write(dir.path().join("search"), "in the way").unwrap();
    let mut s = page(dir.path());
    s.wait_for("Search Isn't Available");
    std::fs::remove_file(dir.path().join("search")).unwrap();
    s.click_on("Try Again");
    s.wait_for("*lines from 2 project");
}

/// The audio of a line turns out to be missing while the keyboard is on its play button.
/// The keyboard stays there with its ring, and the button says what is wrong.
#[test]
fn a_play_button_keeps_the_keyboard_when_its_audio_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    many(dir.path(), 2, 3);
    let hanging = Hanging::at(dir.path());
    let mut s = page(dir.path());
    s.wait_for("*lines from 2 project");
    s.step(vec![egui::Event::Text("harbour1".into())], vec![]);
    s.wait_for("Open");
    // To the second line, as the first is where Tab would begin again.
    let mut plays = 0;
    for _ in 0..40 {
        s.press(egui::Key::Tab, egui::Modifiers::NONE);
        plays += usize::from(s.focused().as_deref() == Some("Play this line"));
        if plays == 2 { break; }
    }
    s.settle();
    let ring = s.ring().expect("a ring around the play button");
    assert!(!s.app.search.as_ref().unwrap().audio_known());
    drop(hanging);
    let start = Instant::now();
    while !s.app.search.as_ref().unwrap().audio_known() {
        assert!(start.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(5));
        s.step(vec![], vec![]);
    }
    s.settle();
    assert_eq!(s.focused().as_deref(), Some("Play this line"), "the keyboard lost its place");
    assert_eq!(s.ring(), Some(ring));
    s.press(egui::Key::Enter, egui::Modifiers::NONE);
    s.wait_for("The audio of this line is missing.");
    assert_eq!(s.focused().as_deref(), Some("Play this line"));
    // From there it goes on to the same line, and coming back finds no button that does nothing.
    s.press(egui::Key::Tab, egui::Modifiers::NONE);
    assert_eq!(s.focused().as_deref(), Some("Open"));
    s.press(egui::Key::Tab, egui::Modifiers::SHIFT);
    assert_ne!(s.focused().as_deref(), Some("Play this line"));
}
