//! Second test round, in the real app without a window.
use super::*;

const REC: &str = "rec-0f4a1c52-8f0e-4a55-9d0b-0a2c9f3d7e11";

/// A finished job whose own copy of the audio is still there, with its project open.
fn finished(data: &Path) -> (Window, PathBuf, PathBuf) {
    let folder = data.join("projects").join("20260101-120000_call_0f4a1c52");
    let path = folder.join("call.verbatim.json");
    let rec = data.join("projects").join(REC);
    verbatim::audio::write_wav_16k(&rec.join("audio.wav"), &[0.1; 16_000]).unwrap();
    let store = Storage::open().unwrap();
    let source = rec.join("audio.wav").to_string_lossy().into_owned();
    let mut job = verbatim::storage::TranscriptionJobRecord::new("Call".into(), source, &store.load_settings());
    job.status = JobStatus::Completed;
    job.project_path = Some(path.to_string_lossy().into());
    store.upsert_job(&job).unwrap();
    drop(store);
    (with_project(&path), path, rec)
}

/// The cause of the time-out in `deleting_an_open_project_closes_it_however_its_path_is_spelled`:
/// the clean-up after a job runs on its own thread, and may end while the question is open.
#[test]
fn deleting_works_when_the_clean_up_ends_while_the_question_is_open() {
    let (_g, data) = setup();
    let (mut w, path, rec) = finished(data.path());
    w.click("Delete");
    w.settle();
    std::fs::remove_dir_all(&rec).unwrap();
    w.click("Delete");
    let shown: Vec<_> = w.texts().into_iter().map(|(t, _)| t).filter(|t| t.contains("Project files") || t.contains("Moved")).collect();
    assert!(!path.exists(), "nothing was deleted: {shown:?}");
}

/// What would go as well, but came while the question was open, was not asked about.
#[test]
fn deleting_stops_when_there_is_something_new() {
    let (_g, data) = setup();
    let (mut w, path, rec) = finished(data.path());
    w.click("Delete");
    w.settle();
    let new = verbatim::project::backup_path(&path);
    std::fs::write(&new, "{}").unwrap();
    w.click("Delete");
    assert!(shows(&mut w, "Project files changed"));
    assert!(path.exists() && rec.exists() && new.exists());
}

/// The same without the clean-up in between.
#[test]
fn control_deleting_a_finished_project_works() {
    let (_g, data) = setup();
    let (mut w, path, rec) = finished(data.path());
    w.click("Delete");
    w.settle();
    w.click("Delete");
    assert!(!path.exists() && !rec.exists());
    let taken = verbatim::recycle::taken;
    assert_eq!(taken(path.parent().unwrap()).or_else(|| taken(&path)).unwrap(), ["call.verbatim.json"]);
    assert_eq!(taken(&rec).unwrap(), ["audio.wav"]);
}

#[test]
#[ignore = "child process of a_kill_during_a_transcription_leaves_no_copy_of_the_audio_behind"]
fn transcriber_child() {
    if std::env::var_os("FOUND_TRANSCRIBER").is_none() { return }
    be_studio();
    let mut w = Window::open([1380.0, 840.0]);
    w.app.stop_and_transcribe_for_test("Call", vec![0.3; 32_000]);
    loop {
        w.frame(vec![]);
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A kill, a crash or a closed window in the middle of a transcription, for real. While the
/// other process works, starting the app changes nothing. After the kill, the recording is
/// still there and the copy for the project that never was is not.
#[test]
fn a_kill_during_a_transcription_leaves_no_copy_of_the_audio_behind() {
    let (_g, data) = setup();
    // Takes the audio and never answers.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let store = Storage::open().unwrap();
    let mut settings = store.load_settings();
    settings.api_profiles[0].base_url = format!("http://{}/v1", silent.local_addr().unwrap());
    store.save_settings(&settings).unwrap();
    drop(store);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "found::transcriber_child", "--ignored"]).env("FOUND_TRANSCRIBER", "1")
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
    let made = || wavs(&data.path().join("projects")).into_iter().filter(|p| p.ends_with("audio.wav")).collect::<Vec<_>>();
    let end = Instant::now() + Duration::from_secs(60);
    while made().len() < 2 {
        assert!(Instant::now() < end && child.try_wait().unwrap().is_none(), "{:?}", made());
        std::thread::sleep(Duration::from_millis(20));
    }
    let look = || {
        let mut w = Window::open([1380.0, 840.0]);
        w.settle();
        std::thread::sleep(Duration::from_millis(500));
    };
    look();
    let during = made();
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(during.len(), 2, "the folder of the running transcription is gone");
    look();
    let after = made();
    assert!(after.len() == 1 && after[0].parent().unwrap().file_name().unwrap().to_string_lossy().starts_with("rec-"), "{after:?}");
    assert_eq!(std::fs::read_dir(data.path().join("projects")).unwrap().count(), 1);
}

