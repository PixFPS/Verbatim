//! How long Windows has been running, with the time the PC was asleep kept apart. `Instant`
//! goes on while the PC sleeps, which made hours of silence out of a night.
use std::sync::Arc;
use std::time::Duration;
use windows_sys::Win32::System::WindowsProgramming::{QueryInterruptTimePrecise, QueryUnbiasedInterruptTimePrecise};

#[derive(Debug, Clone, Copy, Default)]
pub struct PcTime {
    pub awake: Duration,
    pub asleep: Duration,
}

/// Tests have a clock of their own, as they can't send the PC to sleep.
pub type Now = Arc<dyn Fn() -> PcTime + Send + Sync>;

pub fn pc_time() -> PcTime {
    // Windows counts in steps of 100 ns.
    let time = |steps: u64| Duration::from_micros(steps / 10);
    loop {
        let (mut before, mut all, mut awake) = (0, 0, 0);
        unsafe {
            QueryUnbiasedInterruptTimePrecise(&mut before);
            QueryInterruptTimePrecise(&mut all);
            QueryUnbiasedInterruptTimePrecise(&mut awake);
        }
        // A thread that had to wait in between would take that for sleep.
        if time(awake - before) < Duration::from_millis(100) {
            return PcTime { awake: time(awake), asleep: time(all.saturating_sub(awake)) };
        }
    }
}

#[test]
fn the_time_awake_runs_like_any_clock() {
    let (start, before) = (std::time::Instant::now(), pc_time());
    std::thread::sleep(Duration::from_millis(300));
    let (after, most) = (pc_time(), start.elapsed());
    let passed = after.awake - before.awake;
    assert!(passed >= Duration::from_millis(290) && passed <= most + Duration::from_millis(5), "{passed:?} of {most:?}");
    assert!(after.asleep.abs_diff(before.asleep) < Duration::from_millis(200), "{before:?} {after:?}");
}