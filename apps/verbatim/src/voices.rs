//! Known voices: recognizing someone from one project in the next.
//!
//! A voiceprint is made from the lines of one speaker in a project and stays on this PC, in
//! [`crate::AppSpec::shared_data_dir`]. All apps built on this crate use the same list. After a
//! transcription, a voice that clearly is someone known gets the name, and Review marks it. Any
//! other match is only a suggestion.
use crate::job::Progress;
use crate::own_file;
use crate::project::{Project, Recognized, Speech};
use crate::spec::app_name;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use speech_core::{
    audio::decode_audio_to_16k_mono,
    diarize::SpeakerSpan,
    profiles::{VOICE_MODEL, VOICE_SIZE, VoiceEncoder, best_match, voice_sample},
};
use std::{collections::BTreeMap, path::Path};

/// Said of a file that only a later version can read.
pub(crate) const NEWER: &str = "is newer than this app";

type Map<T> = BTreeMap<String, T>;

/// Voiceprints by name, and the speaker model each was made with. Voiceprints of different
/// models can't be compared. The oldest files are only names and voiceprints. They don't say which
/// model it was, and are read too.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Voices {
    prints: Map<Vec<f32>>,
    models: Map<String>,
    /// Who was forgotten, see [`mark`].
    forgotten: Vec<String>,
}

/// Stands for a forgotten person: they can be told when they turn up in an old file, but aren't
/// named here. Every time someone is forgotten the mark is another one.
fn mark(name: &str) -> Result<String> {
    let salt = uuid::Uuid::new_v4().simple().to_string();
    Ok(format!("{salt}:{}", salted(&salt, name)?))
}
fn salted(salt: &str, name: &str) -> Result<String> {
    Ok(speech_core::models::download::sha256_of(&mut format!("{salt}{}", person(name)).as_bytes())?)
}

impl Voices {
    pub fn new() -> Self {
        Self::default()
    }
    /// Remembers a voiceprint made with the speaker model of this version.
    pub fn learn(&mut self, name: String, print: Vec<f32>) {
        // One entry per person, however the name is written.
        let name = self.name_like(&name).cloned().unwrap_or(name);
        self.forgotten.retain(|mark| !is_of(mark, &name));
        self.models.insert(name.clone(), VOICE_MODEL.into());
        self.prints.insert(name, print);
    }
    /// Forgets someone, and says what their voiceprint was and which model made it, if that is known.
    pub fn forget(&mut self, name: &str) -> Result<Option<(Vec<f32>, Option<String>)>> {
        let mark = mark(name)?;
        self.forgotten.retain(|mark| !is_of(mark, name));
        self.forgotten.push(mark);
        let model = self.models.remove(name);
        Ok(self.prints.remove(name).map(|print| (print, model)))
    }
    /// Whether someone was forgotten and not learned again since.
    pub fn forgot(&self, name: &str) -> bool {
        self.forgotten.iter().any(|mark| is_of(mark, name))
    }
    /// Whether someone was forgotten since the list was like `before`.
    pub fn forgot_since(&self, before: &Self, name: &str) -> bool {
        self.forgotten.iter().any(|mark| !before.forgotten.contains(mark) && is_of(mark, name))
    }
    /// Takes over people from another file that aren't known yet and weren't forgotten.
    pub fn add_new(&mut self, other: Self) {
        for (name, print) in other.prints {
            if self.name_like(&name).is_none() && !self.forgot(&name) {
                if let Some(model) = other.models.get(&name) {
                    self.models.insert(name.clone(), model.clone());
                }
                self.prints.insert(name, print);
            }
        }
    }
    /// The name someone is remembered by.
    pub fn name_like(&self, name: &str) -> Option<&String> {
        self.prints.get_key_value(name).map(|(name, _)| name).or_else(|| self.prints.keys().find(|n| same_name(n, name)))
    }
    /// Learned with another speaker model, so the voice has to be learned again. Files from
    /// before don't say which model it was, but the size tells.
    pub fn outdated(&self, name: &str) -> bool {
        match self.models.get(name) {
            Some(model) => model != VOICE_MODEL,
            None => self.prints.get(name).is_some_and(|print| print.len() != VOICE_SIZE),
        }
    }
}

