//! The voices of a project: their names, and which voice is which. Lines refer to a voice by
//! its number, but the number changes when another voice is merged. So each voice also has an
//! id that stays, whatever happens to its name and number, and that no other voice ever gets.
use super::merge::Lines;
use super::Project;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut};

pub type VoiceId = String;

/// Of a voice from a file without ids. Every copy that opens the same file gets the same ones,
/// and any other file gives others, as nobody can tell what happened to its voices in between.
const GUESSED: char = 'd';

pub(super) fn is_guessed(id: &str) -> bool {
    id.starts_with(GUESSED)
}

fn new_id() -> VoiceId {
    format!("v{:016x}", uuid::Uuid::new_v4().as_u64_pair().0)
}

/// Whether the file these were read from said who its voices are. Ids of another file count:
/// they were saved since.
pub(super) fn has_ids(names: &Names) -> bool {
    names.said
}

/// Whether a file with these fields says no more about its voices than one without them.
pub(super) fn all_guessed(project: &Value) -> bool {
    let guessed = |v: &Value| v.as_str().is_some_and(is_guessed);
    project.get("voices").and_then(Value::as_array).is_some_and(|ids| ids.iter().all(guessed))
        && project.get("merged_voices").and_then(Value::as_object).is_none_or(serde_json::Map::is_empty)
}

/// One voice, taken out of the list to be put back later.
#[derive(Debug, Clone, PartialEq)]
pub struct Voice {
    pub name: String,
    id: VoiceId,
}

/// Which voices there are, by number, and where those went that were merged into another.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Ids {
    pub(super) now: Vec<VoiceId>,
    pub(super) merged: BTreeMap<VoiceId, VoiceId>,
}

impl Ids {
    /// Gives voices the ids they have in another copy.
    pub(super) fn rename(&mut self, to: &BTreeMap<VoiceId, VoiceId>) {
        let new = |id: &VoiceId| to.get(id).unwrap_or(id).clone();
        self.now = self.now.iter().map(new).collect();
        self.merged = self.merged.iter().map(|(from, into)| (new(from), new(into))).collect();
        self.tidy();
    }

    /// A voice that is there was not merged.
    fn tidy(&mut self) {
        for id in &self.now {
            self.merged.remove(id);
        }
    }
}

/// The names of all voices, by number. A list of names that can only be changed in ways that
/// say what happens to each voice.
#[derive(Clone, Default)]
pub struct Names {
    names: Vec<String>,
    pub(super) ids: Ids,
    /// The file they were read from had the ids.
    said: bool,
}

impl Names {
    pub fn push(&mut self, name: String) {
        self.names.push(name);
        self.ids.now.push(new_id());
    }

    /// What stays the same for a voice, whatever its number and name become.
    pub fn id(&self, at: usize) -> Option<&str> {
        self.ids.now.get(at).map(String::as_str)
    }

    /// Without saying where its lines go. See [`merge`](Self::merge).
    pub fn remove(&mut self, at: usize) -> String {
        self.take(at).name
    }

    pub fn pop(&mut self) -> Option<String> {
        (!self.is_empty()).then(|| self.remove(self.len() - 1))
    }

    pub fn take(&mut self, at: usize) -> Voice {
        Voice { name: self.names.remove(at), id: self.ids.now.remove(at) }
    }

    /// Removes voice `from`, whose lines all go to voice `into`.
    pub fn merge(&mut self, from: usize, into: usize) -> Voice {
        let target = self.ids.now[into].clone();
        let voice = self.take(from);
        self.ids.merged.insert(voice.id.clone(), target);
        voice
    }

    /// A new voice.
    pub fn insert(&mut self, at: usize, name: String) {
        self.put_back(at, Voice { name, id: new_id() });
    }

    /// The voice is there again, for example after Undo.
    pub fn put_back(&mut self, at: usize, voice: Voice) {
        self.ids.merged.remove(&voice.id);
        self.names.insert(at, voice.name);
        self.ids.now.insert(at, voice.id);
    }