/// Retry pressed twice on a failed recording.
#[test]
fn retry_pressed_twice_does_not_end_in_a_failed_job() {
    let (_g, _data) = setup();
    let broken = Arc::new(AtomicBool::new(true));
    let store = Storage::open().unwrap();
    let mut settings = store.load_settings();
    settings.api_profiles[0].base_url = strict_api(broken.clone());
    store.save_settings(&settings).unwrap();
    let mut w = Window::open([1380.0, 840.0]);
    w.app.stop_and_transcribe_for_test("Call", vec![0.3; 32_000]);
    w.until("the job to fail", || jobs().iter().any(|j| j.status == JobStatus::Failed));
    w.settle();
    broken.store(false, Ordering::Relaxed);
    w.click("Projects");
    let at = w.rect("Retry").center();
    let failed = jobs().len();
    w.click("Retry");
    w.click("Retry");
    println!("clicked at {at:?}, {failed} then {} jobs", jobs().len());

    w.until("both", none_waiting);
    let all: Vec<_> = jobs().iter().map(|j| (j.status, j.error.clone())).collect();
    let bad = jobs().iter().filter(|j| j.error.as_deref().is_some_and(|e| e.contains("does not exist"))).count();
    assert_eq!(bad, 0, "{all:?}");
}

/// The same with another job in between, so the clean-up is over when the second one starts.
#[test]
fn retrying_a_recording_twice_around_another_job_works() {
    retry_around_another(false);
}

/// Each one is done before the next is pressed. The first one done opens in Review by itself.
#[test]
fn retrying_a_recording_again_when_it_is_done_works() {
    retry_around_another(true);
}

fn retry_around_another(wait: bool) {
    let (_g, _data) = setup();
    let (broken, held) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(false)));
    let store = Storage::open().unwrap();
    let mut settings = store.load_settings();
    settings.api_profiles[0].base_url = slow_api(broken.clone(), held.clone());
    store.save_settings(&settings).unwrap();
    let mut w = Window::open([1380.0, 840.0]);
    w.app.stop_and_transcribe_for_test("First call", vec![0.3; 32_000]);
    w.app.stop_and_transcribe_for_test("Second call", vec![0.3; 16_000 * 600]);
    w.until("the jobs to fail", || jobs().iter().filter(|j| j.status == JobStatus::Failed).count() == 2);
    w.settle();
    broken.store(false, Ordering::Relaxed);
    // Nothing is done before all three are pressed, however long that takes.
    held.store(!wait, Ordering::Relaxed);
    // The failed rows are the lowest, the first recording last.
    for from_below in [1, 2, 1] {
        w.click("Projects");
        let retries = w.find("Retry");
        let at = retries[retries.len() - from_below].center();
        click_at(&mut w, at);
        w.settle();
        if wait {
            w.until("this one", none_waiting);
            w.settle();
        }
    }
    held.store(false, Ordering::Relaxed);
    w.until("all", none_waiting);
    let all: Vec<_> = jobs().iter().map(|j| (j.title.clone(), j.status, j.error.clone())).collect();

    assert_eq!(all.len(), 5, "{all:?}");
    assert!(!all.iter().any(|j| j.2.as_deref().is_some_and(|e| e.contains("does not exist"))), "{all:?}");
}

