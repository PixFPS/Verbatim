//! Puts two versions of one project together that were both made from a third. Changes to
//! different things are both kept. If both changed the same thing, someone has to choose.
use super::names::{Names, VoiceId};
use super::{Project, TranscriptRow, WordTiming};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

/// Times go through text and back, and in VoiceDesk files they are rounded.
fn same_time(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.0011
}

fn same_words(a: &[WordTiming], b: &[WordTiming]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.text == b.text && same_time(a.start, b.start) && same_time(a.end, b.end))
}

fn same_place(a: &TranscriptRow, b: &TranscriptRow) -> bool {
    a.source == b.source && same_time(a.start, b.start) && same_time(a.end, b.end)
}

fn same_text(a: &TranscriptRow, b: &TranscriptRow) -> bool {
    a.text == b.text && same_words(&a.words, &b.words)
}

fn same_row(a: &TranscriptRow, b: &TranscriptRow) -> bool {
    a.speaker == b.speaker && a.needs_review == b.needs_review && same_place(a, b) && same_text(a, b)
}

fn same_duration(a: Option<f64>, b: Option<f64>) -> bool {
    a == b || a.zip(b).is_some_and(|(a, b)| same_time(a, b))
}

fn file_names(p: &Project) -> BTreeMap<&str, Option<&std::ffi::OsStr>> {
    p.audio_sources.iter().map(|(track, file)| (track.as_str(), Path::file_name(file))).collect()
}

/// Whether two versions say the same, however their files are written.
pub(super) fn same_content(a: &Project, b: &Project) -> bool {
    a.title == b.title
        && a.names == b.names
        && a.expected_speakers == b.expected_speakers
        && a.model_name == b.model_name
        && a.language == b.language
        && a.recorded == b.recorded
        && same_duration(a.duration_secs, b.duration_secs)
        && file_names(a) == file_names(b)
        && a.rows.len() == b.rows.len()
        && a.rows.iter().zip(&b.rows).all(|(a, b)| same_row(a, b))
}

/// `None` if both changed it, and differently.
fn pick<T: Clone>(base: &T, mine: &T, theirs: &T, same: impl Fn(&T, &T) -> bool) -> Option<T> {
    if same(mine, theirs) || same(mine, base) {
        Some(theirs.clone())
    } else if same(theirs, base) {
        Some(mine.clone())
    } else {
        None
    }
}

/// What became of the base's lines in a later version.
pub(super) struct Lines {
    /// For each line of the base, where it is now. `None` if it was deleted.
    pub(super) now: Vec<Option<usize>>,
    /// New lines, by the line of the base they come after (counted from 1, 0 is the start).
    added: Vec<Vec<usize>>,
}

impl Lines {
    /// Lines have no number of their own, so they are known by what they say, then by when
    /// they were said.
    pub(super) fn follow(base: &[TranscriptRow], now: &[TranscriptRow]) -> Self {
        let shorter = base.len().min(now.len());
        let head = (0..shorter).take_while(|&i| same_row(&base[i], &now[i])).count();
        let tail = (0..shorter - head).take_while(|&i| same_row(&base[base.len() - 1 - i], &now[now.len() - 1 - i])).count();
        let mut found = vec![None; base.len()];
        let mut used = vec![false; now.len()];
        for i in (0..head).chain(base.len() - tail..base.len()) {
            let at = if i < head { i } else { i + now.len() - base.len() };
            (found[i], used[at]) = (Some(at), true);
        }
        let ms = |t: f64| (t * 1000.0).round() as i64;
        type Key<'a> = (&'a str, i64, i64, usize, &'a str);
        let keys: [fn(&TranscriptRow, i64, i64) -> Key<'_>; 4] = [
            |r, start, end| (&r.source, start, end, r.speaker, &r.text),
            |r, start, end| (&r.source, start, end, 0, &r.text),
            |r, start, end| (&r.source, start, end, 0, ""),
            |r, start, _| (&r.source, start, 0, 0, ""),
        ];
        for key in keys {
            let mut free: HashMap<Key<'_>, VecDeque<usize>> = HashMap::new();
            for (at, row) in now.iter().enumerate().filter(|(at, _)| !used[*at]) {
                free.entry(key(row, ms(row.start), ms(row.end))).or_default().push_back(at);
            }
            if free.is_empty() {
                break;
            }
            for (i, row) in base.iter().enumerate() {
                if found[i].is_none() {
                    if let Some(at) = free.get_mut(&key(row, ms(row.start), ms(row.end))).and_then(VecDeque::pop_front) {
                        (found[i], used[at]) = (Some(at), true);
                    }
                }
            }
        }
        let mut added = vec![Vec::new(); base.len() + 1];
        let origin: HashMap<usize, usize> = found.iter().enumerate().filter_map(|(i, at)| Some(((*at)?, i))).collect();
        let mut after = 0;
        for (at, used) in used.iter().enumerate() {
            match origin.get(&at) {
                Some(i) => after = i + 1,
                None if !used => added[after].push(at),
                None => {}
            }
        }
        Self { now: found, added }
    }
}

