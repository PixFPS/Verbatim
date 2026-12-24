//! Few words for the narrow columns of a table. Pointing at them shows the whole text.
use std::borrow::Cow;

/// What a running job does, without the name of the graphics card, the model or the track.
pub(crate) fn stage(stage: &str) -> Cow<'static, str> {
    let is = |start: &[&str]| start.iter().any(|s| stage.contains(s));
    if is(&["chunk ", "transcribing ", "parallel workers"]) && !is(&["Detecting"]) {
        // `3/9`, one part of the recording after the other.
        let parts = stage.split(|c: char| !c.is_ascii_digit() && c != '/').filter_map(|w| w.split_once('/'));
        if let Some((n, all)) = { parts }.find(|(n, all)| n.parse::<u32>().is_ok() && all.parse::<u32>().is_ok()) {
            // Thousands only fit without the word.
            return if all.len() < 4 { format!("Part {n} of {all}") } else { format!("{n} of {all}") }.into();
        }
    }
    let known: [(&[&str], &str); 8] = [
        (&["Loading the voice", "Loading speaker", "Finding voices", "Clustering", "dentifying speakers", "Extracting Nemotron", "Speakers identified", "Voice identification"], "Finding voices"),
        (&["Loading"], "Loading model"),
        (&["Finding speech", "Detecting speech"], "Finding speech"),
        (&["Extracting audio"], "Reading audio"),
        (&["Separating voices", "isolated voices"], "Splitting voices"),
        (&["Finalizing", "Done", "No audio"], "Finishing"),
        (&["Waiting", "Queued"], "Starting"),
        (&["ranscribing"], "Transcribing"),
    ];
    known.iter().find(|(parts, _)| is(parts)).map_or("Running", |(_, short)| short).into()
}

/// The name of a model, and shorter ones that still tell it from the others.
pub(crate) fn model(name: &str) -> [&str; 3] {
    if name == "Distil-Whisper Large v3" {
        return [name, "Distil Large v3", "Distil Large v3"];
    }
    let plain = name.strip_prefix("Whisper ").unwrap_or(name);
    [name, plain, plain.strip_prefix("Large v3 ").unwrap_or(plain)]
}

/// Why something failed. The first line with one of its parts in the reason is the one.
/// Lower case, as a part can be at the start of a sentence or in the middle.
const REASONS: [(&[&str], &str); 39] = [
    (&["canceled"], "Canceled"),
    (&["auto-export failed"], "Auto-export failed"),
    (&["interrupted when"], "The app was closed"),
    (&["transcript saved."], "Saved with a warning"),
    (&["disk is full"], "The disk is full"),
    (&["access is denied"], "Access is denied"),
    (&["read-only"], "Can't write there"),
    (&["avx2"], "Processor is too old"),
    (&["playlist or a text file"], "Not a recording"),
    (&["no audio in the chosen", "no audio could be read"], "No audio found"),
    (&["track isn't there", "find audio for track"], "The track is missing"),
    (&["is empty"], "The file is empty"),
    (&["least one audio track"], "No track is chosen"),
    (&["without ffmpeg", "need ffmpeg", "needs ffmpeg"], "FFmpeg is needed"),
    (&["is missing", "does not exist", "moved, deleted"], "The file is missing"),
    (&["engine crashed", "worker unavailable"], "The engine crashed"),
    (&["proxy"], "The proxy refused it"),
    (&["certificate", "secure connection"], "No safe connection"),
    (&["could not find ", "could not connect"], "No connection"),
    (&["was interrupted"], "Connection was lost"),
    (&["did not answer in time"], "No answer in time"),
    (&["api profile"], "No API profile chosen"),
    (&["quota", "billing", "credit"], "Quota is used up"),
    (&["api key", "refused the key"], "Check the API key"),
    (&["base url", "require https"], "Check the base URL"),
    (&["too many requests", "busy"], "The server is busy"),
    (&["the api ", "the request to ", " answered ", "the server"], "The server refused"),
    (&["did not answer within", "did nothing for"], "The drive is too slow"),
    (&["try again in"], "The server is busy"),
    (&["longer than 37 hours"], "The audio is too long"),
    (&["wav file", "float wav", "read the audio", "read all of", "extract audio", "could not be opened", "project audio wav"], "Can't read the audio"),
    (&["unusable voice", "not enough speech"], "Too little speech"),
    (&["voice separation requires"], "Needs a local model"),
    (&["not a program for this pc", "could not start", "can't be opened", "can't be read", "program's output"], "FFmpeg can't start"),
    (&["choose an installed model", "then press retry", "unknown model", "unknown moonshine", "unknown parakeet"], "Model isn't installed"),
    (&["speaker identification is not"], "Voice model missing"),
    (&["npy", "missing x", "opening ", "model", "whisper", "loading ", "logits", "sepformer", "no gpu"], "The model failed"),
    (&["no folder on disk"], "No project folder"),
    (&["damaged"], "The file is damaged"),
];

/// For whatever others wrote and nobody has seen yet.
const OTHER: &str = "Stopped by an error";

pub(crate) fn reason(whole: &str) -> &'static str {
    known(whole).unwrap_or(OTHER)
}

fn known(whole: &str) -> Option<&'static str> {
    let whole = whole.to_lowercase();
    REASONS.iter().find(|(parts, _)| parts.iter().any(|p| whole.contains(p))).map(|(_, short)| *short)
}

#[cfg(test)]
pub(crate) fn every_reason() -> impl Iterator<Item = &'static str> {
    REASONS.iter().map(|(_, short)| *short).chain([OTHER])
}