/// `load_jobs` calls a waiting or running job interrupted.
fn none_waiting() -> bool {
    jobs().iter().all(|j| j.stage != "Interrupted on previous close")
}

const SAVER: &str = "FOUND_SAVER_DIR";

#[test]
#[ignore = "child process of killed_while_saving_never_loses_a_saved_change"]
fn saver_child() {
    let Some(dir) = std::env::var_os(SAVER) else { return };
    let path = Path::new(&dir).join("call.verbatim.json");
    let mut p = Project::load(&path).unwrap();
    let mut n: u64 = p.title.parse().unwrap();
    loop {
        n += 1;
        p.title = n.to_string();
        p.save().unwrap();
        // Read by the parent after the kill.
        println!("saved {n}");
        std::io::stdout().flush().unwrap();
    }
}

/// Kills a process that does nothing but save, 60 times. What it said was saved must be there.
#[test]
fn killed_while_saving_never_loses_a_saved_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    let mut project = Project::new_empty("0".into());
    project.rows = (0..3000).map(|i| serde_json::from_value(serde_json::json!({
        "start": i, "end": i + 1, "text": "some words of this line", "speaker": 0, "source": "audio", "needs_review": false, "words": []
    })).unwrap()).collect();
    project.save_to(&path).unwrap();
    let mut most = 0;
    // How long this PC takes for a save, so that the kills come at every moment of one.
    let mut save = Duration::from_millis(50);
    for round in 0..60u64 {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "found::saver_child", "--ignored", "--nocapture"]).env(SAVER, dir.path())
            .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().unwrap();
        let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
        // Starting takes longer than that on a busy PC.
        let mut said = String::new();
        for _ in 0..2 {
            let (start, before) = (std::time::Instant::now(), said.matches("saved ").count());
            while said.matches("saved ").count() == before {
                assert!(std::io::BufRead::read_line(&mut out, &mut said).unwrap() > 0, "round {round}: it ended by itself");
            }
            save = start.elapsed();
        }
        std::thread::sleep(save.min(Duration::from_secs(1)) * (round * 37 % 190) as u32 / 95);
        child.kill().unwrap();
        child.wait().unwrap();
        out.read_to_string(&mut said).unwrap();
        let last = said.lines().filter_map(|l| l.split("saved ").nth(1)?.trim().parse::<u64>().ok()).next_back().unwrap_or(most);
        let now = Project::load(&path).unwrap_or_else(|e| panic!("round {round}: {e:#}"));
        let n: u64 = now.title.parse().unwrap();
        assert!(n >= last && now.rows.len() == 3000, "round {round}: said {last}, on disk {n}");
        most = n;
    }
    let files: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| (e.file_name(), e.metadata().unwrap().len())).collect();
    println!("{most} saves, left behind: {files:?}");
    assert!(most >= 120, "too few saves to mean anything");
}

/// Like `mock_api`, but refuses at once, without a reason to try again.
fn strict_api(broken: Arc<AtomicBool>) -> String {
    slow_api(broken, Default::default())
}

