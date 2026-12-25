//! The PC sleeps during a recording. The clock and the devices are made up.
use super::*;
use crate::audio::pc_time::PcTime;

const SECOND: usize = TARGET_SAMPLE_RATE as usize;
const RATE: u32 = 48_000;

/// What the app is told about the one device there is.
#[derive(Default)]
struct Plugged {
    missing: bool,
    /// Opened, but nothing comes from it and it gives no error.
    playing: bool,
    opened: usize,
    sound: Option<Box<dyn FnMut(Vec<f32>) + Send>>,
    lost: Option<Box<dyn Fn() + Send>>,
}

struct FakeStream(Arc<Mutex<Plugged>>, usize);

impl Source for FakeStream {
    fn play(&self) -> Result<()> {
        self.0.lock().playing = true;
        Ok(())
    }
}

impl Drop for FakeStream {
    fn drop(&mut self) {
        let mut plugged = self.0.lock();
        if plugged.opened == self.1 {
            (plugged.playing, plugged.sound, plugged.lost) = (false, None, None);
        }
    }
}

struct Pc {
    time: Arc<Mutex<PcTime>>,
    device: Arc<Mutex<Plugged>>,
    recorder: LiveRecorder,
    slept: Vec<u64>,
    dir: tempfile::TempDir,
}

impl Pc {
    /// Starts a recording of the desktop or of a microphone.
    fn recording(desktop: bool) -> Self {
        // A PC that had slept before the recording.
        let time = Arc::new(Mutex::new(PcTime { awake: Duration::from_secs(5000), asleep: Duration::from_secs(900) }));
        let device = Arc::new(Mutex::new(Plugged::default()));
        let (clock, plugged) = (time.clone(), device.clone());
        let open: Open = Arc::new(move |_, _, capture| {
            let mut device = plugged.lock();
            anyhow::ensure!(!device.missing, "The device is not there");
            device.opened += 1;
            device.lost = Some(Box::new(capture.on_lost()));
            device.sound = Some(Box::new(capture.on_sound(RATE)));
            let source = Box::new(FakeStream(plugged.clone(), device.opened));
            Ok(Opened { source, name: "Example".into(), id: None })
        });
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = LiveRecorder::with(Arc::new(move || *clock.lock()), open);
        recorder.recordings_root = Some(dir.path().to_path_buf());
        recorder.start(Some(&AudioInputDevice { name: "Example".into(), is_loopback: desktop })).unwrap();
        Self { time, device, recorder, slept: vec![], dir }
    }

    fn look(&mut self) {
        self.slept.extend(self.recorder.poll().map(|slept| slept.as_secs()));
    }

    /// Time passes in packets of 10 ms, with this sound or without any.
    fn pass(&mut self, ms: u64, level: Option<f32>) {
        for n in 1..=ms / 10 {
            self.time.lock().awake += Duration::from_millis(10);
            let mut device = self.device.lock();
            if let (Some(level), true, Some(sound)) = (level, device.playing, &mut device.sound) {
                sound(vec![level; RATE as usize / 100]);
            }
            drop(device);
            if n % 10 == 0 {
                self.look();
            }
        }
    }

    fn sleep(&mut self, secs: u64) {
        self.time.lock().asleep += Duration::from_secs(secs);
    }

    fn unplug(&mut self) {
        let mut device = self.device.lock();
        (device.missing, device.playing, device.sound) = (true, false, None);
        let lost = device.lost.take();
        drop(device);
        if let Some(lost) = lost {
            lost();
        }
    }

    fn secs(&self) -> f64 {
        self.recorder.recorded_duration_secs()
    }

    /// Stops, and compares the file with what was in memory.
    fn finish(&mut self) -> Vec<f32> {
        let samples = self.recorder.finish();
        let file = self.recorder.take_file().unwrap();
        assert!(file.complete && file.dir.starts_with(self.dir.path()));
        assert_eq!(file.read_samples().unwrap().len(), samples.len());
        samples
    }
}

fn near(secs: f64, expected: f64) -> bool {
    (secs - expected).abs() < 0.06
}

#[track_caller]
fn assert_length(samples: &[f32], expected: f64) {
    let secs = samples.len() as f64 / SECOND as f64;
    assert!(near(secs, expected), "{secs} s instead of {expected} s");
}

