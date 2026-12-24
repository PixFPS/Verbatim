//! "Save a Copy" for recordings that are only in memory.
use super::*;

fn first_sample(wav: &std::path::Path) -> f32 {
    let first = hound::WavReader::open(wav).unwrap().samples::<i16>().next().unwrap().unwrap();
    f32::from(first) / 32767.0
}

/// The dialog goes from one to the next and says how many are left. A copy that fails changes
/// nothing, and only a whole one lets go of its recording.
#[test]
fn recordings_in_memory_are_copied_one_by_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), vec2(1200.0, 800.0), 1.0, ActiveTab::Record, false);
    // Nothing can be written below a file.
    let full = dir.path().join("full");
    std::fs::write(&full, "x").unwrap();
    s.app.recovery.look_in(full.clone());
    let all = [("Ann", 0.2f32), ("Bo", 0.5), ("Cleo", 0.8)];
    for (title, level) in all {
        s.app.recovery.keep_in_memory(title, vec![level; 32_000], None);
    }
    for (n, (name, level)) in all.into_iter().enumerate() {
        let unsaved = s.app.safe_to_close().unwrap_err();
        let Unsaved::Recording { title, more, .. } = &unsaved else { panic!("{unsaved:?}") };
        assert_eq!((title.as_str(), *more), (name, 2 - n));

        s.app.save_copy(&unsaved, full.join("copy.wav"), |_, saved| assert!(saved.is_err()));
        s.app.finish_behind(std::time::Duration::from_secs(60));
        assert_eq!(s.app.recovery.levels_in_memory().len(), 3 - n);
        assert_eq!(s.app.safe_to_close().unwrap_err(), unsaved, "the same one is still asked about");

        let dest = dir.path().join(format!("{name}.wav"));
        s.app.save_copy(&unsaved, dest.clone(), |_, saved| saved.unwrap());
        s.app.finish_behind(std::time::Duration::from_secs(60));
        assert!((first_sample(&dest) - level).abs() < 0.01, "{name} has another recording in it");
        let left = s.app.recovery.levels_in_memory();
        assert_eq!(left, all[n + 1..].iter().map(|a| a.1).collect::<Vec<_>>());

        // Asked for again, as by a second click: there is nothing left to copy, and no other one goes.
        s.app.save_copy(&unsaved, dir.path().join("again.wav"), |_, saved| assert!(saved.is_err()));
        assert_eq!(s.app.recovery.levels_in_memory(), left);
    }
    s.app.safe_to_close().unwrap();
}

/// Why an update waits is the important half of the bar, so all of it is there in the smallest
/// window. With `VERBATIM_LOOK_DIR` it also writes pictures.
#[test]
fn the_update_bar_says_why_it_waits_in_the_smallest_window() {
    let full = "There is not enough space on the disk. (os error 112)";
    let recording = |more| Unsaved::Recording { id: crate::ui::recovery::HeldId::new(), title: "Kitchen notes".into(), why: format!("It can't be saved to disk: {full}"), more };
    let all = [
        ("project", Unsaved::Project { title: "Bread Hour, Episode 12".into(), why: format!("Save failed: {full}") }, "your changes aren't saved. There is not enough space on the disk."),
        ("slow", Unsaved::Slow { title: "Bread Hour".into() }, "the project is still being saved."),
        ("gone", Unsaved::Gone { title: "Bread Hour".into() }, "the file of the open project is gone."),
        ("two", Unsaved::TwoVersions { mine: "a".into(), other: "b".into() }, "the open project was changed in two places. Close it to choose one."),
        ("recording", recording(2), "a recording is only in memory. There is not enough space on the disk."),
        ("running", Unsaved::Running { why: "The disk is full.".into() }, "the running recording isn't saved. The disk is full."),
    ];
    let pictures = std::env::var_os("VERBATIM_LOOK_DIR").map(PathBuf::from);
    for (name, unsaved, why) in all {
        let dir = tempfile::tempdir().unwrap();
        let mut s = session(dir.path(), vec2(960.0, 620.0), 1.0, ActiveTab::Review, true);
        s.app.jobs.clear();
        s.app.update_available = Some(crate::update::UpdateInfo { version: "9.9.9".into(), url: "https://example.com".into() });
        s.app.update_state = UpdateState::Ready("setup.exe".into());
        s.app.update_waits = Some((unsaved.short(), std::time::Instant::now() + std::time::Duration::from_secs(3600)));
        s.settle();
        let text = format!("Update waits: {why}");
        assert_eq!(s.places(&text).len(), 1, "{name}: the bar doesn't show {text:?}");
        if let Some(out) = &pictures {
            s.save(out, &format!("bar-{name}")).join().unwrap();
            if name == "recording" {
                s.app.closing.ask(unsaved, Then::CloseApp);
                s.settle();
                s.save(out, "dialog-recordings").join().unwrap();
            }
        }
    }
}
