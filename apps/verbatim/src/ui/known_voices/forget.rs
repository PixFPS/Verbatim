//! Forgetting a voice for good. The app keeps voiceprints of everyone in a recording beside
//! it, in `diarize_cache.json`, to regroup the voices quickly. They can be told apart from
//! the recording at any time, so the file can go: the next regrouping only takes longer.
//!
//! A voice is only called forgotten once everything was looked at. What is in use or out of
//! reach is [`Left`], and Known Voices tries it again until it is done, also after a restart.
//! For that [`FILE`] has the places, but neither the name nor the voiceprint. They are noted before
//! anything else is done, so nothing stays behind if the app ends in the middle of it.
//!
//! All apps with the same list of voices forget someone together. Where the projects of each are
//! is in [`places`], also of an app that isn't running.
use super::places::{self, Known};
use crate::own_file::{self, Found, save_ours};
use crate::search::DEEPEST;
use crate::safe_file::{gone, insist_shortly};
use anyhow::Result;
use serde::Deserialize;
use speech_core::diarize::DiarizeCache;
use std::{collections::HashMap, fs, path::{Path, PathBuf}};

const FILE: &str = "forgetting.json";
const CACHE: &str = "diarize_cache.json";

/// A file with voiceprints that couldn't be deleted, or a folder that couldn't be listed and how
/// deep it is below the one that is searched.
pub(super) type Left = Vec<(PathBuf, usize)>;

pub(super) struct Voice {
    pub(super) name: String,
    pub(super) print: Vec<f32>,
    /// Which speaker model made it, if that is known.
    pub(super) model: Option<String>,
}

/// Where to look for a voice: right under some folders, anywhere in others.
pub(super) fn in_all(places: &places::Places) -> Left {
    let near = places.projects.iter().map(|root| (root.clone(), DEEPEST - 1));
    near.chain(places.whole.iter().map(|root| (root.clone(), 0))).collect()
}
/// Everywhere, for [`clear`].
pub(super) fn everywhere(known: &Known) -> Left {
    let mut all = in_all(&known.now);
    // The app this folder belongs to may be an older one that notes nothing.
    all.push((known.dir.join("projects"), DEEPEST - 1));
    // What each app noted is read when it is needed.
    all.push((places::folder(&known.dir), 0));
    if !known.complete {
        // Which folders this app has besides is found out later.
        all.push((known.note(), 0));
    }
    all
}

/// Deletes the voiceprint files of all projects in which this person was named, or a voice like
/// theirs was heard. Where that can't be told, the file goes too. Without a `voice`, all of
/// them go: these are the places left from before a restart.
pub(super) fn clear(places: Left, known: &Known, voice: Option<&Voice>) -> Left {
    let mut left = Left::new();
    let mut todo = Left::new();
    let folder = places::folder(&known.dir);
    for (place, depth) in places {
        let notes = if place == folder {
            let Ok(notes) = places::notes(&folder) else {
                left.push((place, depth));
                continue;
            };
            notes
        } else if place.parent() == Some(&folder) {
            if place == known.note() {
                if !known.complete {
                    left.push((place, depth));
                    continue;
                }
                todo.extend(in_all(&known.now));
            }
            vec![place]
        } else {
            todo.push((place, depth));
            continue;
        };
        for note in notes {
            match own_file::look::<places::Places>(&note) {
                Found::Here(places) => todo.extend(in_all(&places)),
                Found::Missing => {}
                // Its app writes it again.
                Found::Damaged(_) | Found::Busy(_) => left.push((note, 0)),
            }
        }
    }
    let mut seen = HashMap::new();
    while let Some((place, depth)) = todo.pop() {
        // Seen from closer to the top, there is more below it.
        let before = seen.entry(places::key(&place)).or_insert(usize::MAX);
        if *before <= depth {
            continue;
        }
        *before = depth;
        if ends(&place, &[CACHE]) {
            // It was to be deleted already.
            if gone(insist_shortly(|| fs::remove_file(&place))).is_err() {
                left.push((place, depth));
            }
            continue;
        }
        let listed: std::io::Result<Vec<_>> = fs::read_dir(&place).and_then(|all| all.map(|e| e.and_then(|e| Ok((e.path(), e.file_type()?)))).collect());
        let Ok(listed) = listed else {
            if !own_file::is_missing(&place) {
                left.push((place, depth));
            }
            continue;
        };
        if depth < DEEPEST {
            todo.extend(listed.iter().filter(|(_, kind)| kind.is_dir()).map(|(path, _)| (path.clone(), depth + 1)));
        }
        let files = |ending: &'static [&str]| listed.iter().map(|(path, _)| path).filter(move |path| ends(path, ending));
        if files(&[CACHE]).next().is_none() {
            continue;
        }
        let here = voice.is_none_or(|v| files(&[".verbatim.json", ".vdesk", ".previous"]).any(|f| may_name(f, &v.name)));
        for cache in files(&[CACHE]) {
            if (here || voice.is_some_and(|v| sounds_like(cache, v))) && gone(insist_shortly(|| fs::remove_file(cache))).is_err() {
                left.push((cache.clone(), depth));
            }
        }
    }
    left
}

