//! A drive that takes its time: the window is drawn meanwhile, and nothing is lost.
use super::*;
use crate::ui::later::wait_only;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

/// Draws until this holds.
fn until(s: &mut Session, what: &str, done: impl Fn(&Session) -> bool) {
    let start = Instant::now();
    while !done(s) {
        assert!(start.elapsed() < Duration::from_secs(30), "{what} never happened");
        std::thread::sleep(Duration::from_millis(5));
        s.step(vec![], vec![]);
    }
    s.settle();
}

fn saved(dir: &std::path::Path, name: &str) -> PathBuf {
    let mut p = Project::new_empty(name.into());
    p.names = vec!["Ann".into()].into();
    p.rows.push(TranscriptRow { start: 0.0, end: 1.0, text: format!("This is {name}"), speaker: 0, source: "audio".into(), needs_review: false, words: vec![] });
    let path = dir.join(format!("{name}.verbatim.json"));
    p.save_to(&path).unwrap();
    path
}

#[test]
fn only_the_last_project_asked_for_opens() {
    let dir = tempfile::tempdir().unwrap();
    let (one, two) = (saved(dir.path(), "one"), saved(dir.path(), "two"));
    let mut s = session(dir.path(), vec2(1380.0, 840.0), 1.0, ActiveTab::AddAudio, false);
    s.settle();
    wait_only(Some(Duration::ZERO));
    let shown = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    for (path, name) in [(one, "one"), (two.clone(), "two")] {
        s.app.open_project_path(path);
        let shown = shown.clone();
        s.app.when_open(move |app| shown.borrow_mut().push((name, app.workbench.project.as_ref().unwrap().title.clone())));
    }
    until(&mut s, "the project", |s| s.app.opening.is_none() && s.app.behind.is_empty());
    wait_only(None);
    assert_eq!(s.app.workbench.project.as_ref().and_then(|p| p.path.clone()), Some(two));
    assert_eq!(s.app.tab, ActiveTab::Review);
    // What was asked of the first one isn't done to the second.
    assert_eq!(*shown.borrow(), [("two", "two".to_string())]);
}

#[test]
fn closing_waits_for_files_that_are_being_written() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), vec2(960.0, 620.0), 1.0, ActiveTab::AddAudio, false);
    wait_only(Some(Duration::ZERO));
    let (go_on, wait) = channel::<()>();
    let file = dir.path().join("export.txt");
    let to = file.clone();
    s.app.write_behind(move || { let _ = wait.recv(); std::fs::write(to, "all of it") }, |app, done| app.status_line = format!("{done:?}"));
    // Only looking at something holds nobody up.
    let (_never, forever) = channel::<()>();
    s.app.behind(move || forever.recv().is_ok(), |_, _| ());
    wait_only(None);
    s.settle();
    assert!(s.app.is_writing());
    // A drive that doesn't come back gets its time and no more.
    let start = Instant::now();
    s.app.finish_behind(Duration::from_millis(200));
    assert!(start.elapsed() < Duration::from_secs(5) && s.app.is_writing());
    std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(100)); go_on.send(()) });
    s.app.finish_behind(Duration::from_secs(30));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "all of it");
    assert_eq!((s.app.is_writing(), s.app.behind.len(), s.app.status_line.as_str()), (false, 1, "Ok(Ok(()))"));
}

/// Removing asks first, takes only the profile in use, and sends nothing to another one.
#[test]
fn an_api_profile_is_removed_after_a_question() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), vec2(1380.0, 2200.0), 1.0, ActiveTab::Settings, false);
    let profile = |name: &str| ApiProfile { name: name.into(), base_url: "https://api.example.com/v1".into(), api_key: String::new(), model: "m".into() };
    s.app.settings.api_profiles = ["First", "Second", "Third"].map(profile).to_vec();
    s.app.settings.active_api_profile = 1;
    s.settle();
    let names = |s: &Session| s.app.settings.api_profiles.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
    s.click_on("Remove Profile");
    assert!(!s.places("*Remove “Second”?").is_empty());
    s.click_on("Cancel");
    assert_eq!(names(&s), ["First", "Second", "Third"]);
    assert!(s.places("*Remove “Second”?").is_empty());
    s.click_on("Remove Profile");
    assert!(!s.places("*nothing more is sent to a service").is_empty());
    // The one in the question is drawn last.
    s.click_on("Remove");
    assert_eq!(names(&s), ["First", "Third"]);
    assert!(s.app.settings.active_profile().is_none());
    assert_eq!(s.places("No profile gets audio until you choose one.").len(), 1);
}

/// What is typed holds when another page is opened.
#[test]
fn leaving_the_page_keeps_the_typed_folder() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out").display().to_string();
    let mut s = session(dir.path(), vec2(1380.0, 2200.0), 1.0, ActiveTab::Settings, false);
    s.settle();
    let label = s.find("Output Folder");
    s.click(pos2(label.x + 300.0, label.y));
    s.step(vec![egui::Event::Text(out.clone())], vec![]);
    s.step(vec![], vec![]);
    assert_eq!(s.app.settings.folder_watch.output_dir, "");
    s.app.tab = ActiveTab::Export;
    s.settle();
    assert_eq!(s.app.settings.folder_watch.output_dir, out);
}

