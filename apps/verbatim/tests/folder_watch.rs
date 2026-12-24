//! Folder Watch in the whole app. One process runs one app, so the tests take turns.
mod common;
#[path = "common/watched.rs"]
mod watched;
use std::path::Path;
use std::sync::atomic::Ordering;
use verbatim::project::Project;
use verbatim::storage::JobStatus;
use watched::*;

/// The recorder names each file `latest.wav`, and a script moves the last one aside.
#[test]
fn two_recordings_that_had_the_same_name_are_both_transcribed() {
    let (api, watched) = (api(), tempfile::tempdir().unwrap());
    let (_g, _data) = setup(&api, watched.path());
    let at = |n: &str| watched.path().join(n);
    let mut w = open();
    api.hold.store(true, Ordering::SeqCst);
    wav(&at("before.wav"), 1, 1);
    until(&mut w, 90, "the first job runs", || api.seen.lock().unwrap().len() == 1);
    wav(&at("latest.wav"), 2, 2);
    until(&mut w, 90, "latest is queued", || jobs().len() == 2);
    std::fs::rename(at("latest.wav"), at("monday.wav")).unwrap();
    wait(&mut w, 1.0);
    wav(&at("latest.wav"), 4, 4);
    until(&mut w, 90, "the second latest is queued", || jobs().len() == 3);
    api.hold.store(false, Ordering::SeqCst);
    until(&mut w, 90, "all jobs end", || jobs().iter().all(|j| matches!(j.status, JobStatus::Completed | JobStatus::Failed)));
    let mut secs: Vec<i64> = jobs().iter().filter_map(|j| Project::load(Path::new(j.project_path.as_ref()?)).ok()?.duration_secs).map(|d| d.round() as i64).collect();
    secs.sort();
    assert_eq!(secs, [1, 2, 4], "lengths of the transcribed recordings");
    assert!(jobs().iter().all(|j| text(j) == format!("recording {}", match Path::new(&j.source_path).file_stem().unwrap().to_str() {
        Some("before") => 1,
        Some("monday") => 2,
        _ => 4,
    })));
}

/// The recorder uses one name again and again. No transcript replaces the one before it.
#[test]
fn exports_of_recordings_with_one_name_get_numbers() {
    let (api, watched) = (api(), tempfile::tempdir().unwrap());
    let (_g, _data) = setup(&api, watched.path());
    let at = |n: &str| watched.path().join(n);
    std::fs::write(at("latest.srt"), "my own").unwrap();
    let mut w = open();
    for n in 1..3 {
        wav(&at("latest.wav"), 1, n);
        until(&mut w, 90, "it is transcribed", || jobs().iter().filter(|j| j.status == JobStatus::Completed).count() == n as usize);
    }
    assert!(jobs().iter().all(|j| j.error.is_none()));
    assert_eq!(std::fs::read_to_string(at("latest.srt")).unwrap(), "my own");
    assert!(!at("latest.txt").exists(), "both formats have the same number");
    for n in 1..3 {
        for format in ["txt", "srt"] {
            let text = std::fs::read_to_string(at(&format!("latest ({}).{format}", n + 1))).unwrap();
            assert!(text.contains(&format!("recording {n}")), "{text}");
        }
    }
}

/// A waiting recording is overwritten, so only the new one is left to transcribe.
#[test]
fn an_overwritten_recording_leaves_one_job_for_the_new_one() {
    let (api, watched) = (api(), tempfile::tempdir().unwrap());
    let (_g, _data) = setup(&api, watched.path());
    let at = |n: &str| watched.path().join(n);
    let mut w = open();
    api.hold.store(true, Ordering::SeqCst);
    wav(&at("before.wav"), 1, 1);
    until(&mut w, 90, "the first job runs", || api.seen.lock().unwrap().len() == 1);
    wav(&at("latest.wav"), 2, 2);
    until(&mut w, 90, "latest is queued", || jobs().len() == 2);
    let first = jobs().into_iter().find(|j| j.source_path.ends_with("latest.wav")).unwrap().recording;
    wav(&at("latest.wav"), 2, 3);
    until(&mut w, 90, "the job gets the new one", || jobs().iter().all(|j| j.recording != first));
    api.hold.store(false, Ordering::SeqCst);
    until(&mut w, 90, "all jobs end", || jobs().iter().all(|j| j.status == JobStatus::Completed));
    let mut texts: Vec<_> = jobs().iter().map(text).collect();
    texts.sort();
    assert_eq!(texts, ["recording 1", "recording 3"]);
}

