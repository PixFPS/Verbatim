//! Second test round: regrouping, and lines against speech at known times.
use super::*;
use anyhow::Context as _;

/// The app throws the result away when the project changed meanwhile, but the voice times of
/// that result are already on disk. `Project::speech` then mixes both.
#[test]
fn a_regroup_that_is_thrown_away_changes_nothing_on_disk() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = saved_call(dir.path(), &[(1.0, "hello"), (8.0, "there")])?;
    std::fs::write(dir.path().join("diarize_cache.json"), serde_json::to_vec(&two_voice_cache())?)?;
    let (two, _) = execute_recluster(project, 2, 1, false)?;
    let files = || -> Vec<(String, Vec<u8>)> {
        let mut all: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap())).collect();
        all.sort();
        all
    };
    let (before, speech) = (files(), format!("{:?}", two.speech().iter().map(|s| (s.speaker, s.start, s.end)).collect::<Vec<_>>()));
    let _discarded = execute_recluster(two.clone(), 1, 1, false)?;
    let now = format!("{:?}", two.speech().iter().map(|s| (s.speaker, s.start, s.end)).collect::<Vec<_>>());
    let changed: Vec<_> = files().into_iter().filter(|f| !before.contains(f)).map(|f| f.0).collect();
    assert!(changed.is_empty(), "changed {changed:?}; speech was {speech}, is {now}");
    Ok(())
}

const SAID: [(&str, &str); 6] = [("fox", "say0"), ("purple", "say1"), ("wednesday", "say2"), ("library", "say3"), ("garden", "say4"), ("elephants", "say5")];

/// Speech from a file, from its first loud sample.
fn said(name: &str) -> Vec<f32> {
    let dir = PathBuf::from(std::env::var_os("FOUND_TTS").expect("FOUND_TTS"));
    let s = crate::audio::decode_wav_to_16k_mono(&dir.join(format!("{name}.wav"))).unwrap();
    let from = s.iter().position(|v| v.abs() > 0.02).unwrap();
    let to = s.iter().rposition(|v| v.abs() > 0.02).unwrap();
    s[from..to].to_vec()
}

