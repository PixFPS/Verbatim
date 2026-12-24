use super::*;
use crate::audio::write_wav_16k;
use std::io::BufRead;
use std::process::{Command, Stdio};

/// Every sample differs from its neighbors, so a shifted or missing one shows.
fn tone(n: usize) -> f32 {
    ((n * 7919) % 60001) as f32 / 32767.0 - 0.9
}

fn stored(n: usize) -> f32 {
    (tone(n).clamp(-1.0, 1.0) * 32767.0).round() / 32767.0
}

fn assert_prefix(samples: &[f32]) {
    for (n, s) in samples.iter().enumerate() {
        assert_eq!(*s, stored(n), "sample {n}");
    }
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn record(root: &Path, samples: Vec<f32>) -> RecordingFile {
    RecordingWriter::start(root, "Call", Arc::new(Mutex::new(samples))).finish()
}

#[test]
fn a_file_cut_at_any_byte_still_reads() {
    let root = tempfile::tempdir().unwrap();
    let file = record(root.path(), (0..40_000).map(tone).collect());
    assert!(file.complete);
    let whole = fs::read(audio_path(&file.dir)).unwrap();
    assert_eq!(whole.len(), 44 + 80_000);
    let mut cuts: Vec<usize> = (0..200).collect();
    cuts.extend((200..whole.len()).step_by(3331));
    cuts.extend([44 + 15_998, 44 + 15_999, 44 + 16_000, 44 + 16_001, whole.len() - 1, whole.len()]);
    for cut in cuts {
        fs::write(audio_path(&file.dir), &whole[..cut]).unwrap();
        let samples = file.read_samples().unwrap();
        assert_eq!(samples.len(), cut.saturating_sub(44) / 2, "cut at {cut}");
        assert_prefix(&samples);
        assert!(find_unfinished(root.path()).is_empty(), "still held by this process");
    }
    // A header lost to a crash doesn't matter either.
    let mut torn = whole.clone();
    torn[..44].fill(0);
    fs::write(audio_path(&file.dir), &torn).unwrap();
    assert_eq!(file.read_samples().unwrap().len(), 40_000);
    repair_header(&file.dir).unwrap();
    assert_eq!(fs::read(audio_path(&file.dir)).unwrap(), whole);
    assert_eq!(hound::WavReader::open(audio_path(&file.dir)).unwrap().duration(), 40_000);
}

#[test]
fn damaged_and_tiny_recordings_never_break_startup() {
    let root = tempfile::tempdir().unwrap();
    assert!(find_unfinished(&root.path().join("missing")).is_empty());
    let new_dir = || {
        let dir = root.path().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        dir
    };
    new_dir();
    fs::write(audio_path(&new_dir()), b"RIFF").unwrap();
    fs::write(audio_path(&new_dir()), vec![0; 44 + MIN_SAMPLES * 2 - 1]).unwrap();
    fs::create_dir(audio_path(&new_dir())).unwrap();
    fs::write(root.path().join(uuid::Uuid::new_v4().to_string()), b"a file").unwrap();
    let other = root.path().join("not a recording");
    fs::create_dir(&other).unwrap();
    fs::write(audio_path(&other), vec![0; 100_000]).unwrap();
    assert!(find_unfinished(root.path()).is_empty());

    let good = new_dir();
    fs::write(audio_path(&good), vec![1; 44 + 64_000]).unwrap();
    fs::write(info_path(&good), b"{\"title\": 5, \xff").unwrap();
    let found = find_unfinished(root.path());
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].title.as_str(), found[0].duration_secs), ("Recording", 2.0));
    assert!(found[0].started_at.is_some());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 7, "looking deletes nothing");
}