/// The same, but it answers nobody while it is `held`.
fn slow_api(broken: Arc<AtomicBool>, held: Arc<AtomicBool>) -> String {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", server.local_addr().unwrap());
    std::thread::spawn(move || for client in server.incoming().flatten() {
        let (broken, held) = (broken.clone(), held.clone());
        std::thread::spawn(move || {
            let mut client = client;
            let (mut request, mut chunk) = (Vec::new(), [0u8; 65536]);
            loop {
                let n = client.read(&mut chunk).unwrap_or(0);
                request.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&request[..request.len().min(4096)]).to_lowercase();
                let head = request.windows(4).position(|w| w == b"\r\n\r\n");
                let length = text.split("content-length: ").nth(1).and_then(|t| t.split("\r\n").next()?.parse::<usize>().ok());
                if n == 0 || matches!((head, length), (Some(h), Some(l)) if request.len() >= h + 4 + l) { break; }
            }
            std::thread::sleep(Duration::from_millis(60));
            while held.load(Ordering::Relaxed) { std::thread::sleep(Duration::from_millis(5)); }
            let (status, body) = if broken.load(Ordering::Relaxed) { ("400 Bad Request", "{}") } else { ("200 OK", r#"{"text":"hello there","language":"en"}"#) };
            let _ = write!(client, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        });
    });
    url
}

fn lengths(dir: &Path) -> Vec<u32> {
    let mut all: Vec<u32> = wavs(dir).iter().filter_map(|p| Some(hound::WavReader::open(p).ok()?.duration())).collect();
    all.sort();
    all
}

/// Recordings, failures, Cancel, Retry and restarts in random order. The model is a list of
/// recordings by length: at every rest each one is on disk whole, and in the end each one has
/// one project and nothing else is left.
#[test]
fn model_of_the_queue_with_failures_cancels_retries_and_restarts() {
    for seed in 1..=8u64 {
        let (_g, data) = setup();
        let broken = Arc::new(AtomicBool::new(false));
        let store = Storage::open().unwrap();
        let mut settings = store.load_settings();
        settings.api_profiles[0].base_url = strict_api(broken.clone());
        store.save_settings(&settings).unwrap();
        drop(store);
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut below = |n: usize| { state ^= state << 13; state ^= state >> 7; state ^= state << 17; (state >> 9) as usize % n };
        let mut w = Window::open([1380.0, 1400.0]);
        let mut made: Vec<u32> = Vec::new();
        let mut log = Vec::new();
        let rest = |w: &mut Window| {
            let end = Instant::now() + Duration::from_secs(40);
            // The first finished job opens its project in Review, where no Cancel is shown.
            while { w.click("Projects"); !w.find("Cancel").is_empty() || !none_waiting() } {
                assert!(Instant::now() < end, "never done: {:?}", w.texts().into_iter().map(|t| t.0).collect::<Vec<_>>());
                std::thread::sleep(Duration::from_millis(20));
            }
            w.settle();
        };
        // The Retry button beside a title that has no project and waits for nothing.
        let retry = |w: &mut Window, pick: usize| -> Option<String> {
            w.click("Projects");
            let shown = w.texts();
            let busy = |title: &str| shown.iter().filter(|(t, _)| t == title).any(|(_, r)| shown.iter().any(|(b, at)|
                (b == "Cancel" || b == "Open" || b == "Completed") && (at.center().y - r.center().y).abs() < 27.0));
            let rows: Vec<(String, egui::Pos2)> = shown.iter().filter(|(t, _)| t.starts_with("Call ")).filter(|(t, _)| !busy(t))
                .filter_map(|(t, r)| shown.iter().find(|(b, at)| b == "Retry" && (at.center().y - r.center().y).abs() < 27.0).map(|(_, at)| (t.clone(), at.center()))).collect();
            let (title, at) = rows.get(pick % rows.len().max(1))?.clone();
            if std::env::var_os("SHOW").is_some() { println!("{title}: {:?}", shown.iter().skip_while(|t| t.0 != "Status").map(|t| (t.0.clone(), t.1.center().y as i32)).collect::<Vec<_>>()); }
            click_at(w, at);
            Some(title)
        };
        for _ in 0..22 {
            match below(8) {
                0..=2 if made.len() < 7 => {
                    let n = 16_000 + 1000 * made.len() as u32;
                    w.app.stop_and_transcribe_for_test(&format!("Call {n}"), vec![0.3; n as usize]);
                    log.push(format!("record {n}"));
                    made.push(n);
                }
                3 => { let b = below(2) == 0; broken.store(b, Ordering::Relaxed); log.push(format!("broken {b}")); }
                4 => {
                    w.click("Projects");
                    let all = w.find("Cancel");
                    if !all.is_empty() { click_at(&mut w, all[below(all.len())].center()); log.push("cancel".into()); }
                }
                5 => { let pick = below(9); if let Some(t) = retry(&mut w, pick) { log.push(format!("retry {t}")); } }
                6 => {
                    rest(&mut w);
                    let on_disk = lengths(data.path());
                    assert!(made.iter().all(|n| on_disk.contains(n)), "seed {seed}: made {made:?}, on disk {on_disk:?}, {log:?}");
                    assert!(!close_window(&mut w), "seed {seed}: {log:?}");
                    std::thread::sleep(Duration::from_millis(300));
                    drop(w);
                    w = Window::open([1380.0, 1400.0]);
                    log.push("restart".into());
                }
                _ => { for _ in 0..below(12) { w.frame(vec![]); std::thread::sleep(Duration::from_millis(20)); } }
            }
        }
        broken.store(false, Ordering::Relaxed);
        rest(&mut w);
        while let Some(t) = retry(&mut w, 0) { log.push(format!("retry {t}")); rest(&mut w); }
        // The sound file of a recording goes first and its folder last.
        let left = || std::fs::read_dir(data.path().join("recordings")).map_or(0, |d| d.count());
        // That is after the project is safely on the drive, which takes a busy one a while.
        let end = Instant::now() + Duration::from_secs(30);
        while (lengths(data.path()) != made || left() != 0) && Instant::now() < end { w.frame(vec![]); std::thread::sleep(Duration::from_millis(50)); }
        assert_eq!(lengths(data.path()), made, "seed {seed}: one copy of each, {log:?}\n{:#?}", wavs(data.path()));
        let done = jobs().iter().filter(|j| j.status == JobStatus::Completed).count();
        assert_eq!(done, made.len(), "seed {seed}: {log:?}");
        for j in jobs().iter().filter(|j| j.status == JobStatus::Completed) {
            let p = Project::load(Path::new(j.project_path.as_ref().unwrap())).unwrap();
            assert_eq!(p.rows.len(), 1, "seed {seed}");
        }
        assert_eq!(left(), 0, "seed {seed}: recordings left, {log:?}");
        println!("seed {seed}: {} recordings, {log:?}", made.len());
    }
}

/// Third round. A video with two people on two tracks: the second track is done, the job for
/// the first failed, and the video is gone since. The project's audio is the other person.
#[test]
fn retry_never_takes_the_audio_of_another_track() {
    let (_g, data) = setup();
    let folder = data.path().join("projects").join("20260101-120000_call_0f4a1c52");
    let path = folder.join("call.verbatim.json");
    let mut p = Project::new_empty("call".into());
    p.audio_sources.insert("audio".into(), folder.join("audio.wav"));
    p.save_to(&path).unwrap();
    verbatim::audio::write_wav_16k(&folder.join("audio.wav"), &[0.1; 16_000]).unwrap();
    let store = Storage::open().unwrap();
    let video = data.path().join("gone.mkv").to_string_lossy().into_owned();
    let job = |track: usize, status| {
        let mut job = verbatim::storage::TranscriptionJobRecord::for_tracks(format!("Track {track}"), video.clone(), vec![track], &store.load_settings());
        job.status = status;
        job
    };
    let (mut done, failed) = (job(1, JobStatus::Completed), job(0, JobStatus::Failed));
    done.project_path = Some(path.to_string_lossy().into());
    store.upsert_job(&done).unwrap();
    store.upsert_job(&failed).unwrap();
    drop(store);
    let mut w = Window::open([1380.0, 840.0]);
    w.settle();
    w.app.headless_retry(&failed.id);
    let retry = w.app.headless_jobs().iter().find(|j| j.id != done.id && j.id != failed.id).expect("no new job").clone();
    assert_eq!(retry.audio_tracks, [0]);
    assert_eq!(retry.source_path, video, "the other person's audio, as if it were track 1 of the video");
}