/// An extension saves beside the project by itself. On a slow drive that would leave a file behind.
#[test]
fn an_extension_saves_nothing_while_a_project_is_being_deleted() {
    use std::{cell::RefCell, rc::Rc};
    struct Saves(PathBuf, Rc<RefCell<Vec<&'static str>>>);
    impl crate::ext::Extension for Saves {
        fn nav_items(&self, _host: &crate::ext::Host<'_>) -> Vec<crate::ext::NavItem> {
            vec![]
        }
        fn show(&mut self, _id: &str, _ui: &mut egui::Ui, _host: &mut crate::ext::Host<'_>) {}
        fn poll(&mut self, _ctx: &egui::Context, _host: &mut crate::ext::Host<'_>) {
            self.1.borrow_mut().push("saves");
            std::fs::write(&self.0, "a note").unwrap();
        }
        fn project_deleted(&mut self) {
            self.1.borrow_mut().push("deleted");
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let file = saved(dir.path(), "one");
    let note = dir.path().join("one.note.json");
    let did = Rc::new(RefCell::new(vec![]));
    let mut s = session(dir.path(), vec2(1380.0, 840.0), 1.0, ActiveTab::AddAudio, false);
    s.app.extension = Some(Box::new(Saves(note.clone(), did.clone())));
    s.settle();
    assert!(note.exists());

    let paths = s.app.listing().files_to_delete(Some(&file), None).unwrap();
    wait_only(Some(Duration::ZERO));
    let (go_on, wait) = channel::<()>();
    let too = note.clone();
    let delete = move |paths: &[PathBuf]| {
        std::fs::remove_file(too)?;
        let _ = wait.recv();
        paths.iter().try_for_each(std::fs::remove_file).map_err(Into::into)
    };
    s.app.delete_files(Some(file.clone()), paths, None, delete, |app, done| app.status_line = format!("{done:?}"));
    did.borrow_mut().clear();
    until(&mut s, "the deletion", |_| !note.exists());
    assert!(s.app.deleting && did.borrow().is_empty(), "{:?}", did.borrow());
    assert!(!note.exists(), "it stays behind for good");
    go_on.send(()).unwrap();
    until(&mut s, "the end of it", |s| !s.app.deleting);
    wait_only(None);
    assert_eq!((s.app.status_line.as_str(), file.exists()), ("Some(Ok(()))", false));
    assert_eq!(did.borrow()[..2], ["deleted", "saves"], "and goes on after it");
}

/// A project that is open and has a change, in a folder that takes no save for now.
fn in_a_slow_folder(dir: &std::path::Path) -> (Session, PathBuf, crate::project::Lock) {
    let file = saved(dir, "one");
    let mut s = session(dir, vec2(960.0, 620.0), 1.0, ActiveTab::AddAudio, false);
    assert!(s.app.open_project_path(file.clone()));
    s.settle();
    let held = crate::project::Lock::take(&file).unwrap();
    wait_only(Some(Duration::ZERO));
    s.app.workbench.apply_row_changes(&[0], None, Some("Changed".into()), false);
    (s, file, held)
}

fn line(file: &std::path::Path) -> String {
    Project::load(file).unwrap().rows[0].text.clone()
}

#[test]
fn a_project_in_a_slow_folder_closes_once_it_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, file, held) = in_a_slow_folder(dir.path());
    assert!(!s.app.close_project());
    s.settle();
    assert_eq!((s.all("Saving…").len(), s.all("*is still being saved").len()), (1, 1));
    assert!(s.app.workbench.project.is_some() && line(&file) != "Changed");
    // Nothing in the project can be changed meanwhile.
    assert!(crate::focus::dialog_open(s.context()));
    drop(held);
    until(&mut s, "closing", |s| s.app.workbench.project.is_none());
    wait_only(None);
    assert_eq!((line(&file).as_str(), s.app.status_line.as_str()), ("Changed", "Closed the project."));
    assert!(s.all("Saving…").is_empty());
}

#[test]
fn another_project_opens_where_it_was_asked_to_once_the_first_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let two = saved(dir.path(), "two");
    let (mut s, file, held) = in_a_slow_folder(dir.path());
    assert!(s.app.open_project_path(two.clone()));
    let shown = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = shown.clone();
    s.app.when_open(move |app| { assert_eq!(app.workbench.project.as_ref().unwrap().title, "two"); count.set(count.get() + 1) });
    s.settle();
    assert_eq!((shown.get(), s.app.workbench.project.as_ref().unwrap().title.as_str()), (0, "one"));
    drop(held);
    until(&mut s, "opening", |_| shown.get() == 1);
    wait_only(None);
    assert_eq!((line(&file).as_str(), s.app.workbench.project.as_ref().unwrap().path.as_ref()), ("Changed", Some(&two)));
}

/// The way out if the folder never answers.
#[test]
fn a_copy_or_cancel_ends_the_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, file, held) = in_a_slow_folder(dir.path());
    assert!(!s.app.close_project());
    s.settle();
    s.click_on("Cancel");
    s.settle();
    assert!(s.all("Saving…").is_empty() && s.app.workbench.project.is_some());

    assert!(!s.app.close_project());
    s.settle();
    let elsewhere = tempfile::tempdir().unwrap();
    let copy = elsewhere.path().join("copy.verbatim.json");
    let ctx = s.context().clone();
    s.app.save_copy(&Unsaved::Slow { title: "one".into() }, copy.clone(), move |app, saved| {
        saved.unwrap();
        app.go_on(&ctx, Then::CloseProject);
    });
    until(&mut s, "closing", |s| s.app.workbench.project.is_none());
    assert_eq!((line(&copy).as_str(), line(&file).as_str()), ("Changed", "This is one"));
    // It is saved where it belongs as well, if that is ever possible.
    drop(held);
    let start = Instant::now();
    while line(&file) != "Changed" {
        assert!(start.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(20));
    }
    wait_only(None);
}

