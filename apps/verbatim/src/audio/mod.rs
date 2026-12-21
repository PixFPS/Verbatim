//! Decoding and VAD come from the shared core. Playback and live recording are
//! Verbatim's own.
pub mod player;
pub mod recorder;

pub use speech_core::audio::*;