#[test]
fn a_recording_is_offered_only_after_it_is_released() {
    let root = tempfile::tempdir().unwrap();
    let samples = Arc::new(Mutex::new((0..32_000).map(tone).collect::<Vec<_>>()));
    let writer = RecordingWriter::start(root.path(), "First", samples.clone());
    wait_for("first sync", || writer.shared.synced.load(Ordering::Relaxed) == 32_000);
    assert!(find_unfinished(root.path()).is_empty());
    writer.set_title("Renamed");
    let file = writer.finish();
    assert!(find_unfinished(root.path()).is_empty());
    let dir = file.dir.clone();
    drop(file);
    let found = find_unfinished(root.path());
    assert_eq!((found[0].title.as_str(), found[0].duration_secs), ("Renamed", 2.0));
    let claimed = RecordingFile::claim(&dir).unwrap();
    assert!(RecordingFile::claim(&dir).is_err());
    assert!(find_unfinished(root.path()).is_empty());
    assert_prefix(&claimed.read_samples().unwrap());
}

#[test]
fn a_full_disk_warns_and_the_file_catches_up_later() {
    let root = tempfile::tempdir().unwrap();
    let samples = Arc::new(Mutex::new((0..20_000).map(tone).collect::<Vec<_>>()));
    let writer = RecordingWriter::start(root.path(), "Call", samples.clone());
    wait_for("first sync", || writer.shared.synced.load(Ordering::Relaxed) == 20_000);
    assert_eq!(writer.warning(), None);
    writer.shared.fail_writes.store(true, Ordering::Relaxed);
    wait_for("warning", || writer.warning() == Some(DISK_FULL));
    samples.lock().extend((20_000..90_000).map(tone));
    writer.shared.fail_writes.store(false, Ordering::Relaxed);
    wait_for("recovery", || writer.warning().is_none());
    let file = writer.finish();
    assert!(file.complete);
    let saved = file.read_samples().unwrap();
    assert_eq!(saved.len(), 90_000);
    assert_prefix(&saved);
}

#[test]
fn an_unusable_folder_never_touches_the_samples() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("recordings");
    fs::write(&root, b"a file where the folder should be").unwrap();
    let samples = Arc::new(Mutex::new(vec![0.5; 32_000]));
    let writer = RecordingWriter::start(&root, "Call", samples.clone());
    wait_for("warning", || writer.warning() == Some(CANNOT_WRITE));
    let file = writer.finish();
    assert!(!file.complete);
    assert_eq!(samples.lock().len(), 32_000);
    file.discard().unwrap();
}

#[test]
fn a_recording_goes_only_when_the_project_has_all_of_it() {
    let root = tempfile::tempdir().unwrap();
    let recordings = root.path().join("recordings");
    let project = root.path().join("project").join("call.verbatim.json");
    let copy = project.with_file_name("audio.wav");
    let samples: Vec<f32> = (0..32_000).map(tone).collect();
    let file = record(&recordings, samples.clone());
    file.set_job_source("rec-1").unwrap();
    let dir = file.dir.clone();

    // No project yet, then no audio, then only part of it.
    clean_up_finished(&recordings, "rec-1", &project, Some(file));
    assert!(audio_path(&dir).is_file());
    write_wav_16k(&copy, &samples[..31_000]).unwrap();
    clean_up_finished(&recordings, "rec-1", &project, None);
    fs::write(&project, "{}").unwrap();
    clean_up_finished(&recordings, "rec-1", &project, None);
    assert!(audio_path(&dir).is_file());
    write_wav_16k(&copy, &samples).unwrap();
    // A header that promises more than the file holds is not a copy.
    let whole = fs::read(&copy).unwrap();
    fs::write(&copy, &whole[..whole.len() - 1000]).unwrap();
    clean_up_finished(&recordings, "rec-1", &project, None);
    assert!(audio_path(&dir).is_file());
    fs::write(&copy, &whole).unwrap();
    // Another job's result says nothing about this recording, and one in use stays.
    clean_up_finished(&recordings, "rec-2", &project, None);
    let held = RecordingFile::claim(&dir).unwrap();
    clean_up_finished(&recordings, "rec-1", &project, None);
    assert!(audio_path(&dir).is_file());
    clean_up_finished(&recordings, "rec-1", &project, Some(held));
    assert!(!dir.exists());
    assert!(copy.is_file() && project.is_file());
}