/// Whether this [`mark`] stands for someone of this name.
fn is_of(mark: &str, name: &str) -> bool {
    mark.split_once(':').is_some_and(|(salt, hash)| salted(salt, name).is_ok_and(|h| h == hash))
}

impl std::ops::Deref for Voices {
    type Target = Map<Vec<f32>>;
    fn deref(&self) -> &Self::Target {
        &self.prints
    }
}

impl std::ops::DerefMut for Voices {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.prints
    }
}

impl<const N: usize> From<[(String, Vec<f32>); N]> for Voices {
    fn from(voices: [(String, Vec<f32>); N]) -> Self {
        Self { prints: voices.into(), ..Self::default() }
    }
}

#[derive(Serialize, Deserialize)]
struct SavedVoice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    print: Vec<f32>,
}

impl Serialize for Voices {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Saved {
            version: u32,
            voices: Map<SavedVoice>,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            forgotten: Vec<String>,
        }
        let voice = |(name, print): (&String, &Vec<f32>)| (name.clone(), SavedVoice { model: self.models.get(name).cloned(), print: print.clone() });
        Saved { version: 2, voices: self.prints.iter().map(voice).collect(), forgotten: self.forgotten.clone() }.serialize(to)
    }
}

impl<'de> Deserialize<'de> for Voices {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Saved {
            Now { version: u32, voices: Map<SavedVoice>, #[serde(default)] forgotten: Vec<String> },
            /// Someone may be called "version", but then that is a list of numbers.
            Old(Map<Vec<f32>>),
        }
        Ok(match Saved::deserialize(from)? {
            Saved::Now { version: 2, voices, forgotten } => {
                let models = voices.iter().filter_map(|(name, v)| Some((name.clone(), v.model.clone()?))).collect();
                Self { prints: voices.into_iter().map(|(name, v)| (name, v.print)).collect(), models, forgotten }
            }
            Saved::Now { version, .. } => return Err(serde::de::Error::custom(format!("version {version} {NEWER}"))),
            Saved::Old(prints) => Self { prints, ..Self::default() },
        })
    }
}

/// Who a name means. Capitals don't make someone else of a person, and neither does whether an
/// accent was typed as part of its letter or after it. The accent itself does: Zoe and Zoë are two.
pub fn person(name: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(&name.trim().to_lowercase()).into_owned()
}

/// Whether two names mean the same person.
pub fn same_name(a: &str, b: &str) -> bool {
    a.trim() == b.trim() || person(a) == person(b)
}

/// How alike two voices must be, from 0 to 1, before a name is suggested.
pub const MATCH: f32 = 0.55;
/// How alike they must be before the app uses the name by itself, and how much more alike than
/// the next person it knows. A wrong name is worse than none. Measured with 26 readers of
/// LibriSpeech: nobody was taken for someone else (0.58 at most), and 121 of 123 samples of 10
/// seconds got their name. With a lot of noise only one in four did.
const CLEAR: f32 = 0.65;
const APART: f32 = 0.15;
/// Seconds of speech that takes.
const CLEAR_SPEECH: usize = 3;
const RATE: usize = 16_000;

/// Turns a stretch of 16 kHz speech into a voiceprint.
pub type Embed<'a> = &'a mut dyn FnMut(&[f32]) -> Result<Vec<f32>>;

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub speaker: usize,
    pub name: String,
    pub score: f32,
    /// It surely is this person.
    pub clear: bool,
}

/// The file with everyone known, in a data folder.
pub const FILE: &str = "voices.json";