    pub fn resize(&mut self, len: usize, name: String) {
        while self.len() > len {
            self.pop();
        }
        while self.len() < len {
            self.push(name.clone());
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn append(&mut self, other: &mut Self) {
        self.names.append(&mut other.names);
        self.ids.now.append(&mut other.ids.now);
        self.ids.merged.append(&mut other.ids.merged);
    }

    pub(crate) fn voices(&self) -> Vec<Voice> {
        self.names.iter().zip(&self.ids.now).map(|(name, id)| Voice { name: name.clone(), id: id.clone() }).collect()
    }

    /// The same list with other voices in it.
    pub(crate) fn with(&self, voices: Vec<Voice>) -> Self {
        let mut new = Self { ids: Ids { now: vec![], merged: self.ids.merged.clone() }, ..Self::default() };
        for voice in voices {
            new.names.push(voice.name);
            new.ids.now.push(voice.id);
        }
        new.ids.tidy();
        new
    }

    /// After a regrouping: `people` says for each voice which it was in the list `before`.
    pub(crate) fn stay(&mut self, people: &[Option<usize>], before: &Self) {
        for (at, person) in people.iter().enumerate() {
            if let Some(id) = person.and_then(|p| before.ids.now.get(p)) {
                if people.iter().filter(|p| *p == person).count() == 1 && at < self.len() {
                    self.ids.now[at].clone_from(id);
                }
            }
        }
    }

    pub(super) fn of(voices: Vec<(VoiceId, String)>, merged: BTreeMap<VoiceId, VoiceId>) -> Self {
        let (now, names) = voices.into_iter().unzip();
        let mut ids = Ids { now, merged };
        ids.tidy();
        Self { names, ids, said: false }
    }

    /// Every id there ever was, and the number that voice has now. One that was merged has the
    /// number of the voice it is part of.
    pub fn all_ids(&self) -> impl Iterator<Item = (&str, usize)> {
        self.ids.now.iter().chain(self.ids.merged.keys()).filter_map(|id| Some((id.as_str(), self.now(id)?)))
    }

    pub(super) fn number_of(&self, id: &str) -> Option<usize> {
        self.ids.now.iter().position(|i| i == id)
    }

    /// The number of this voice, or of the one it was merged into.
    pub(super) fn now(&self, id: &str) -> Option<usize> {
        let mut id = id;
        for _ in 0..=self.ids.merged.len() {
            if let Some(at) = self.number_of(id) {
                return Some(at);
            }
            id = self.ids.merged.get(id)?;
        }
        None
    }

    /// Gives the voices the ids from the file, or some that belong to this very file.
    pub(super) fn set_ids(&mut self, voices: Option<Value>, merged: Option<Value>, file: &[u8]) {
        let now: Option<Vec<VoiceId>> = voices.and_then(|v| serde_json::from_value(v).ok());
        // Voices that never got a name can be missing in the file, at the end of both lists.
        let now = now.filter(|ids| ids.len() <= self.len() && ids.iter().all(|id| !id.is_empty()) && ids.iter().collect::<BTreeSet<_>>().len() == ids.len());
        self.said = now.is_some();
        let of_file = super::hash(file);
        let guess = |n: usize| format!("{GUESSED}{of_file:016x}.{n}");
        let merged = merged.filter(|_| self.said).and_then(|v| serde_json::from_value(v).ok());
        let known = now.unwrap_or_default();
        let missing = (known.len()..self.len()).map(guess);
        self.ids = Ids { now: known.iter().cloned().chain(missing).collect(), merged: merged.unwrap_or_default() };
        self.ids.tidy();
    }

    /// The fields for the file. Versions that don't know them leave them out when they save.
    pub(super) fn write_ids(&self) -> [(&'static str, Value); 2] {
        [("voices", serde_json::json!(self.ids.now)), ("merged_voices", serde_json::json!(self.ids.merged))]
    }
}

impl Deref for Names {
    type Target = [String];
    fn deref(&self) -> &[String] {
        &self.names
    }
}

impl DerefMut for Names {
    fn deref_mut(&mut self) -> &mut [String] {
        &mut self.names
    }
}

impl From<Vec<String>> for Names {
    fn from(names: Vec<String>) -> Self {
        let now = names.iter().map(|_| new_id()).collect();
        Self { names, ids: Ids { now, merged: BTreeMap::new() }, said: false }
    }
}

impl<const N: usize> From<[String; N]> for Names {
    fn from(names: [String; N]) -> Self {
        Vec::from(names).into()
    }
}

impl FromIterator<String> for Names {
    fn from_iter<T: IntoIterator<Item = String>>(names: T) -> Self {
        Vec::from_iter(names).into()
    }
}

impl<'a> IntoIterator for &'a Names {
    type Item = &'a String;
    type IntoIter = std::slice::Iter<'a, String>;
    fn into_iter(self) -> Self::IntoIter {
        self.names.iter()
    }
}

impl<'a> IntoIterator for &'a mut Names {
    type Item = &'a mut String;
    type IntoIter = std::slice::IterMut<'a, String>;
    fn into_iter(self) -> Self::IntoIter {
        self.names.iter_mut()
    }
}

/// Whether the same names are there, whoever has them.
impl<T: ?Sized> PartialEq<T> for Names
where
    Vec<String>: PartialEq<T>,
{
    fn eq(&self, other: &T) -> bool {
        self.names == *other
    }
}

impl PartialEq<Names> for Vec<String> {
    fn eq(&self, other: &Names) -> bool {
        *self == other.names
    }
}

impl std::fmt::Debug for Names {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.names.fmt(f)
    }
}

impl Serialize for Names {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        self.names.serialize(to)
    }
}

impl<'de> Deserialize<'de> for Names {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        Vec::deserialize(from).map(Self::from)
    }
}