/// A virus scanner reads files that have just been written, and nobody else may meanwhile.
#[cfg(windows)]
#[test]
fn a_recording_goes_also_while_a_scanner_holds_a_file_for_a_moment() {
    use std::os::windows::fs::OpenOptionsExt;
    for held in 0..3 {
        let root = tempfile::tempdir().unwrap();
        let recordings = root.path().join("recordings");
        let project = root.path().join("project").join("call.verbatim.json");
        let copy = project.with_file_name("audio.wav");
        let samples: Vec<f32> = (0..32_000).map(tone).collect();
        let file = record(&recordings, samples.clone());
        file.set_job_source("rec-1").unwrap();
        let dir = file.dir.clone();
        write_wav_16k(&copy, &samples).unwrap();
        fs::write(&project, "{}").unwrap();
        let path = [&project, &copy, &audio_path(&dir)][held].clone();
        drop(file);
        let scanner = OpenOptions::new().read(true).share_mode(0).open(path).unwrap();
        let scanner = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1200));
            drop(scanner);
        });
        clean_up_finished(&recordings, "rec-1", &project, None);
        scanner.join().unwrap();
        assert!(!dir.exists(), "file {held}");
        assert!(copy.is_file() && project.is_file());
    }
}

const CHILD_ENV: &str = "RECORDING_KILL_TEST_DIR";
const SLOW_ENV: &str = "RECORDING_KILL_TEST_SLOW_MS";

/// Not a test on its own: `a_killed_process_loses_under_two_seconds` runs it and kills it.
#[test]
#[ignore = "child process of the kill test"]
fn kill_test_child() {
    let Some(root) = std::env::var_os(CHILD_ENV) else { return };
    let samples = Arc::new(Mutex::new(Vec::new()));
    let writer = RecordingWriter::start(Path::new(&root), "Killed call", samples.clone());
    writer.shared.slow_drive.store(std::env::var(SLOW_ENV).unwrap().parse().unwrap(), Ordering::Relaxed);
    let started = Instant::now();
    let mut out = io::stdout();
    // Real time, in 10 ms packets, like an audio device. The parent ends this early.
    for packet in 1..6000usize {
        let due = Duration::from_millis(packet as u64 * 10);
        std::thread::sleep(due.saturating_sub(started.elapsed()));
        let fed = {
            let mut s = samples.lock();
            let start = s.len();
            s.extend((start..start + 160).map(tone));
            s.len()
        };
        // In this order, so that the time belongs to what is synced.
        let synced = writer.shared.synced.load(Ordering::Acquire);
        writeln!(out, "fed {fed} {synced} {}", writer.shared.slowest.load(Ordering::Relaxed)).unwrap();
        out.flush().unwrap();
    }
}