/// Nobody is known yet when there is no file. One that can't be read is an error.
pub fn load(path: &Path) -> Result<Voices> {
    Ok(own_file::look(path).known()?.unwrap_or_default())
}

/// The voices in a file that someone chose.
pub fn read(file: &Path) -> Result<Voices> {
    let new: Voices = own_file::read(file)?;
    ensure!(usable(&new), "This isn't a {} voices file.", app_name());
    Ok(new)
}

pub fn usable(v: &Voices) -> bool {
    v.values().all(|print| !print.is_empty() && print.iter().all(|x| x.is_finite()))
}

/// The speaker model shared with speaker identification.
pub fn encoder(threads: usize, gpu: bool) -> Result<impl FnMut(&[f32]) -> Result<Vec<f32>>> {
    let mut encoder = VoiceEncoder::new(threads, gpu)?;
    Ok(move |audio: &[f32]| encoder.embed(audio))
}

/// Reads the project's audio one track at a time, keeping the last one.
struct Audio<'a> {
    project: &'a Project,
    speech: Vec<Speech>,
    last: Option<(String, Vec<f32>)>,
}
impl<'a> Audio<'a> {
    fn new(project: &'a Project) -> Self {
        Self { project, speech: project.speech(), last: None }
    }
    /// Up to `secs` of one speaker, from the track they speak on most.
    fn sample(&mut self, speaker: usize, secs: f64) -> Result<Vec<f32>> {
        let mut talk: Map<f64> = Map::new();
        for r in self.project.rows.iter().filter(|r| r.speaker == speaker) {
            *talk.entry(r.source.clone()).or_default() += (r.end - r.start).max(0.);
        }
        let (source, _) =
            talk.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)).context("This speaker has no lines")?;
        if self.last.as_ref().is_none_or(|(name, _)| *name != source) {
            let path = self.project.resolve_audio_path(&source)
                .context("The project's audio file is missing")?;
            self.last = Some((source.clone(), decode_audio_to_16k_mono(&path, 0, "")?));
        }
        let mut spans: Vec<_> = self.speech.iter()
            .filter(|s| s.source == source)
            .map(|s| SpeakerSpan { start: s.start, end: s.end, speaker: s.speaker })
            .collect();
        // Lines marked for review may belong to someone else.
        for r in self.project.rows.iter().filter(|r| r.source == source && r.speaker == speaker && r.needs_review) {
            spans = spans.into_iter().flat_map(|s| {
                let apart = s.speaker != speaker || s.end <= r.start || s.start >= r.end;
                let left = SpeakerSpan { end: if apart { s.end } else { r.start }, ..s.clone() };
                let right = SpeakerSpan { start: r.end, ..s.clone() };
                [Some(left), (!apart).then_some(right)]
            }).flatten().filter(|s| s.end > s.start).collect();
        }
        Ok(voice_sample(&self.last.as_ref().unwrap().1, &spans, speaker, secs))
    }
}

/// A voiceprint of one speaker in the project.
pub fn enroll(p: &Project, speaker: usize, embed: Embed) -> Result<Vec<f32>> {
    let sample = Audio::new(p).sample(speaker, 30.)?;
    ensure!(
        sample.len() >= 3 * RATE,
        "This needs at least 3 seconds of clear speech from the speaker."
    );
    embed(&sample)
}