#[test]
fn time_asleep_is_not_recorded() {
    for desktop in [false, true] {
        for asleep in [3, 60, 9 * 3600] {
            let mut pc = Pc::recording(desktop);
            pc.pass(2000, Some(0.5));
            pc.sleep(asleep);
            pc.look();
            assert_eq!((pc.slept.as_slice(), pc.recorder.slept()), ([asleep].as_slice(), Some(Duration::from_secs(asleep))));
            pc.pass(3000, Some(-0.5));
            assert!(near(pc.secs(), 5.0), "{} s", pc.secs());
            assert_eq!((pc.device.lock().opened, pc.recorder.device_lost()), (2, false));
            pc.pass(60_000, Some(-0.5));
            assert_eq!((pc.slept.len(), pc.recorder.slept()), (1, None), "it is said once, and not forever");
            let samples = pc.finish();
            assert_length(&samples, 65.0);
            let silent = samples.iter().filter(|s| s.abs() < 0.01).count();
            assert!(silent < SECOND / 10, "{silent} silent samples");
        }
    }
}

/// A silent desktop sends nothing, so only the clock knows how long the recording is.
#[test]
fn a_silent_desktop_is_as_long_as_the_time_awake() {
    let mut pc = Pc::recording(true);
    pc.pass(1000, Some(0.5));
    pc.pass(4000, None);
    pc.sleep(7200);
    pc.pass(5000, None);
    pc.pass(1000, Some(0.5));
    let samples = pc.finish();
    assert_length(&samples, 11.0);
    assert!(samples[SECOND + 200..10 * SECOND - 200].iter().all(|s| *s == 0.0));
    assert!(samples[10 * SECOND + 200..].iter().all(|s| *s > 0.4));
}

/// The same sound in both tracks must be at the same place, also after several sleeps and
/// with devices that need a while to come back.
#[test]
fn microphone_and_desktop_stay_in_step() {
    let marks = [false, true].map(|desktop| {
        let mut pc = Pc::recording(desktop);
        pc.pass(2000, Some(0.1));
        let mut marks = Vec::new();
        for (asleep, back_after) in [(5, 0), (30_000, 4000), (600, 0), (2, 9000)] {
            pc.device.lock().missing = back_after > 0;
            pc.sleep(asleep);
            pc.pass(back_after, Some(0.1));
            pc.device.lock().missing = false;
            pc.pass(3000, Some(0.1));
            pc.pass(100, Some(0.9));
            pc.pass(20_000, Some(0.1));
        }
        assert_eq!(pc.slept, [5, 30_000, 600, 2]);
        let samples = pc.finish();
        assert_length(&samples, 2.0 + 4.0 * 23.1 + 13.0);
        for n in 1..samples.len() {
            if samples[n] > 0.5 && samples[n - 1] <= 0.5 {
                marks.push(n as f64 / SECOND as f64);
            }
        }
        marks
    });
    assert_eq!(marks.each_ref().map(Vec::len), [4, 4], "{marks:?}");
    for (mic, desktop) in marks[0].iter().zip(&marks[1]) {
        assert!(near(*mic, *desktop), "{marks:?}");
    }
}

#[test]
fn sleep_right_at_the_start_and_at_the_end() {
    for desktop in [false, true] {
        let mut pc = Pc::recording(desktop);
        pc.sleep(3600);
        pc.pass(2000, Some(0.5));
        // Stopped before the app had a look at the clock again.
        pc.sleep(3600);
        let samples = pc.finish();
        assert_length(&samples, 2.0);
        assert_eq!(pc.recorder.slept(), None);

        // The next recording knows nothing about it.
        pc.recorder.start(None).unwrap();
        pc.pass(1000, Some(0.5));
        assert_eq!((pc.slept.as_slice(), pc.recorder.slept()), ([3600].as_slice(), None));
        assert_length(&pc.finish(), 1.0);
    }
}

#[test]
fn a_device_that_is_gone_after_waking_ends_the_recording() {
    for desktop in [false, true] {
        for error_first in [false, true] {
            let mut pc = Pc::recording(desktop);
            pc.pass(3000, Some(0.5));
            if error_first {
                pc.unplug();
                pc.look();
                assert!(pc.recorder.device_lost());
            }
            pc.device.lock().missing = true;
            pc.sleep(3600);
            pc.look();
            assert!(pc.recorder.is_reopening() && !pc.recorder.device_lost());
            pc.pass(10_000, None);
            assert!(!pc.recorder.device_lost(), "it still has time to come back");
            pc.pass(6000, None);
            assert!(pc.recorder.device_lost() && !pc.recorder.is_reopening());
            // Too late: it says that the recording has stopped.
            pc.device.lock().missing = false;
            pc.pass(20_000, Some(0.5));
            assert_eq!((pc.recorder.device_lost(), pc.device.lock().opened), (true, 1));
            assert_length(&pc.finish(), 3.0);
        }
    }
}