/// The six sentences at known times, in one file, in two tracks of a video with the second one
/// late, and after a pause of 70 seconds.
#[test]
#[ignore = "needs SPEECH_MODELS_DIR, FFmpeg on PATH and FOUND_TTS"]
fn every_sentence_is_where_it_was_said() {
    let dir = tempfile::tempdir().unwrap();
    let place = |times: &[(usize, f64)], secs: f64, to: &Path| {
        let mut s = vec![0.0f32; (secs * 16e3) as usize];
        for &(k, at) in times {
            for (i, v) in said(SAID[k].1).into_iter().enumerate() { s[(at * 16e3) as usize + i] += v; }
        }
        write_wav_16k(to, &s).unwrap();
    };
    let one = dir.path().join("one.wav");
    let all = [(0, 2.0), (1, 7.5), (2, 14.0), (3, 88.0), (4, 93.0), (5, 119.3)];
    place(&all, 125.0, &one);
    let (left, right, video) = (dir.path().join("left.wav"), dir.path().join("right.wav"), dir.path().join("two.mkv"));
    place(&[(0, 2.0), (2, 14.0), (4, 30.0)], 40.0, &left);
    place(&[(1, 5.0), (3, 20.0), (5, 32.0)], 38.0, &right);
    let made = std::process::Command::new(crate::audio::find_ffmpeg("").unwrap()).args(["-v", "error", "-y", "-i"]).arg(&left).args(["-itsoffset", "3.5", "-i"]).arg(&right)
        .args(["-map", "0:a", "-map", "1:a", "-c:a", "libopus"]).arg(&video).status().unwrap();
    assert!(made.success());
    let mut wrong = Vec::new();
    for (file, tracks, mic, diarize, vad, want) in [
        (&one, vec![0], None, false, true, all.to_vec()),
        (&one, vec![0], None, false, false, all.to_vec()),
        (&one, vec![0], None, true, true, all.to_vec()),
        (&video, vec![1], Some(0), false, true, vec![(0, 2.0), (2, 14.0), (4, 30.0), (1, 8.5), (3, 23.5), (5, 35.5)]),
        (&video, vec![0, 1], None, true, true, vec![(0, 2.0), (2, 14.0), (4, 30.0), (1, 8.5), (3, 23.5), (5, 35.5)]),
    ] {
        let settings = AppSettings { cpu_threads: 4, ..Default::default() };
        let mut job = TranscriptionJobRecord::new("said".into(), file.to_string_lossy().into(), &settings);
        (job.audio_tracks, job.mic_track, job.diarize, job.use_vad) = (tracks.clone(), mic, diarize, vad);
        let (tx, _rx) = crossbeam_channel::unbounded();
        let label = format!("{} tracks {tracks:?} mic {mic:?} speakers {diarize} vad {vad}", file.file_name().unwrap().to_string_lossy());
        let (_, path) = execute_transcription_job(dir.path(), job, &settings, None, Default::default(), &tx).unwrap_or_else(|e| panic!("{label}: {e:#}"));
        let p = Project::load(&path).unwrap();
        println!("{label}: {:?}", p.rows.iter().map(|r| (r.source.as_str(), r.speaker, (r.start * 100.0).round() / 100.0, (r.end * 100.0).round() / 100.0, r.text.as_str())).collect::<Vec<_>>());
        for (k, at) in want {
            let length = said(SAID[k].1).len() as f64 / 16e3;
            let row = p.rows.iter().find(|r| r.text.to_lowercase().contains(SAID[k].0));
            match row {
                None => wrong.push(format!("{label}: no line with {}", SAID[k].0)),
                Some(r) => {
                    // The word itself, when the line holds more than one sentence.
                    let word = r.words.iter().find(|w| w.text.to_lowercase().contains(SAID[k].0)).map(|w| w.start);
                    if word.is_none_or(|w| w < at - 0.3 || w > at + length + 0.3) || r.start > at + 0.6 || r.end < at + length - 0.8 {
                        wrong.push(format!("{label}: {} said at {at:.1} to {:.1}, line {:.2} to {:.2}, word at {word:?}", SAID[k].0, at + length, r.start, r.end));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Settings, GPU Acceleration unticked, and the default model installed as the app installs it.
#[test]
#[ignore = "needs SPEECH_MODELS_DIR with the default model as Verbatim downloads it, and FOUND_TTS"]
fn the_default_model_works_with_gpu_acceleration_off() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("a.wav");
    write_wav_16k(&wav, &said("say0")).unwrap();
    for use_gpu in [true, false] {
        let settings = AppSettings { use_gpu, cpu_threads: 4, ..Default::default() };
        assert!(crate::models::model_ready(settings.default_backend, &settings.default_model_id));
        let mut job = TranscriptionJobRecord::new("said".into(), wav.to_string_lossy().into(), &settings);
        job.diarize = false;
        let (tx, _rx) = crossbeam_channel::unbounded();
        let done = execute_transcription_job(dir.path(), job, &settings, None, Default::default(), &tx);
        println!("use_gpu {use_gpu}: {:?}", done.as_ref().map(|d| Project::load(&d.1).unwrap().rows[0].text.clone()).map_err(|e| format!("{e:#}")));
        assert!(done.is_ok(), "use_gpu {use_gpu}: {:#}", done.unwrap_err());
    }
}

/// Regrouping to any count, again and again, with voices renamed in between: every word stays,
/// once and in order, and every line has a voice.
#[test]
fn model_of_regrouping_keeps_every_word() -> Result<()> {
    for seed in 1..=300u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut below = |n: usize| { state ^= state << 13; state ^= state >> 7; state ^= state << 17; (state >> 9) as usize % n };
        let dir = tempfile::tempdir()?;
        // Up to four voices in ten chunks of a second.
        let voices = 1 + below(4);
        let mut cache = two_voice_cache();
        cache.embeddings = (0..10).map(|_| { let v = below(voices); (0..4).map(|d| if d == v { 1.0 } else { 0.01 * below(9) as f32 }).collect() }).collect();
        std::fs::write(dir.path().join("diarize_cache.json"), serde_json::to_vec(&cache)?)?;
        let mut at = 0.0;
        let words: Vec<(f64, String)> = (0..below(25)).map(|i| { at += 0.21 + below(8) as f64 * 0.1; (at, format!("w{i}")) }).collect();
        let given: Vec<(f64, &str)> = words.iter().map(|(t, w)| (*t, w.as_str())).collect();
        let mut project = saved_call(dir.path(), &given)?;
        for round in 0..4 {
            let count = below(6);
            let label = format!("seed {seed} round {round} count {count}");
            (project, _) = execute_recluster(project, count, 1, false).with_context(|| label.clone())?;
            // The first time there may be no lines yet to regroup.
            let text: Vec<&str> = project.rows.iter().flat_map(|r| r.text.split_whitespace()).collect();
            assert_eq!(text, words.iter().map(|w| w.1.as_str()).collect::<Vec<_>>(), "{label}");
            assert!(project.rows.iter().all(|r| r.speaker < project.names.len() && r.start <= r.end), "{label}");
            assert!(count == 0 || project.names.len() <= count, "{label}: {} voices", project.names.len());
            assert!(project.rows.windows(2).all(|w| w[0].start <= w[1].start), "{label}");
            if below(2) == 0 { let i = below(project.names.len()); project.names[i] = format!("name {round}"); }
        }
    }
    Ok(())
}

/// A project folder that was moved and renamed plays its own audio, not the one left behind.
#[test]
fn a_moved_and_renamed_project_uses_the_audio_beside_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (old, new) = (dir.path().join("old"), dir.path().join("new place"));
    std::fs::create_dir(&old)?;
    write_wav_16k(&old.join("audio.wav"), &[0.1; 1600])?;
    let mut p = saved_call(&old, &[(0.0, "hello")])?;
    p.save()?;
    std::fs::create_dir(&new)?;
    std::fs::copy(old.join("audio.wav"), new.join("audio.wav"))?;
    std::fs::rename(old.join("call.verbatim.json"), new.join("Renamed é.verbatim.json"))?;
    let moved = Project::load(&new.join("Renamed é.verbatim.json"))?;
    let audio = moved.resolve_audio_path("audio").context("no audio")?;
    assert_eq!(audio.parent().unwrap(), new.canonicalize()?);
    std::fs::remove_file(new.join("audio.wav"))?;
    assert!(moved.resolve_audio_path("audio").is_none());
    Ok(())
}

/// Two were asked for, one of them the mic, and the mic was empty. One voice was looked for then.
#[test]
fn a_second_voice_can_be_asked_for_after_an_empty_mic() -> Result<()> {
    let mut job = TranscriptionJobRecord::new("call".into(), "call.mkv".into(), &AppSettings::default());
    (job.audio_tracks, job.mic_track, job.speaker_count) = (vec![0], Some(1), 2);
    assert_eq!(others_to_find(&job), 1);
    let dir = tempfile::tempdir()?;
    let mut project = saved_call(dir.path(), &[(1.0, "hello"), (8.0, "there")])?;
    std::fs::write(dir.path().join("diarize_cache.json"), serde_json::to_vec(&two_voice_cache())?)?;
    project.expected_speakers = others_to_find(&job);
    let (two, message) = execute_recluster(project, 2, 1, false)?;
    assert_eq!(two.names.len(), 2, "{message}");
    Ok(())
}