/// They could cost money with an online provider, so the user decides.
#[test]
fn recordings_that_arrive_while_the_app_is_closed_are_asked_about() {
    let (api, watched) = (api(), tempfile::tempdir().unwrap());
    let (_g, _data) = setup(&api, watched.path());
    let at = |n: &str| watched.path().join(n);
    wav(&at("old.wav"), 1, 1);
    close(open());
    for n in 2..5 {
        wav(&at(&format!("{n}.wav")), 1, n);
    }
    let line = "3 new recordings arrived while Verbatim was closed";
    // Without an answer the question comes back.
    for _ in 0..2 {
        let mut w = open();
        until_shown(&mut w, line);
        assert!(jobs().is_empty());
        close(w);
    }
    let mut w = open();
    until_shown(&mut w, line);
    w.click("Dismiss");
    until(&mut w, 60, "the answer is saved", || (2..5).all(|n| is_noticed(&at(&format!("{n}.wav")))));
    wait(&mut w, 1.0);
    assert!(!w.shows(line) && jobs().is_empty());
    close(w);
    wav(&at("5.wav"), 1, 5);
    let mut w = open();
    until_shown(&mut w, "1 new recording arrived while Verbatim was closed");
    w.click("Transcribe");
    until(&mut w, 60, "it is transcribed", || jobs().iter().any(|j| j.status == JobStatus::Completed));
    assert_eq!(jobs().iter().map(text).collect::<Vec<_>>(), ["recording 5"]);
    close(w);
    let mut w = open();
    wait(&mut w, 4.0);
    assert!(jobs().len() == 1 && !w.texts().iter().any(|t| t.contains("arrived")));
}

/// Verbatim is closed right after a recording lands, before it counts as complete.
#[test]
fn a_recording_that_lands_right_before_closing_is_transcribed_later() {
    let (api, watched) = (api(), tempfile::tempdir().unwrap());
    let (_g, _data) = setup(&api, watched.path());
    let mut w = open();
    let call = watched.path().join("call.wav");
    wav(&call, 2, 1);
    until(&mut w, 60, "the watcher sees it", || is_noticed(&call));
    close(w);
    let mut w = open();
    until(&mut w, 60, "the new recording is found again", || !jobs().is_empty());
    wait(&mut w, 3.0);
    assert_eq!(jobs().len(), 1);
}

/// The question is only about recordings that are still there. A finished job shows Review
/// instead, and the question waits in Projects.
#[test]
fn the_question_about_arrivals_follows_the_folder() {
    let (api, watched) = (api(), tempfile::tempdir().unwrap());
    let (_g, _data) = setup(&api, watched.path());
    let at = |n: &str| watched.path().join(n);
    close(open());
    wav(&at("2.wav"), 1, 2);
    let mut w = open();
    w.click("Projects");
    let line = "1 new recording arrived while Verbatim was closed";
    until_shown(&mut w, line);
    wav(&at("3.wav"), 1, 3);
    until(&mut w, 90, "the new one is transcribed", || jobs().iter().any(|j| j.status == JobStatus::Completed));
    wait(&mut w, 1.0);
    assert!(!w.shows(line));
    w.click("Projects");
    until_shown(&mut w, line);
    std::fs::remove_file(at("2.wav")).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while w.shows(line) {
        assert!(std::time::Instant::now() < end, "it asks about a deleted recording");
        wait(&mut w, 0.1);
    }
    assert_eq!(jobs().len(), 1);
}