/// Known names for the project's unnamed speakers. Each name goes to at most one
/// speaker, the closest, and never when the project already uses it.
pub fn suggest(p: &Project, voices: &Voices, embed: Embed, progress: Option<&Progress>) -> Result<Vec<Suggestion>> {
    let (old, free): (Map<Vec<f32>>, Map<Vec<f32>>) = voices.iter()
        .filter(|(name, _)| !p.names.iter().any(|n| same_name(n, name)))
        .map(|(name, v)| (name.clone(), v.clone()))
        .partition(|(name, _)| voices.models.get(name).is_some_and(|model| model != VOICE_MODEL));
    // The others are compared if the size fits.
    let mut size = None;
    // Also people who have their name in this project already: a voice most like theirs is
    // surely nobody else's.
    let everyone: Vec<_> = voices.iter().filter(|(name, _)| voices.models.get(*name).is_none_or(|model| model == VOICE_MODEL)).collect();
    let mut speakers: Vec<_> = p.rows.iter().map(|r| r.speaker).filter(|&i| p.is_unnamed(i)).collect();
    speakers.sort_unstable();
    speakers.dedup();
    let mut audio = Audio::new(p);
    let mut matches = vec![];
    let mut heard = 0;
    let mut problem = None;
    for (n, &speaker) in speakers.iter().enumerate() {
        if let Some(tell) = progress {
            tell(format!("Listening to voice {} of {}", n + 1, speakers.len()), Some(n as f32 / speakers.len() as f32))?;
        }
        match audio.sample(speaker, 10.).and_then(|s| Ok((embed(&s)?, s.len() >= CLEAR_SPEECH * RATE))) {
            Ok((voice, enough)) => {
                heard += 1;
                size = Some(voice.len());
                matches.extend(free.iter().filter_map(|known| {
                    let (name, score) = best_match([known], &voice, MATCH)?;
                    let next = best_match(everyone.iter().filter(|(other, _)| *other != name).copied(), &voice, -1.).map_or(-1., |(_, score)| score);
                    Some(Suggestion { speaker, name: name.into(), score, clear: enough && score >= CLEAR && score - next >= APART })
                }));
            }
            // A voice with too little speech is normal. Nothing readable at all is not.
            Err(e) => problem = Some(e),
        }
    }
    if let (0, Some(e)) = (heard, problem) {
        return Err(e);
    }
    if let Some(size) = size {
        let (fits, other): (Vec<_>, Vec<_>) = free.iter().partition(|(_, print)| print.len() == size);
        if fits.is_empty() && !(other.is_empty() && old.is_empty()) {
            let names: Vec<&str> = old.keys().chain(other.iter().map(|(name, _)| *name)).map(String::as_str).collect();
            anyhow::bail!(
                "{} remembered {} with an earlier speaker model, so it can't recognize {} any more. Open a project where {} named and choose Learn Again.",
                app_name(),
                names.join(", "),
                if names.len() == 1 { "that voice" } else { "those voices" },
                if names.len() == 1 { "that person is" } else { "they are" },
            );
        }
    }
    matches.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut out: Vec<Suggestion> = vec![];
    for m in matches {
        if !out.iter().any(|o| o.speaker == m.speaker || o.name == m.name) {
            out.push(m);
        }
    }
    out.sort_by_key(|m| m.speaker);
    Ok(out)
}

/// Notes in a project that was just transcribed whom the app knows, and names those who are clear.
/// Returns how many.
pub fn name_known(p: &mut Project, threads: usize, gpu: bool, progress: &Progress) -> Result<usize> {
    let voices = load(&crate::spec::spec().shared_data_dir().join(FILE))?;
    if voices.is_empty() {
        return Ok(0);
    }
    let found = suggest(p, &voices, &mut encoder(threads, gpu)?, Some(progress))?;
    p.compared = true;
    Ok(note(p, found))
}