/// Finds out which voices of `theirs` are those of the versions this copy knows, where the
/// file doesn't say so: `base`, `last` and `mine`. All get the same ids for them. Returns the
/// ids that changed in what this copy knows, or `None` when it can't be told and it matters.
pub(super) fn recognize(theirs: &mut Project, had_ids: bool, known: [&mut Project; 3]) -> Option<BTreeMap<VoiceId, VoiceId>> {
    let familiar: BTreeSet<&VoiceId> = known.iter().flat_map(|p| p.names.ids.now.iter().chain(p.names.ids.merged.keys())).collect();
    let strangers: Vec<usize> = (0..theirs.names.len()).filter(|&v| !familiar.contains(&theirs.names.ids.now[v])).collect();
    let missing = |p: &Project| -> Vec<usize> {
        let there = &theirs.names.ids;
        (0..p.names.len()).filter(|&v| !there.now.contains(&p.names.ids.now[v]) && !there.merged.contains_key(&p.names.ids.now[v])).collect()
    };
    let mut found: BTreeMap<usize, Option<VoiceId>> = BTreeMap::new();
    for p in &known {
        for (ours, stranger) in same_voices(p, &missing(p), theirs, &strangers) {
            let id = &p.names.ids.now[ours];
            if is_guessed(id) || is_guessed(&theirs.names.ids.now[stranger]) {
                let is = found.entry(stranger).or_insert_with(|| Some(id.clone()));
                is.take_if(|is| is != id);
            }
        }
    }
    let taken: Vec<VoiceId> = found.values().flatten().cloned().collect();
    let sure = found.into_iter().filter_map(|(stranger, id)| Some((stranger, id?))).filter(|(_, id)| taken.iter().filter(|t| *t == id).count() == 1);
    let (mut ours, mut left) = (BTreeMap::new(), strangers);
    for (stranger, id) in sure {
        left.retain(|&s| s != stranger);
        let theirs_id = &mut theirs.names.ids.now[stranger];
        if had_ids && (is_guessed(&id) || !is_guessed(theirs_id)) {
            ours.insert(id, theirs_id.clone());
        } else {
            let to = BTreeMap::from([(theirs_id.clone(), id)]);
            theirs.names.ids.rename(&to);
        }
    }
    let [base, last, mine] = known;
    if !had_ids {
        theirs.names.ids.merged.clone_from(&last.names.ids.merged);
        theirs.names.ids.tidy();
    }
    for p in [&mut *base, &mut *last, &mut *mine] {
        p.names.ids.rename(&ours);
    }
    // Someone new, or someone this copy knows, under another name? It only doesn't matter if
    // nothing else happened to the voice that is missing.
    let there = &theirs.names.ids;
    let guess = |id: &VoiceId| left.iter().any(|&s| is_guessed(id) || is_guessed(&there.now[s]));
    let unclear = [&*base, last, mine].into_iter().flat_map(|p| &p.names.ids.now)
        .filter(|id| !there.now.contains(id) && !there.merged.contains_key(*id) && guess(id))
        .any(|id| {
            let name = |p: &Project| p.names.number_of(id).map(|v| p.names[v].clone());
            name(base).is_none() || name(base) != name(mine)
        });
    (!unclear).then_some(ours)
}

