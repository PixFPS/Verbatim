//! When each person speaks, for anything that measures time.
use super::{valid_source_name, Project, TranscriptRow};
use speech_core::diarize::SpeakerSpan;
use std::collections::{BTreeMap, BTreeSet};

/// Pauses up to this long, in seconds, belong to the speech around them.
const PAUSE: f64 = 0.5;

#[derive(Debug, Clone, PartialEq)]
pub struct Speech {
    /// The track, as in [`TranscriptRow::source`].
    pub source: String,
    /// Index into [`Project::names`].
    pub speaker: usize,
    pub start: f64,
    pub end: f64,
}

/// A stretch of one voice, and which voice of the speaker model it came from.
struct Piece {
    speaker: usize,
    voice: Option<usize>,
    start: f64,
    end: f64,
}

impl Project {
    /// Saves the voices of a regrouping that was accepted, for [`speech`](Self::speech) and
    /// the next regrouping.
    pub(crate) fn save_voices(&mut self) -> anyhow::Result<()> {
        std::mem::take(&mut self.voice_files).iter().try_for_each(|file| file.write())
    }

    /// When each person speaks, track by track in time order. On tracks split into voices
    /// this is what the speaker model heard, so it has people talking at once, which lines
    /// can't show. It follows corrections: renamed, merged and reassigned lines count for
    /// their new speaker. On other tracks it is the time of the words, or of the whole line
    /// when that has none. Voices without a single line are left out.
    pub fn speech(&self) -> Vec<Speech> {
        let mut tracks: BTreeMap<&str, Vec<&TranscriptRow>> = BTreeMap::new();
        for row in &self.rows {
            tracks.entry(&row.source).or_default().push(row);
        }
        let dir = self.path.as_ref().and_then(|p| p.parent());
        let mut out = Vec::new();
        for (source, mut rows) in tracks {
            rows.sort_by(|a, b| a.start.total_cmp(&b.start));
            let heard = dir.filter(|_| valid_source_name(source))
                .map(|dir| speech_core::pipeline::load_spans(dir, source))
                .unwrap_or_default();
            let mut pieces = track(&rows, &heard);
            pieces.retain(|p| p.end > p.start);
            pieces.sort_by(|a, b| a.start.total_cmp(&b.start));
            out.extend(pieces.into_iter().map(|p| Speech { source: source.into(), speaker: p.speaker, start: p.start, end: p.end }));
        }
        out
    }
}

fn track(rows: &[&TranscriptRow], heard: &[SpeakerSpan]) -> Vec<Piece> {
    if heard.is_empty() {
        return spoken(rows);
    }
    // How much of each voice every line covers.
    let covered: Vec<BTreeMap<usize, f64>> = rows.iter().map(|row| {
        let mut voices = BTreeMap::new();
        for s in heard {
            let shared = row.end.min(s.end) - row.start.max(s.start);
            if shared > 0.0 {
                *voices.entry(s.speaker).or_default() += shared;
            }
        }
        voices
    }).collect();
    let owner = owners(rows, &covered);
    let mut pieces: Vec<Piece> = heard.iter()
        .filter_map(|s| {
            let speaker = *owner.get(&s.speaker)?;
            let mut under = rows.iter().filter(|r| r.start < s.end && r.end > s.start);
            // The voice is heard a little longer than its line. When that line was cleared,
            // the rest at both ends wasn't speech either.
            let noise = under.clone().any(|r| cleared(r)) && !under.any(|r| !cleared(r) && r.speaker == speaker);
            (!noise).then_some(Piece { speaker, voice: Some(s.speaker), start: s.start, end: s.end })
        })
        .collect();
    // A line given to someone else in Review takes its time along.
    for (row, voices) in rows.iter().zip(&covered) {
        // So does a line cleared in Review: it wasn't speech.
        if !cleared(row) && voices.keys().any(|v| owner.get(v) == Some(&row.speaker)) {
            continue;
        }
        if let Some((&voice, _)) = voices.iter().max_by(|a, b| a.1.total_cmp(b.1)) {
            cut(&mut pieces, voice, row.start, row.end);
        }
        pieces.extend(spoken(&[row]));
    }
    pieces
}

/// Cleared in Review: whatever was there wasn't speech, and says nothing about whose voice it is.
fn cleared(row: &TranscriptRow) -> bool {
    row.text.trim().is_empty()
}

/// The person each voice of the speaker model stands for: the one with most of its lines.
fn owners(rows: &[&TranscriptRow], covered: &[BTreeMap<usize, f64>]) -> BTreeMap<usize, usize> {
    let mut owner = BTreeMap::new();
    // Lines where one voice was clearly heard decide first. Lines spoken over someone else
    // only decide for voices and people that are still open.
    for clear in [true, false] {
        let known: BTreeSet<usize> = owner.values().copied().collect();
        let mut votes: BTreeMap<usize, BTreeMap<usize, f64>> = BTreeMap::new();
        for (row, voices) in rows.iter().zip(covered).filter(|(row, _)| !cleared(row)) {
            let most = voices.values().copied().fold(0.0, f64::max);
            let near = voices.iter().filter(|(_, &t)| t > most * 0.8);
            if (near.clone().count() == 1) != clear || !clear && known.contains(&row.speaker) {
                continue;
            }
            for (&voice, &time) in near.filter(|(v, _)| clear || !owner.contains_key(*v)) {
                *votes.entry(voice).or_default().entry(row.speaker).or_default() += time;
            }
        }
        for (voice, people) in votes {
            let best = people.into_iter().max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
            owner.extend(best.map(|(speaker, _)| (voice, speaker)));
        }
    }
    owner
}