/// Plus the time that the drive itself takes, which a busy PC can make a long one.
#[test]
fn a_killed_process_loses_under_two_seconds() {
    let name = module_path!().split_once("::").unwrap().1.to_string() + "::kill_test_child";
    for (run_ms, slow) in [(1300u64, 0), (2150, 0), (3480, 0), (5010, 0), (9000, 2500)] {
        let root = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--ignored", "--nocapture"])
            .env(CHILD_ENV, root.path())
            .env(SLOW_ENV, slow.to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let (mut last, mut unsynced, mut slowest) = (0usize, 0usize, 0usize);
            // Since the last sync. How long the one takes that the kill ends, nobody knows.
            let (mut before, mut open) = (0, 0);
            for line in io::BufReader::new(out).lines().map_while(Result::ok) {
                let Some((_, counts)) = line.split_once("fed ") else { continue };
                let mut counts = counts.split(' ').filter_map(|n| n.parse::<usize>().ok());
                if let (Some(fed), Some(synced), Some(ms)) = (counts.next(), counts.next(), counts.next()) {
                    if synced != before {
                        (unsynced, before, open) = (unsynced.max(open), synced, 0);
                    }
                    open = open.max(fed - synced);
                    (last, slowest) = (fed, ms);
                }
            }
            (last, unsynced, slowest)
        });
        wait_for("child recording", || recording_dirs(root.path()).iter().any(|d| sample_count(d) > 0));
        assert!(child.try_wait().unwrap().is_none());
        std::thread::sleep(Duration::from_millis(run_ms));
        assert!(find_unfinished(root.path()).is_empty(), "offered while its process is alive");
        child.kill().unwrap(); // TerminateProcess: no cleanup code runs.
        child.wait().unwrap();
        let (fed, unsynced, slowest) = reader.join().unwrap();

        wait_for("the lock to be released", || !find_unfinished(root.path()).is_empty());
        let found = find_unfinished(root.path());
        assert_eq!((found.len(), found[0].title.as_str()), (1, "Killed call"));
        let samples = RecordingFile::claim(&found[0].dir).unwrap().read_samples().unwrap();
        assert_prefix(&samples);
        let ms = |samples: usize| samples * 1000 / TARGET_SAMPLE_RATE as usize;
        let lost = fed.saturating_sub(samples.len());
        println!("killed after {} ms: lost {} ms, at most {} ms not yet synced, the drive took up to {slowest} ms", ms(fed), ms(lost), ms(unsynced));
        assert!(slowest >= slow, "the slow drive was not slow");
        assert!(fed > TARGET_SAMPLE_RATE as usize, "the child barely ran");
        assert!(ms(lost) < 2000 + slowest, "lost {} ms", ms(lost));
        assert!(ms(unsynced) < 3000 + 2 * slowest, "{} ms not synced", ms(unsynced));
    }
}

/// Another program (backup, sync, antivirus) holding recording.json must not stop the audio.
#[cfg(windows)]
#[test]
fn a_locked_details_file_does_not_stop_the_audio() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = tempfile::tempdir().unwrap();
    let samples = Arc::new(Mutex::new((0..16_000).map(tone).collect::<Vec<_>>()));
    let writer = RecordingWriter::start(root.path(), "Call", samples.clone());
    wait_for("first sync", || writer.shared.synced.load(Ordering::Relaxed) == 16_000);
    let other = OpenOptions::new().read(true).share_mode(1).open(info_path(&writer.dir)).unwrap();
    writer.set_title("Renamed while recording");
    samples.lock().extend((16_000..160_000).map(tone));
    std::thread::sleep(Duration::from_secs(8));
    let on_disk = sample_count(&writer.dir);
    let warning = writer.warning();
    drop(other);
    let file = writer.finish();
    assert!(file.complete);
    assert_eq!((on_disk, warning), (160_000, None), "audio kept out of a healthy audio.wav by its title file");
}

/// Past 4 GiB (37 h 17 min) the header must still be one that players accept.
#[cfg(windows)]
#[test]
fn a_recording_past_4_gib_still_opens() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&dir).unwrap();
    let file = File::create(audio_path(&dir)).unwrap();
    let sparse = Command::new("fsutil").args(["sparse", "setflag"]).arg(audio_path(&dir)).stdout(Stdio::null()).status();
    assert!(sparse.unwrap().success());
    for samples in [(u32::MAX as u64 - 36) / 2, 1u64 << 31, (1u64 << 31) + 16_000] {
        file.set_len(HEADER_LEN + samples * 2).unwrap();
        assert_eq!(sample_count(&dir), samples);
        repair_header(&dir).unwrap();
        let opened = hound::WavReader::open(audio_path(&dir)).map(|r| r.duration());
        println!("{samples} samples: {opened:?}");
        assert!(opened.is_ok(), "{samples} samples: {opened:?}");
    }
}

/// Looking at whether a recording is in use must not make it look in use to someone else.
#[test]
fn looking_never_makes_a_claim_fail() {
    let root = tempfile::tempdir().unwrap();
    let dir = record(root.path(), vec![0.1; 16_000]).dir.clone();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let looker = std::thread::spawn({
        let (stop, root) = (stop.clone(), root.path().to_path_buf());
        move || while !stop.load(Ordering::Relaxed) { find_unfinished(&root); }
    });
    let failed = (0..3000).filter(|_| RecordingFile::claim(&dir).is_err()).count();
    stop.store(true, Ordering::Relaxed);
    looker.join().unwrap();
    assert_eq!(failed, 0, "of 3000 claims of a recording nobody held");
}