/// A long reason that is shown as this one.
#[cfg(test)]
pub(crate) fn example(short: &str) -> String {
    let part = REASONS.iter().find(|(_, s)| *s == short).map_or("nothing known", |(parts, _)| parts[0]);
    format!("{part} {}", "and a lot of other words ".repeat(5))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first text after each `mark` in this source, with `x` for what is filled in.
    fn texts(file: &str, marks: &[&str]) -> Vec<String> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let source = std::fs::read_to_string(root.join(file)).unwrap().replace("\r\n", "\n");
        // Tests are at the end of a file, or after the function they are about.
        let mut code = String::new();
        let mut test = false;
        for line in source.lines() {
            test |= line.starts_with("#[test]") || line.starts_with("#[cfg(test)]");
            if !test && !line.trim_start().starts_with("//") {
                code.push_str(line);
                code.push('\n');
            }
            test &= !(line == "}" || line.ends_with(';') && !line.starts_with(' '));
        }
        let mut found = Vec::new();
        for (at, mark) in marks.iter().flat_map(|m| code.match_indices(m)) {
            let rest = &code[at + mark.len()..];
            let statement = &rest[..rest.find(";\n").unwrap_or(rest.len())];
            let Some(start) = statement.find('"') else { continue };
            let text = &statement[start + 1..];
            let text = &text[..text.find('"').unwrap_or(text.len())];
            let mut plain = String::new();
            for (n, part) in text.split('{').enumerate() {
                plain += if n > 0 { "x" } else { "" };
                plain += if n > 0 { part.split_once('}').map_or("", |p| p.1) } else { part };
            }
            if plain.contains(' ') {
                found.push(plain);
            }
        }
        found
    }

    /// A reason that is new gets its few words here, or it is too long for the column.
    #[test]
    fn every_reason_of_our_own_has_a_short_one() {
        let marks = ["bail!(", "anyhow!(", "ensure!(", "context("];
        let mut found = Vec::new();
        for file in ["audio/decode.rs", "audio/media_check.rs", "audio/mod.rs", "audio/wav.rs", "diarize/mod.rs", "diarize/nemotron.rs", "engines/cloud_api.rs", "engines/mod.rs", "engines/onnx_asr.rs", "engines/whisper.rs", "separation.rs", "compute.rs", "program.rs"] {
            found.extend(texts(&format!("crates/speech-core/src/{file}"), &marks));
        }
        for file in ["worker/mod.rs", "worker/recording.rs"] {
            found.extend(texts(&format!("apps/verbatim/src/{file}"), &marks));
        }
        found.extend(texts("crates/speech-core/src/http.rs", &["format!("]));
        found.extend(texts("crates/speech-core/src/program.rs", &["format!("]));
        assert!(found.len() > 80, "the source is read: {found:#?}");
        // Nothing but what others said.
        let ours = |text: &&String| text.split(|c: char| !c.is_alphabetic()).any(|word| word.len() > 1);
        let without: Vec<_> = found.iter().filter(ours).filter(|text| known(text).is_none()).collect();
        assert_eq!(without, [""; 0], "add a few words for them to REASONS");
    }

    #[test]
    fn every_stage_of_our_own_has_a_short_one() {
        let mut found = Vec::new();
        for file in ["diarize/mod.rs", "diarize/nemotron.rs", "engines/cloud_api.rs", "engines/onnx_asr.rs", "engines/whisper.rs", "separation.rs"] {
            found.extend(texts(&format!("crates/speech-core/src/{file}"), &["progress("]));
        }
        assert!(found.len() > 12, "the source is read: {found:#?}");
        let without: Vec<_> = found.iter().filter(|text| stage(&text.replace("x/x", "3/9").replace("/x", "/9")) == "Running").collect();
        assert_eq!(without, [""; 0], "add a few words for them to stage()");
    }

    #[test]
    fn stages_say_which_part_it_is() {
        for (whole, short) in [
            ("Transcribing chunk 3/9 (30%)", "Part 3 of 9"),
            ("Track 2 · Transcribing chunk 3/9 (30%)", "Part 3 of 9"),
            ("Transcribing chunk 12/1888 (0%)", "12 of 1888"),
            ("Moonshine transcribing 3/9", "Part 3 of 9"),
            ("Uploading chunk 3/9 to My 24/7 Server...", "Part 3 of 9"),
            ("Track 1 · Parakeet · 4 parallel workers · 0/9", "Part 0 of 9"),
            ("Identifying speakers · CPU (3/9)", "Finding voices"),
            ("Separating voices · CPU · 3/9", "Splitting voices"),
            ("Detecting speech chunks for Parakeet...", "Finding speech"),
            ("Loading Whisper model...", "Loading model"),
            ("Track 1 · Extracting audio…", "Reading audio"),
            ("", "Running"),
        ] {
            assert_eq!(stage(whole), short, "{whole}");
        }
    }

    #[test]
    fn reasons_say_what_matters() {
        for (whole, short) in [
            ("The audio file could not be opened.", "Can't read the audio"),
            ("The API answered: You exceeded your current quota, please check your plan and billing details.", "Quota is used up"),
            ("The API answered: Incorrect API key provided.", "Check the API key"),
            ("Could not find api.example.com. Check the internet connection.", "No connection"),
            ("Transcript saved. Auto-export failed: the disk is full.", "Auto-export failed"),
            ("Something nobody has thought of.", OTHER),
        ] {
            assert_eq!(reason(whole), short, "{whole}");
        }
    }
}