/// Who the voices of both versions are in the result.
struct Voices<'a> {
    names: Names,
    from: [&'a BTreeMap<VoiceId, VoiceId>; 2],
    /// Those nobody can say who they are now, numbered after all others.
    lost: Vec<VoiceId>,
}

impl<'a> Voices<'a> {
    /// `None` if both changed the same voice differently.
    fn merge(base: &Project, mine: &'a Project, theirs: &'a Project) -> Option<Self> {
        let name = |p: &Project, id: &VoiceId| p.names.number_of(id).map(|v| p.names[v].clone());
        let mut merged = theirs.names.ids.merged.clone();
        let mut voices = Vec::new();
        for id in &theirs.names.ids.now {
            voices.push((id.clone(), name(theirs, id), name(mine, id)));
        }
        for id in mine.names.ids.now.iter().filter(|id| theirs.names.number_of(id).is_none()) {
            voices.push((id.clone(), None, name(mine, id)));
        }
        let mut names = Vec::new();
        let mut added: Vec<(VoiceId, String)> = Vec::new();
        for (id, theirs, mine) in voices {
            let was = name(base, &id);
            match (was, mine, theirs) {
                (Some(was), Some(mine), Some(theirs)) => names.push((id, pick(&was, &mine, &theirs, |a, b| a == b)?)),
                (None, Some(mine), Some(theirs)) if mine == theirs => names.push((id, mine)),
                (None, Some(_), Some(_)) => return None,
                // Gone on one side. The other must not have named it since.
                (Some(was), Some(left), None) | (Some(was), None, Some(left)) if was == left => {}
                (Some(_), ..) => return None,
                (None, None, Some(name)) => {
                    added.push((id.clone(), name.clone()));
                    names.push((id, name));
                }
                (None, Some(name), None) => {
                    // A voice both added is one person if both gave it the same name.
                    let same = (!name.trim().is_empty()).then(|| added.iter().position(|(_, n)| *n == name)).flatten();
                    match same {
                        Some(at) => { merged.insert(id, added.remove(at).0); }
                        None => names.push((id, name)),
                    }
                }
                (None, None, None) => {}
            }
        }
        for (from, into) in &mine.names.ids.merged {
            merged.entry(from.clone()).or_insert_with(|| into.clone());
        }
        let names = Names::of(names, merged);
        Some(Self { names, from: [&mine.names.ids.merged, &theirs.names.ids.merged], lost: Vec::new() })
    }

    /// The voice this one is or was merged into. `None` if the two versions disagree or don't say.
    fn now(&self, id: &VoiceId, steps: usize) -> Option<usize> {
        if let Some(at) = self.names.number_of(id) {
            return Some(at);
        }
        if steps == 0 {
            return None;
        }
        let into: BTreeSet<&VoiceId> = self.from.iter().filter_map(|merged| merged.get(id)).chain(self.names.ids.merged.get(id)).collect();
        let mut into = into.into_iter().map(|id| self.now(id, steps - 1));
        let first = into.next()??;
        into.all(|other| other == Some(first)).then_some(first)
    }

    /// The same version with the voices numbered as in the result.
    fn renumber(&mut self, p: &Project) -> Project {
        let numbers: Vec<usize> = p.names.ids.now.iter().map(|id| {
            self.now(id, 50).unwrap_or_else(|| {
                let at = self.lost.iter().position(|lost| lost == id).unwrap_or_else(|| { self.lost.push(id.clone()); self.lost.len() - 1 });
                self.names.len() + at
            })
        }).collect();
        let mut p = p.clone();
        for row in &mut p.rows {
            row.speaker = numbers.get(row.speaker).copied().unwrap_or(usize::MAX);
        }
        p
    }
}