/// A save that fails after a while asks as always, and doesn't start over by itself.
#[test]
fn a_slow_save_that_fails_asks_what_to_do() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, file, held) = in_a_slow_folder(dir.path());
    assert!(!s.app.close_project());
    s.settle();
    let mut read_only = std::fs::metadata(&file).unwrap().permissions();
    read_only.set_readonly(true);
    std::fs::set_permissions(&file, read_only.clone()).unwrap();
    drop(held);
    until(&mut s, "the question", |s| !s.app.workbench.save_ok);
    assert_eq!((s.all("Changes Not Saved").len(), s.all("Try Again").len()), (1, 1));
    s.settle();
    assert_eq!(s.all("Changes Not Saved").len(), 1);
    #[allow(clippy::permissions_set_readonly_false)]
    read_only.set_readonly(false);
    std::fs::set_permissions(&file, read_only).unwrap();
    s.click_on("Try Again");
    until(&mut s, "closing", |s| s.app.workbench.project.is_none());
    wait_only(None);
    assert_eq!(line(&file), "Changed");
}

#[test]
fn regrouped_voices_wait_until_the_edits_are_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, file, held) = in_a_slow_folder(dir.path());
    let now = s.app.workbench.project.clone().unwrap();
    s.app.reclustering = now.revision().ok();
    let mut project = now.clone();
    project.names = vec!["Ann".into(), "Bob".into()].into();
    project.rows[0].speaker = 1;
    s.app.closing.regrouped = Some(Regrouped { project, message: "Two voices.".into(), original: s.app.reclustering.take() });
    let ctx = s.context().clone();
    s.app.when_saved(&ctx, Then::ShowRegrouped);
    s.settle();
    assert_eq!((s.all("Saving…").len(), s.app.workbench.project.as_ref().unwrap().names.len()), (1, 1));
    drop(held);
    until(&mut s, "the new groups", |s| s.app.workbench.project.as_ref().unwrap().names.len() == 2);
    wait_only(None);
    let on_disk = Project::load(&file).unwrap();
    assert_eq!((on_disk.rows[0].text.as_str(), on_disk.rows[0].speaker, on_disk.names.len()), ("Changed", 1, 2));
    assert!(s.all("Saving…").is_empty() && s.app.status_line.starts_with("Two voices."), "{}", s.app.status_line);
}

#[test]
fn the_own_version_takes_the_place_of_the_other_behind_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let file = saved(dir.path(), "one");
    let mut s = session(dir.path(), vec2(960.0, 620.0), 1.0, ActiveTab::AddAudio, false);
    s.app.open_project_path(file.clone());
    let mut other = Project::load(&file).unwrap();
    other.rows[0].text = "Theirs".into();
    other.save().unwrap();
    s.app.workbench.apply_row_changes(&[0], None, Some("Mine".into()), false);
    s.settle();
    assert_eq!(s.all("Use My Version").len(), 1);
    let held = crate::project::Lock::take(&file).unwrap();
    wait_only(Some(Duration::ZERO));
    s.click_on("Use My Version");
    s.settle();
    assert_eq!(s.all("Saving…").len(), 1);
    assert_eq!(line(&file), "Theirs");
    drop(held);
    until(&mut s, "the swap", |s| s.app.workbench.project.as_ref().unwrap().other_version.is_none());
    wait_only(None);
    s.settle();
    assert_eq!((line(&file).as_str(), s.app.workbench.project.as_ref().unwrap().path.as_ref()), ("Mine", Some(&file)));
    assert!(s.app.status_line.starts_with("Your version is the project now."), "{}", s.app.status_line);
}
