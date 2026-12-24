//! Every kind of file the app offers to open, as a real small file made by FFmpeg.
use crate::audio::{extract_track_to_wav, find_ffmpeg, probe_audio_tracks};

/// How FFmpeg makes one, when the name alone doesn't tell it.
fn how(extension: &str) -> &'static [&'static str] {
    match extension {
        "amr" => &["-ar", "8000", "-c:a", "libopencore_amrnb"],
        "3gp" | "3g2" => &["-ar", "8000", "-c:a", "aac"],
        "dts" => &["-c:a", "dca", "-strict", "-2"],
        "mxf" => &["-f", "lavfi", "-i", "color=s=720x576:r=25:d=2", "-ar", "48000", "-shortest"],
        "wma" | "wmv" => &["-c:a", "wmav2"],
        _ => &[],
    }
}

#[test]
#[ignore = "needs FFmpeg"]
fn every_kind_of_file_the_app_offers_opens() {
    let ffmpeg = find_ffmpeg(&std::env::var("VERBATIM_TEST_FFMPEG").unwrap_or_default()).expect("FFmpeg");
    let ffmpeg = ffmpeg.to_str().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut wrong = Vec::new();
    for extension in super::MEDIA_EXTENSIONS.iter().chain(crate::url_import::MORE_MEDIA) {
        let path = dir.path().join(format!("talk.{extension}"));
        // FFmpeg can read this kind but not make it.
        if *extension == "ape" {
            continue;
        }
        let made = std::process::Command::new(ffmpeg)
            .args(["-v", "error", "-nostdin", "-f", "lavfi", "-i", "sine=d=2:r=48000"]).args(how(extension)).arg(&path).output().unwrap();
        assert!(made.status.success(), "could not make .{extension}: {}", String::from_utf8_lossy(&made.stderr));
        let tracks = probe_audio_tracks(&path, ffmpeg).len();
        match extract_track_to_wav(&path, 0, &dir.path().join("out.wav"), ffmpeg) {
            Ok(audio) if tracks == 1 && (30_000..35_000).contains(&audio.samples.len()) && audio.samples.iter().any(|s| s.abs() > 0.05) => {}
            Ok(audio) => wrong.push(format!(".{extension}: {tracks} tracks, {} samples", audio.samples.len())),
            Err(e) => wrong.push(format!(".{extension}: {e:#}")),
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