/// A USB microphone can be taken away once more shortly after waking.
#[test]
fn a_device_that_goes_again_after_waking_is_opened_again() {
    let mut pc = Pc::recording(false);
    pc.pass(2000, Some(0.5));
    pc.sleep(100);
    pc.pass(1000, Some(0.5));
    pc.unplug();
    pc.pass(2000, Some(0.5));
    assert!(!pc.recorder.device_lost());
    pc.device.lock().missing = false;
    pc.pass(5000, Some(0.5));
    assert_eq!((pc.recorder.device_lost(), pc.device.lock().opened), (false, 3));
    assert_length(&pc.finish(), 10.0);
}

#[test]
fn without_sleep_an_unplugged_device_stays_lost() {
    for desktop in [false, true] {
        let mut pc = Pc::recording(desktop);
        pc.pass(2000, Some(0.5));
        pc.unplug();
        assert!(pc.recorder.device_lost(), "at once");
        pc.device.lock().missing = false;
        pc.pass(30_000, Some(0.5));
        // It was lost long before this sleep.
        pc.sleep(3600);
        pc.pass(5000, Some(0.5));
        assert_eq!((pc.recorder.device_lost(), pc.device.lock().opened), (true, 1));
        assert_length(&pc.finish(), 2.0);
    }
}

#[test]
fn a_paused_recording_stays_paused_through_sleep() {
    for desktop in [false, true] {
        let mut pc = Pc::recording(desktop);
        pc.pass(2000, Some(0.5));
        pc.recorder.set_paused(true);
        pc.pass(5000, Some(0.5));
        pc.sleep(3600);
        pc.pass(5000, Some(0.5));
        assert!(near(pc.secs(), 2.0) && !pc.recorder.is_reopening(), "{} s", pc.secs());
        pc.recorder.set_paused(false);
        pc.pass(3000, Some(0.5));
        assert_length(&pc.finish(), 5.0);
    }
}

#[test]
fn gaps_without_sleep_are_filled_as_before() {
    let mut pc = Pc::recording(true);
    pc.pass(1000, Some(0.5));
    for _ in 0..5 {
        pc.pass(700, None);
        pc.pass(300, Some(0.5));
    }
    let samples = pc.finish();
    assert_length(&samples, 6.0);
    let silent = samples.iter().filter(|s| **s == 0.0).count() as f64 / SECOND as f64;
    assert!(near(silent, 3.5), "{silent} s of silence");
    // A microphone sends all the time. Its hiccups never were filled.
    let mut pc = Pc::recording(false);
    pc.pass(1000, Some(0.5));
    pc.pass(300, None);
    pc.pass(1000, Some(0.5));
    assert_length(&pc.finish(), 2.0);
    assert_eq!((pc.slept.len(), pc.device.lock().opened), (0, 1));
}

/// The real desktop is opened a second time, with a sleep that is made up.
#[test]
#[ignore = "requires a Windows output device"]
fn a_real_device_opens_again_after_waking() {
    crate::audio::use_devices();
    let output = list_input_devices().into_iter().find(|d| d.is_loopback).expect("an output device");
    let extra = Arc::new(Mutex::new(Duration::ZERO));
    let asleep = extra.clone();
    let now: Now = Arc::new(move || { let time = pc_time(); PcTime { asleep: time.asleep + *asleep.lock(), ..time } });
    let mut recorder = LiveRecorder::with(now, Arc::new(open_device));
    let dir = tempfile::tempdir().unwrap();
    recorder.recordings_root = Some(dir.path().to_path_buf());
    recorder.start(Some(&output)).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    *extra.lock() = Duration::from_secs(3600);
    assert_eq!(recorder.poll(), Some(Duration::from_secs(3600)));
    assert!(!recorder.is_reopening() && !recorder.device_lost() && recorder.stream.is_some());
    std::thread::sleep(Duration::from_millis(500));
    let secs = recorder.finish().len() as f64 / SECOND as f64;
    assert!((0.9..3.0).contains(&secs), "{secs}");
}