fn cut(pieces: &mut Vec<Piece>, voice: usize, start: f64, end: f64) {
    let mut rest = Vec::new();
    for p in pieces.iter_mut().filter(|p| p.voice == Some(voice) && p.start < end && p.end > start) {
        if p.end > end {
            rest.push(Piece { start: end, ..*p });
        }
        p.end = start.max(p.start);
    }
    pieces.extend(rest);
}

/// The time of the lines' own words, joined across short pauses.
fn spoken(rows: &[&TranscriptRow]) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    for row in rows.iter().filter(|r| !cleared(r)) {
        if row.words.is_empty() {
            out.push(Piece { speaker: row.speaker, voice: None, start: row.start, end: row.end });
        }
        for w in &row.words {
            let (start, end) = (w.start.max(row.start), w.end.min(row.end));
            match out.last_mut() {
                Some(last) if last.speaker == row.speaker && start <= last.end + PAUSE => last.end = last.end.max(end),
                _ => out.push(Piece { speaker: row.speaker, voice: None, start, end }),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use speech_core::pipeline::save_spans;

    fn row(start: f64, end: f64, speaker: usize, source: &str) -> TranscriptRow {
        TranscriptRow { start, end, speaker, source: source.into(), text: "words".into(), needs_review: false, words: vec![] }
    }
    fn word(start: f64, end: f64) -> speech_core::types::WordTiming {
        speech_core::types::WordTiming { start, end, text: "w".into(), probability: None }
    }
    fn heard(start: f64, end: f64, speaker: usize) -> SpeakerSpan {
        SpeakerSpan { start, end, speaker }
    }
    fn times(p: &Project, source: &str) -> Vec<(usize, f64, f64)> {
        p.speech().into_iter().filter(|s| s.source == source).map(|s| (s.speaker, s.start, s.end)).collect()
    }
    /// Voices 4 and 7 of the speaker model are people 1 and 2, who talk over each other
    /// from 4 to 5 seconds. Person 0 is on the mic.
    fn call(dir: &std::path::Path) -> Project {
        let mut p = Project::new_empty("Synthetic call".into());
        p.names = vec!["Me".into(), "Ana".into(), "Bo".into()].into();
        p.path = Some(dir.join("call.verbatim.json"));
        p.rows = vec![row(0.0, 3.0, 1, "track_2"), row(3.2, 5.0, 1, "track_2"), row(5.0, 8.0, 2, "track_2"), row(10.0, 12.0, 1, "track_2"), row(0.0, 4.0, 0, "mic")];
        p.rows[4].words = vec![word(0.0, 0.5), word(0.9, 1.4), word(3.0, 4.0)];
        save_spans(dir, "track_2", &[heard(0.0, 5.0, 4), heard(4.0, 8.0, 7), heard(10.0, 12.0, 4)]).unwrap();
        p
    }

    #[test]
    fn people_talking_at_once_both_count() {
        let dir = tempfile::tempdir().unwrap();
        let p = call(dir.path());
        assert_eq!(times(&p, "track_2"), [(1, 0.0, 5.0), (2, 4.0, 8.0), (1, 10.0, 12.0)]);
        assert_eq!(times(&p, "mic"), [(0, 0.0, 1.4), (0, 3.0, 4.0)], "a long pause isn't speech");
    }

    #[test]
    fn corrections_in_review_move_the_time() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = call(dir.path());
        p.rows[0].speaker = 0;
        assert_eq!(times(&p, "track_2"), [(0, 0.0, 3.0), (1, 3.0, 5.0), (2, 4.0, 8.0), (1, 10.0, 12.0)]);
        // A cleared line was noise, not speech.
        p.rows[0].text = " ".into();
        assert_eq!(times(&p, "track_2"), [(1, 3.0, 5.0), (2, 4.0, 8.0), (1, 10.0, 12.0)]);
        // Its voice was heard a little longer than the line. That goes too.
        let mut p = call(dir.path());
        p.rows[3] = TranscriptRow { start: 10.3, end: 11.8, text: String::new(), ..p.rows[3].clone() };
        assert_eq!(times(&p, "track_2"), [(1, 0.0, 5.0), (2, 4.0, 8.0)]);
        // Merging two voices joins them.
        let mut p = call(dir.path());
        p.rows.iter_mut().filter(|r| r.speaker == 2).for_each(|r| r.speaker = 1);
        assert!(times(&p, "track_2").iter().all(|t| t.0 == 1));
        assert_eq!(times(&p, "track_2").len(), 3);
    }

    #[test]
    fn a_short_reply_during_a_monologue_keeps_its_speaker() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = call(dir.path());
        p.rows = vec![row(0.0, 9.0, 1, "track_2"), row(4.0, 4.6, 2, "track_2")];
        save_spans(dir.path(), "track_2", &[heard(0.0, 9.0, 0), heard(4.0, 4.6, 1), heard(6.0, 6.2, 2)]).unwrap();
        // The third voice said nothing that became a line.
        assert_eq!(times(&p, "track_2"), [(1, 0.0, 9.0), (2, 4.0, 4.6)]);
    }

    #[test]
    fn without_saved_voice_times_the_lines_count() {
        let mut p = Project::new_empty("Typed".into());
        p.rows = vec![row(3.0, 4.0, 0, "audio"), row(0.0, 2.0, 0, "audio"), row(2.1, 2.1, 0, "audio")];
        assert_eq!(times(&p, "audio"), [(0, 0.0, 2.0), (0, 3.0, 4.0)]);
        p.path = Some("missing/typed.verbatim.json".into());
        p.rows[0].source = "../audio".into();
        assert_eq!(times(&p, "../audio"), [(0, 3.0, 4.0)]);
    }
}