/// Reopening after an error ignores that it did not get the lock back.
#[test]
fn a_running_recording_is_never_offered_after_a_disk_error() {
    let root = tempfile::tempdir().unwrap();
    let samples = Arc::new(Mutex::new((0..20_000).map(tone).collect::<Vec<_>>()));
    let writer = RecordingWriter::start(root.path(), "Call", samples.clone());
    wait_for("first sync", || writer.shared.synced.load(Ordering::Relaxed) == 20_000);
    writer.shared.fail_writes.store(true, Ordering::Relaxed);
    wait_for("warning", || writer.warning().is_some());
    // Another copy looks at the very moment the writer lets go to reopen.
    let dir = writer.dir.clone();
    let grabber = std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(15);
        while Instant::now() < end {
            if let Ok(Some(lock)) = try_lock(&dir) {
                std::thread::sleep(Duration::from_millis(500));
                drop(lock);
                return true;
            }
        }
        false
    });
    writer.shared.fail_writes.store(false, Ordering::Relaxed);
    let grabbed = grabber.join().unwrap();
    wait_for("recovery", || writer.warning().is_none());
    println!("the other copy got the lock: {grabbed}");
    let offered = find_unfinished(root.path()).len();
    let _file = writer.finish();
    assert_eq!(offered, 0, "a recording that is still running was offered as unfinished");
}

/// Seeded: errors, renames, bursts and gaps in any order. The file must equal memory.
#[test]
fn random_sessions_end_with_every_sample_on_disk() {
    let runs: Vec<_> = (1..=48u64).map(|case| std::thread::spawn(move || {
        let mut seed = case.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut next = move || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed };
        let root = tempfile::tempdir().unwrap();
        let samples = Arc::new(Mutex::new(Vec::new()));
        let writer = RecordingWriter::start(root.path(), "Call", samples.clone());
        let mut title = "Call".to_string();
        for step in 0..60 {
            match next() % 10 {
                0..=4 => {
                    let mut s = samples.lock();
                    let start = s.len();
                    s.extend((start..start + (next() % 9000) as usize).map(tone));
                }
                5 => { title = format!("{step} – 会議 \"👍\" \\"); writer.set_title(&title); }
                6 => writer.shared.fail_writes.store(true, Ordering::Relaxed),
                7 | 8 => writer.shared.fail_writes.store(false, Ordering::Relaxed),
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(next() % 200));
        }
        writer.shared.fail_writes.store(false, Ordering::Relaxed);
        let file = writer.finish();
        assert!(file.complete, "case {case}");
        let saved = file.read_samples().unwrap();
        assert_eq!(saved.len(), samples.lock().len(), "case {case}");
        assert_prefix(&saved);
        assert_eq!(Info::load(&file.dir).unwrap().title, title);
    })).collect();
    runs.into_iter().for_each(|r| r.join().unwrap());
}

const RANDOM_CHILD_ENV: &str = "RECORDING_RANDOM_KILL_DIR";

#[test]
#[ignore = "child process of killed_at_random_moments"]
fn random_kill_child() {
    let Some(root) = std::env::var_os(RANDOM_CHILD_ENV) else { return };
    let samples = Arc::new(Mutex::new(Vec::new()));
    let writer = RecordingWriter::start(Path::new(&root), "Title 0", samples.clone());
    for n in 1..3000usize {
        std::thread::sleep(Duration::from_millis(10));
        let mut s = samples.lock();
        let start = s.len();
        s.extend((start..start + 1600).map(tone)); // ten times real time
        drop(s);
        if n % 3 == 0 { writer.set_title(&format!("Title {n}")); }
        writer.shared.fail_writes.store(n % 40 == 39, Ordering::Relaxed);
    }
}

