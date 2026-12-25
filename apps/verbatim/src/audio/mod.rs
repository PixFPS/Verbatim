//! Decoding and VAD come from the shared core. Playback and live recording
//! live here.
pub mod pc_time;
pub mod player;
pub mod recorder;
pub mod recording_file;

pub use speech_core::audio::*;

use std::sync::atomic::{AtomicBool, Ordering};

static DEVICES: AtomicBool = AtomicBool::new(false);

/// For the tests that are there to try this PC's sound devices.
#[cfg(test)]
pub(crate) fn use_devices() {
    DEVICES.store(true, Ordering::Relaxed);
}

/// Whether this process opens and lists no audio devices, as in a test.
pub fn is_silent() -> bool {
    !crate::this_pc::is_the_app() && !DEVICES.load(Ordering::Relaxed)
}