/// Whether nothing happened between two versions, also not to a voice that has the same name
/// and number as another before it.
fn same_version(a: &Project, b: &Project) -> bool {
    a.names.ids == b.names.ids && same_content(a, b)
}

/// Both versions in one, or `None` if both changed the same thing differently.
pub(super) fn merge(base: &Project, mine: &Project, theirs: &Project) -> Option<Project> {
    if same_version(base, mine) || same_content(mine, theirs) {
        return Some(with_content(mine, theirs.clone()));
    }
    if same_version(base, theirs) {
        return Some(mine.clone());
    }
    let mut voices = Voices::merge(base, mine, theirs)?;
    let [base, mine, theirs] = [base, mine, theirs].map(|p| voices.renumber(p));
    let (base, theirs) = (&base, &theirs);
    let (my_lines, their_lines) = (Lines::follow(&base.rows, &mine.rows), Lines::follow(&base.rows, &theirs.rows));
    let mut out = with_content(&mine, theirs.clone());
    out.rows = rows(base, (&mine, &my_lines), (theirs, &their_lines))?;
    out.names = voices.names;
    // Someone gave this line to a voice that is gone, and nobody can say who has it now.
    if out.rows.iter().any(|row| row.speaker >= out.names.len()) {
        return None;
    }
    out.title = pick(&base.title, &mine.title, &theirs.title, |a, b| a == b)?;
    out.model_name = pick(&base.model_name, &mine.model_name, &theirs.model_name, |a, b| a == b)?;
    out.language = pick(&base.language, &mine.language, &theirs.language, |a, b| a == b)?;
    out.recorded = pick(&base.recorded, &mine.recorded, &theirs.recorded, |a, b| a == b)?;
    out.duration_secs = pick(&base.duration_secs, &mine.duration_secs, &theirs.duration_secs, |a, b| same_duration(*a, *b))?;
    // Only a hint for the next regrouping.
    out.expected_speakers = pick(&base.expected_speakers, &mine.expected_speakers, &theirs.expected_speakers, |a, b| a == b)
        .unwrap_or(0).max(out.names.len());
    let name = |p: &PathBuf| p.file_name().map(ToOwned::to_owned);
    let tracks: HashSet<&String> = mine.audio_sources.keys().chain(theirs.audio_sources.keys()).collect();
    out.audio_sources = tracks.into_iter().map(|track| {
        let of = |p: &Project| p.audio_sources.get(track).cloned();
        let file = pick(&of(base), &of(&mine), &of(theirs), |a, b| a.as_ref().map(name) == b.as_ref().map(name))?;
        Some(file.map(|file| (track.clone(), file)))
    }).collect::<Option<Vec<_>>>()?.into_iter().flatten().collect();
    Some(out)
}

/// This copy of a project with what another version of it says.
pub(super) fn with_content(this: &Project, content: Project) -> Project {
    Project {
        path: this.path.clone(),
        is_vdesk_format: this.is_vdesk_format,
        known: this.known.clone(),
        other_version: this.other_version.clone(),
        kept_version: this.kept_version.clone(),
        replaced: this.replaced.clone(),
        ..content
    }
}

fn rows(base: &Project, (mine, my_lines): (&Project, &Lines), (theirs, their_lines): (&Project, &Lines)) -> Option<Vec<TranscriptRow>> {
    let mut out = Vec::with_capacity(mine.rows.len().max(theirs.rows.len()));
    // Joining lines makes one longer and deletes the rest. Only then can deleting a line and
    // deleting it too mean two different things.
    let joined = |p: &Project, lines: &Lines| base.rows.iter().zip(&lines.now).any(|(row, at)| at.is_some_and(|at| !same_place(row, &p.rows[at])));
    let either_joined = joined(mine, my_lines) || joined(theirs, their_lines);
    // New lines since the last one that is still there. A deleted line between them doesn't
    // keep them apart.
    let (mut new, mut more) = (Vec::new(), Vec::new());
    let add = |new: &mut Vec<_>, more: &mut Vec<_>, after: usize| {
        new.extend(their_lines.added[after].iter().map(|&at| &theirs.rows[at]));
        more.extend(my_lines.added[after].iter().map(|&at| &mine.rows[at]));
    };
    add(&mut new, &mut more, 0);
    for (i, was) in base.rows.iter().enumerate() {
        match (my_lines.now[i].map(|at| &mine.rows[at]), their_lines.now[i].map(|at| &theirs.rows[at])) {
            (None, None) if either_joined => return None,
            (None, None) => {}
            (Some(left), None) | (None, Some(left)) => {
                if !same_row(was, left) {
                    return None;
                }
            }
            (Some(m), Some(t)) => {
                by_time(&mut out, &mut new, &mut more);
                out.push(row(was, m, t)?);
            }
        }
        add(&mut new, &mut more, i + 1);
    }
    by_time(&mut out, &mut new, &mut more);
    Some(out)
}

