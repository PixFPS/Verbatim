//! Third test round: helper programs that hang.
use super::*;
use std::time::{Duration, Instant};

/// A real program, called ffmpeg.exe and ffprobe.exe, that does what `mode` says.
fn helper(dir: &std::path::Path, body: &str) -> PathBuf {
    let source = dir.join("tn3b_helper.rs");
    std::fs::write(&source, format!("use std::io::Write;\nfn main() {{ {body} }}\n")).unwrap();
    let exe = dir.join("ffmpeg.exe");
    let made = std::process::Command::new("rustc").arg("-O").arg(&source).arg("-o").arg(&exe).status().unwrap();
    assert!(made.success());
    std::fs::copy(&exe, dir.join("ffprobe.exe")).unwrap();
    exe
}

/// Both run while the window is drawn, so the app stands still as long as the helper does.
/// The stand-in gives up after 20 s, a real one that waits for a network drive need not.
#[test]
fn a_helper_that_hangs_does_not_freeze_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let exe = helper(dir.path(), "std::thread::sleep(std::time::Duration::from_secs(20)); std::io::stdout().flush().unwrap();");
    let wav = dir.path().join("call.wav");
    crate::audio::write_wav_16k(&wav, &[0.1; 16_000]).unwrap();
    let settings = AppSettings { ffmpeg_override: exe.display().to_string(), ..Default::default() };
    let start = Instant::now();
    let _dialog = NewTranscriptionDialog::open_for_files(vec![wav], &settings);
    assert!(start.elapsed() < Duration::from_secs(10), "opening the dialog took {:?}", start.elapsed());
}