#[test]
fn killed_at_random_moments() {
    let name = module_path!().split_once("::").unwrap().1.to_string() + "::random_kill_child";
    let mut seed = 0xDEAD_BEEF_u64;
    for _ in 0..25 {
        seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17;
        let root = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--ignored"]).env(RANDOM_CHILD_ENV, root.path())
            .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        wait_for("child", || recording_dirs(root.path()).iter().any(|d| sample_count(d) > 8000));
        std::thread::sleep(Duration::from_millis(seed % 4000));
        child.kill().unwrap();
        child.wait().unwrap();
        wait_for("offered", || !find_unfinished(root.path()).is_empty());
        let found = find_unfinished(root.path());
        assert_eq!(found.len(), 1);
        assert!(found[0].title.starts_with("Title "), "{:?}", found[0].title);
        let file = RecordingFile::claim(&found[0].dir).unwrap();
        let samples = file.read_samples().unwrap();
        assert!(samples.len() >= 8000);
        assert_prefix(&samples);
        remove_files(&file.release()).unwrap();
    }
}

/// Growing a long buffer takes longer than a device waits, so the writer does it ahead.
#[test]
fn the_audio_callback_never_has_to_grow_the_buffer() {
    const HOUR: usize = 3600 * TARGET_SAMPLE_RATE as usize;
    let samples = Mutex::new(Vec::new());
    make_room(&samples);
    let mut moved = 0;
    while samples.lock().len() < HOUR {
        let buffer = samples.lock().as_ptr();
        let len = samples.lock().len();
        // A minute between two looks, far more than the writer ever leaves.
        for packet in 0..60 {
            let mut s = samples.lock();
            s.extend((0..16_000).map(|i| ((len + packet * 16_000 + i) % 977) as f32));
            assert_eq!(s.as_ptr(), buffer, "grown in the callback at {}", s.len());
        }
        keep_ahead(&samples, 0);
        moved += usize::from(samples.lock().as_ptr() != buffer);
    }
    assert!(moved > 0);
    assert!(samples.lock().iter().enumerate().all(|(i, s)| *s == (i % 977) as f32));
}

#[test]
fn long_silence_is_added_without_the_audio_callback() {
    let samples = Mutex::new(vec![0.5; 16_000]);
    keep_ahead(&samples, 16_000 * 100);
    let samples = samples.into_inner();
    assert_eq!(samples.len(), 16_000 * 99, "the last second may still arrive");
    assert!(samples[..16_000].iter().all(|s| *s == 0.5) && samples[16_000..].iter().all(|s| *s == 0.0));
}

#[test]
fn a_recording_too_long_for_one_file_becomes_parts() {
    let root = tempfile::tempdir().unwrap();
    let samples: Vec<f32> = (0..50_000).map(tone).collect();
    let parts = store_parts(root.path(), "Call", &samples, 20_000).unwrap();
    let titles: Vec<_> = parts.iter().map(|(title, _)| title.as_str()).collect();
    assert_eq!(titles, ["Call (part 1)", "Call (part 2)", "Call (part 3)"]);
    let all: Vec<f32> = parts.iter().flat_map(|(_, file)| file.read_samples().unwrap()).collect();
    assert_eq!(all.len(), 50_000);
    assert_prefix(&all);
    let blocked = root.path().join("a file");
    fs::write(&blocked, "").unwrap();
    assert!(store_parts(&blocked, "Call", &samples, 20_000).is_err());
}

/// On a busy PC, someone who only looks may hold the lock for longer than a blink.
#[test]
fn a_slow_look_does_not_make_a_recording_look_in_use() {
    let root = tempfile::tempdir().unwrap();
    let dir = record(root.path(), vec![0.1; 16_000]).dir.clone();
    let open = || OpenOptions::new().write(true).open(lock_path(&dir)).unwrap();
    let looking = open();
    looking.try_lock_shared().unwrap();
    std::thread::scope(|s| {
        s.spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(looking);
        });
        assert!(RecordingFile::claim(&dir).is_ok());
    });
    let recording = open();
    recording.try_lock().unwrap();
    let started = Instant::now();
    assert!(RecordingFile::claim(&dir).is_err());
    assert!(started.elapsed() < Duration::from_secs(2), "a recording someone really has is refused soon");
}