fn note(p: &mut Project, found: Vec<Suggestion>) -> usize {
    let mut named = 0;
    for Suggestion { speaker, name, clear, .. } in found {
        let Some(id) = p.names.id(speaker).map(String::from) else { continue };
        let before = p.names[speaker].trim().to_string();
        if clear {
            p.names[speaker].clone_from(&name);
            named += 1;
        }
        p.recognized.insert(id, Recognized { name, before });
    }
    named
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::own_file::save;
    use serde_json::json;
    use std::fs;

    /// Each speaker "sounds" like a constant sample value.
    fn project(dir: &Path) -> Project {
        let mut p = Project::new_empty("Synthetic call".into());
        p.names = vec!["Ana".into(), String::new(), String::new(), String::new()].into();
        p.path = Some(dir.join("call.verbatim.json"));
        let mut row = |start: f64, end: f64, speaker: usize, source: &str| {
            p.rows.push(serde_json::from_value(json!({"start":start,"end":end,"text":"hello","speaker":speaker,"source":source,"needs_review":false})).unwrap());
        };
        row(0., 5., 0, "mic");
        row(0., 4., 1, "track_2");
        row(5., 9., 2, "track_2");
        row(9., 9.1, 3, "track_2");
        let level = |t: f64| if t < 5. { 0.25 } else { 0.5 };
        for (name, f) in [("mic", (|_| 0.75) as fn(f64) -> f32), ("track_2", level)] {
            let samples: Vec<f32> = (0..10 * RATE).map(|i| f(i as f64 / RATE as f64)).collect();
            speech_core::audio::write_wav_16k(&dir.join(format!("{name}.wav")), &samples).unwrap();
        }
        p
    }
    fn fake(audio: &[f32]) -> Result<Vec<f32>> {
        ensure!(audio.len() >= RATE / 5, "Not enough speech");
        let a = audio[audio.len() / 2] * std::f32::consts::PI;
        Ok(vec![a.cos(), a.sin()])
    }

    #[test]
    fn someone_known_is_suggested_and_nothing_is_renamed() {
        let dir = tempfile::tempdir().unwrap();
        let p = project(dir.path());
        let mut voices = Voices::new();
        voices.insert("Bo".into(), enroll(&p, 1, &mut fake).unwrap());
        voices.insert("Ana".into(), enroll(&p, 2, &mut fake).unwrap());
        let found = suggest(&p, &voices, &mut fake, None).unwrap();
        // Bo's voice is also near speaker 3, but a name goes to the closest voice only.
        // Ana is taken in this project, so she is never suggested.
        assert_eq!(found.iter().map(|m| (m.speaker, m.name.as_str())).collect::<Vec<_>>(), [(1, "Bo")]);
        assert!(found[0].score > 0.99);
        assert_eq!(p.names, ["Ana", "", "", ""]);
        assert!(found[0].clear);
        assert!(enroll(&p, 3, &mut fake).is_err(), "0.1 s is not enough to know a voice");
        let file = dir.path().join("voices.json");
        assert!(load(&file).unwrap().is_empty());
        save(&file, &voices).unwrap();
        assert_eq!(load(&file).unwrap(), voices);
    }

    #[test]
    fn voices_remember_their_model_and_old_files_still_open() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("voices.json");
        let print = |size: usize| vec![1_f32; size];
        fs::write(&file, json!({"Ana": print(VOICE_SIZE), "version": print(VOICE_SIZE), "Di": print(192)}).to_string()).unwrap();
        let mut voices = load(&file).unwrap();
        assert_eq!((voices.len(), voices.outdated("Ana"), voices.outdated("Di")), (3, false, true), "an old file doesn't say, so the size decides");
        voices.remove("Di");
        voices.learn("ana".into(), vec![0.5, 0.5]);
        assert_eq!((voices.len(), &voices["Ana"]), (2, &vec![0.5, 0.5]), "the same person");
        save(&file, &voices).unwrap();
        assert_eq!(load(&file).unwrap(), voices);
        let other = fs::read_to_string(&file).unwrap().replace(VOICE_MODEL, "another-model");
        fs::write(&file, other).unwrap();
        let mut voices = load(&file).unwrap();
        assert!(voices.outdated("Ana") && !voices.outdated("version"));
        let p = project(dir.path());
        voices.remove("version");
        // Ana is named in the project. Bo is not, and only another model knew that voice.
        voices.learn("Bo".into(), vec![1., 0.]);
        voices.models.insert("Bo".into(), "another-model".into());
        let e = suggest(&p, &voices, &mut fake, None).unwrap_err().to_string();
        assert!(e.contains("remembered Bo with an earlier speaker model") && e.contains("Learn Again"), "{e}");
        voices.learn("Bo".into(), enroll(&p, 1, &mut fake).unwrap());
        assert_eq!(suggest(&p, &voices, &mut fake, None).unwrap().len(), 1);
        fs::write(&file, r#"{"version":3,"voices":{}}"#).unwrap();
        assert!(load(&file).is_err(), "nothing overwrites a newer file");
    }

    #[test]
    fn only_a_clear_match_is_named_and_the_old_name_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = project(dir.path());
        p.names[1] = "Track 2 · Voice 1".into();
        p.names[2] = "Track 2 · Voice 2".into();
        let at = |degrees: f32| vec![degrees.to_radians().cos(), degrees.to_radians().sin()];
        // Speaker 1 sounds like 45 degrees, speaker 2 like 90.
        let clear = |p: &Project, voices: &[(&str, f32)]| -> Vec<(usize, String, bool)> {
            let voices = Voices { prints: voices.iter().map(|(n, d)| (n.to_string(), at(*d))).collect(), ..Default::default() };
            suggest(p, &voices, &mut fake, None).unwrap().into_iter().map(|m| (m.speaker, m.name, m.clear)).collect()
        };
        assert_eq!(clear(&p, &[("Bo", 45.), ("Cy", 100.)]), [(1, "Bo".into(), true), (2, "Cy".into(), true)]);
        assert_eq!(clear(&p, &[("Bo", 45.), ("Cy", 35.)]), [(1, "Bo".into(), false), (2, "Cy".into(), false)], "two people who sound alike");
        assert_eq!(clear(&p, &[("Bo", 95.)]), [(2, "Bo".into(), true)]);
        assert_eq!(clear(&p, &[("Bo", 95.), ("Ana", 90.)]), [(2, "Bo".into(), false)], "it is more like Ana, who is on another track");
        assert_eq!(clear(&p, &[("Bo", -8.)]), [(1, "Bo".into(), false)], "alike, but not enough");
        p.rows[1].end = 2.;
        assert_eq!(clear(&p, &[("Bo", 45.)])[0], (1, "Bo".into(), false), "too little speech to be sure");

        let found = |speaker, name: &str, clear| Suggestion { speaker, name: name.into(), score: 0.9, clear };
        assert_eq!(note(&mut p, vec![found(1, "Bo", true), found(2, "Cy", false)]), 1);
        assert_eq!(p.names, ["Ana", "Bo", "Track 2 · Voice 2", ""]);
        p.save().unwrap();
        let mut p = Project::load(p.path.as_ref().unwrap()).unwrap();
        let who = |p: &Project, voice| p.recognized_in(voice).map(|r| (r.name.clone(), r.before.clone()));
        assert_eq!(who(&p, 1), Some(("Bo".into(), "Track 2 · Voice 1".into())));
        assert_eq!((who(&p, 0), who(&p, 2).unwrap().0), (None, "Cy".to_string()));
        p.names[1] = "bo".into();
        assert!(who(&p, 1).is_some(), "still the same person");
        p.names[1] = "Bob".into();
        assert_eq!(who(&p, 1), None, "someone knows better");
    }

    #[test]
    fn missing_audio_is_an_error_not_no_match() {
        let dir = tempfile::tempdir().unwrap();
        let p = project(dir.path());
        let voices = Voices::from([("Bo".into(), vec![1., 0.])]);
        fs::remove_file(dir.path().join("track_2.wav")).unwrap();
        assert!(suggest(&p, &voices, &mut fake, None).is_err());
        let stopped: Progress = std::sync::Arc::new(|_, _| anyhow::bail!("Stopped"));
        assert_eq!(suggest(&p, &voices, &mut fake, Some(&stopped)).unwrap_err().to_string(), "Stopped");
    }
}