/// Lines that both versions have added at one place, in the order they were said. Those of one
/// version stay in its order. A line that both have is there once.
fn by_time(out: &mut Vec<TranscriptRow>, theirs: &mut Vec<&TranscriptRow>, mine: &mut Vec<&TranscriptRow>) {
    mine.retain(|row| !theirs.iter().any(|t| same_row(t, row)));
    let mut mine = mine.drain(..).peekable();
    for row in theirs.drain(..) {
        while let Some(earlier) = mine.next_if(|m| m.start < row.start) {
            out.push(earlier.clone());
        }
        out.push(row.clone());
    }
    out.extend(mine.cloned());
}

fn row(was: &TranscriptRow, mine: &TranscriptRow, theirs: &TranscriptRow) -> Option<TranscriptRow> {
    if same_row(mine, theirs) || same_row(was, mine) {
        return Some(theirs.clone());
    }
    if same_row(was, theirs) {
        return Some(mine.clone());
    }
    // Other words belong to it now, so what the other side did may not fit any more.
    if !same_place(was, mine) || !same_place(was, theirs) {
        return None;
    }
    let text = pick(&was, &mine, &theirs, |a, b| same_text(a, b))?;
    Some(TranscriptRow {
        text: text.text.clone(),
        words: text.words.clone(),
        speaker: pick(&was.speaker, &mine.speaker, &theirs.speaker, |a, b| a == b)?,
        needs_review: pick(&was.needs_review, &mine.needs_review, &theirs.needs_review, |a, b| a == b)?,
        ..theirs.clone()
    })
}

/// Everything someone could miss in a version: its title, its names and who said what.
pub(super) fn said(p: &Project) -> HashSet<String> {
    let rows = p.rows.iter().map(|r| format!("{:.2} {} {}: {}", r.start, r.source, p.speaker_label(r.speaker), r.text));
    let names = p.names.iter().filter(|n| !n.trim().is_empty()).map(|n| format!("name {n}"));
    rows.chain(names).chain([format!("title {}", p.title)]).collect()
}

/// Where the lines and voices of the editor are after a save took over someone else's changes.
pub(crate) struct Followed {
    /// For each line, where it is now and whether it is still the same.
    pub(crate) rows: Vec<Option<(usize, bool)>>,
    /// For each voice, which it is now. `None` if all kept their numbers.
    pub(crate) voices: Option<Vec<Option<usize>>>,
}

/// For each of these lines, where it is now.
pub(crate) fn lines_now(before: &[TranscriptRow], now: &[TranscriptRow]) -> Vec<Option<usize>> {
    Lines::follow(before, now).now
}

pub(crate) fn followed(rows: Vec<TranscriptRow>, names: &Names, now: &Project) -> Followed {
    let went: Vec<Option<usize>> = names.ids.now.iter().map(|id| now.names.now(id)).collect();
    let mut before = Project { rows, ..Project::new_empty(String::new()) };
    for row in &mut before.rows {
        row.speaker = went.get(row.speaker).copied().flatten().unwrap_or(usize::MAX);
    }
    let voices = went.iter().enumerate().any(|(was, now)| *now != Some(was)).then_some(went);
    let lines = Lines::follow(&before.rows, &now.rows);
    let rows = before.rows.iter().zip(&lines.now).map(|(row, at)| at.map(|at| (at, same_row(row, &now.rows[at])))).collect();
    Followed { rows, voices }
}