fn ends(path: &Path, endings: &[&str]) -> bool {
    let name = path.to_string_lossy().to_lowercase();
    endings.iter().any(|end| name.ends_with(end))
}

/// What is left of each person who was forgotten, by an id that says nothing about them.
type Notes = Vec<(String, Left)>;

/// The places left when the app was closed.
pub(super) fn left_before(data_dir: &Path) -> Found<Notes> {
    own_file::glance(&data_dir.join(FILE))
}
/// Notes where something of someone may be left, before it is looked for.
pub(super) fn note(data_dir: &Path, id: &str, places: &Left) -> Result<()> {
    edit(data_dir, |notes| notes.push((id.into(), places.clone())))
}
/// Notes that only this is left, or nothing. Not if nobody wants to look for it any more.
pub(super) fn shorten(data_dir: &Path, id: &str, places: &Left) -> Result<()> {
    edit(data_dir, |notes| {
        notes.iter_mut().filter(|n| n.0 == id).for_each(|n| n.1.clone_from(places));
        notes.retain(|n| !n.1.is_empty());
    })
}
/// Other copies of the app and other apps have their own notes in there.
fn edit(data_dir: &Path, change: impl FnOnce(&mut Notes)) -> Result<()> {
    let file = data_dir.join(FILE);
    let _held = crate::project::Lock::take(&file)?;
    let was = match own_file::look::<Notes>(&file) {
        Found::Damaged(_) => None,
        other => other.known()?,
    };
    let mut next = was.clone().unwrap_or_default();
    change(&mut next);
    if next.is_empty() {
        gone(insist_shortly(|| fs::remove_file(&file)))?;
    } else if was.as_ref() != Some(&next) {
        save_ours(&file, &next)?;
    }
    Ok(())
}

/// Whether this person is named in the project, or nobody can tell.
fn may_name(project: &Path, name: &str) -> bool {
    #[derive(Deserialize)]
    struct Names {
        #[serde(default)]
        names: Vec<String>,
    }
    match own_file::look::<Names>(project) {
        Found::Here(p) => p.names.iter().any(|n| crate::voices::same_name(n, name)),
        Found::Missing => false,
        Found::Damaged(_) | Found::Busy(_) => true,
    }
}

/// Whether this person may be heard in there, or nobody can tell.
fn sounds_like(cache: &Path, voice: &Voice) -> bool {
    let print = &voice.print;
    // One that can't be read is of no use to anyone, and may still hold the voice.
    let Some(cache) = DiarizeCache::load(cache) else { return true };
    let length = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
    // The oldest voices don't say which model it was. For them the length has to do.
    if voice.model.as_ref().is_some_and(|model| *model != cache.model) {
        return true;
    }
    cache.embeddings.iter().any(|e| {
        let alike = e.iter().zip(print).map(|(a, b)| a * b).sum::<f32>() / (length(e) * length(print)).max(f32::EPSILON);
        e.len() != print.len() || alike.is_nan() || alike >= crate::voices::MATCH
    })
}

/// Both steps at once, for tests.
#[cfg(test)]
pub(super) fn caches(roots: &[PathBuf], name: &str, print: &[f32]) -> Result<()> {
    let places = in_all(&places::Places { projects: roots.into(), whole: vec![] });
    let left = clear(places, &Known::default(), Some(&Voice { name: name.into(), print: print.into(), model: None }));
    anyhow::ensure!(left.is_empty(), "left: {left:?}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::own_file::save;
    use serde_json::json;

    #[test]
    fn only_files_that_may_hold_the_voice_go() {
        let dir = tempfile::tempdir().unwrap();
        let cache = |voice: [f32; 2]| json!({"num_chunks":1,"num_frames":1,"num_local_speakers":1,"window_size":1,"window_shift":1,
            "receptive_field_size":1,"receptive_field_shift":1,"sample_rate":16000,"audio_len":1,"has_last_chunk":false,
            "labels_flat":[1],"speakers_per_frame":[1],"chunk_speaker_pairs":[[0,0]],"embeddings":[voice]}).to_string();
        let mut paths = vec![];
        for (folder, names, voice, file) in [
            ("named", json!(["CY", "Ana"]), [0., 1.], "diarize_cache.json"),
            ("heard", json!(["", ""]), [2., 0.2], "track_1.diarize_cache.json"),
            ("other", json!(["Ana"]), [0., 1.], "diarize_cache.json"),
        ] {
            let folder = dir.path().join(folder);
            fs::create_dir(&folder).unwrap();
            save(&folder.join("call.verbatim.json"), &json!({"title":"t","names":names,"rows":[]})).unwrap();
            fs::write(folder.join("audio.wav"), "x").unwrap();
            fs::write(folder.join(file), cache(voice)).unwrap();
            assert!(DiarizeCache::load(&folder.join(file)).is_some());
            paths.push(folder.join(file));
        }
        caches(&[dir.path().into(), dir.path().join("missing")], "Cy", &[1., 0.]).unwrap();
        assert_eq!(paths.iter().map(|p| p.exists()).collect::<Vec<_>>(), [false, false, true]);
        assert!(["named", "heard"].iter().all(|f| dir.path().join(f).join("audio.wav").exists()));
    }
}