/// Pairs of voices that surely are the same: only they have that name, or it has the same
/// name and most of the same lines.
fn same_voices(a: &Project, of_a: &[usize], b: &Project, of_b: &[usize]) -> Vec<(usize, usize)> {
    if of_a.is_empty() || of_b.is_empty() {
        return vec![];
    }
    let only = |p: &Project, name: &str| !name.trim().is_empty() && p.names.iter().filter(|n| *n == name).count() == 1;
    let same_list = a.names[..] == b.names[..];
    let mut lines = None;
    let mut pairs = vec![];
    for &v in of_a {
        let name = &a.names[v];
        if only(a, name) && only(b, name) {
            pairs.extend(of_b.iter().find(|&&w| b.names[w] == *name).map(|&w| (v, w)));
            continue;
        }
        let lines = lines.get_or_insert_with(|| Lines::follow(&a.rows, &b.rows));
        let now: Vec<usize> = a.rows.iter().zip(&lines.now).filter(|(row, _)| row.speaker == v).filter_map(|(_, at)| Some(b.rows[(*at)?].speaker)).collect();
        let most = of_b.iter().find(|&&w| b.names[w] == *name && now.iter().filter(|&&n| n == w).count() * 2 > now.len());
        match most {
            Some(&w) => pairs.push((v, w)),
            None if now.is_empty() && same_list && of_b.contains(&v) => pairs.push((v, v)),
            None => {}
        }
    }
    let counts = |w: usize| pairs.iter().filter(|p| p.1 == w).count();
    pairs.iter().copied().filter(|p| counts(p.1) == 1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::TranscriptRow;
    use std::fs;
    use std::path::Path;

    fn names(p: &Project) -> Vec<&str> {
        p.names.iter().map(String::as_str).collect()
    }

    fn saved(path: &Path) -> Project {
        let mut p = Project::new_empty("call".into());
        p.names = ["Ann", "Bo", "Cy"].map(String::from).into();
        p.rows = (0..6).map(|i| TranscriptRow { start: i as f64, end: i as f64 + 0.5, text: format!("line {i}"), speaker: i % 3, source: "audio".into(), needs_review: false, words: vec![] }).collect();
        p.save_to(path).unwrap();
        Project::load(path).unwrap()
    }

    #[test]
    fn ids_stay_through_names_numbers_and_saving() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("call.verbatim.json");
        let mut p = saved(&path);
        let ids = p.names.ids.now.clone();
        assert_eq!(Project::load(&path).unwrap().names.ids.now, ids);
        p.names[2] = "Someone".into();
        let gone = p.names.merge(0, 2);
        let rows = p.rows.clone();
        p.rows.iter_mut().for_each(|r| r.speaker = if r.speaker == 1 { 0 } else { 1 });
        assert_eq!((&p.names.ids.now[..], p.names.now(&ids[0])), (&ids[1..], Some(1)), "her lines are now Someone's");
        p.save().unwrap();
        let again = Project::load(&path).unwrap();
        assert_eq!((names(&again), again.names.now(&ids[0])), (vec!["Bo", "Someone"], Some(1)));
        p.rows = rows;
        p.names.put_back(0, gone);
        assert_eq!((&p.names.ids.now, p.names.now(&ids[0])), (&ids, Some(0)), "Undo");
        assert!(p.names.ids.merged.is_empty());
    }

    /// As every version up to 0.1.16 writes and reads it.
    #[test]
    fn files_without_ids_open_and_give_every_copy_the_same_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("call.verbatim.json");
        let p = saved(&path);
        fs::write(&path, serde_json::to_string_pretty(&p).unwrap()).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("\"voices\""));
        let (one, two) = (Project::load(&path).unwrap(), Project::load(&path).unwrap());
        assert!(one.names.ids == two.names.ids && one.names.ids.now.iter().all(|id| is_guessed(id)));
        // The names are still the plain list that older versions read.
        let json: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["names"], serde_json::json!(["Ann", "Bo", "Cy"]));
    }

    #[test]
    fn a_voice_without_a_name_does_not_cost_the_others_their_ids() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("call.verbatim.json");
        let mut p = saved(&path);
        let ids = p.names.ids.now.clone();
        // Someone else was heard, and nobody named them.
        p.rows[5].speaker = 3;
        p.save().unwrap();
        let (one, two) = (Project::load(&path).unwrap(), Project::load(&path).unwrap());
        assert_eq!((one.names.len(), &one.names.ids.now[..3]), (4, &ids[..]));
        assert!(one.names.ids == two.names.ids);
    }

    #[test]
    fn ids_that_make_no_sense_are_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("call.verbatim.json");
        saved(&path);
        let good: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for bad in [serde_json::json!(["a", "b", "c", "d"]), serde_json::json!(["a", "a", "b"]), serde_json::json!(["", "a", "b"]), serde_json::json!([1, 2, 3]), serde_json::json!("a")] {
            let mut file = good.clone();
            file["voices"] = bad;
            // A circle, which must not hold anything up.
            file["merged_voices"] = serde_json::json!({"x": "y", "y": "x"});
            fs::write(&path, file.to_string()).unwrap();
            let p = Project::load(&path).unwrap();
            assert!(p.names.ids.now.iter().all(|id| is_guessed(id)) && p.names.now("x").is_none());
        }
        let mut circle = good;
        circle["merged_voices"] = serde_json::json!({"x": "y", "y": "x"});
        fs::write(&path, circle.to_string()).unwrap();
        assert_eq!(Project::load(&path).unwrap().names.now("x"), None);
    }
}
