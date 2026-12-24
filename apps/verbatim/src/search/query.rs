//! Turns what was typed into an index query, then checks and marks each line it finds.
use super::{Reader, check::Damage, packs::Synonyms, text};
use anyhow::Result;
use chrono::{DateTime, NaiveDate, NaiveDateTime};
use rusqlite::{OptionalExtension, params_from_iter, types::Value};
use serde::Serialize;
use std::{collections::HashMap, ops::Range, path::PathBuf};

/// What to look for. `Query::new("text")` sets the rest to the defaults.
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    /// All words must be said, in any order. Words in "quotes" must be said together.
    pub text: String,
    /// The last word may be unfinished: `lij` finds Lijiang.
    pub typing: bool,
    /// A speaker's name, or part of it.
    pub speaker: Option<String>,
    /// A project's path or title, or part of the title.
    pub project: Option<String>,
    pub from: Option<NaiveDate>,
    /// This day included.
    pub to: Option<NaiveDate>,
    pub limit: usize,
}

impl Default for Query {
    fn default() -> Self {
        Self { text: String::new(), typing: true, speaker: None, project: None, from: None, to: None, limit: 200 }
    }
}

impl Query {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into(), ..Self::default() }
    }
}

/// One place where the words were said.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hit {
    pub project_path: PathBuf,
    pub project_title: String,
    /// When it was recorded, in local time. `None` when nothing says.
    pub date: Option<NaiveDateTime>,
    pub date_source: Option<crate::recorded::Source>,
    /// Position in the project's `rows`.
    pub line_index: usize,
    /// More than `line_index` when the words run on into the speaker's next lines.
    pub last_line_index: usize,
    pub speaker: String,
    pub speaker_index: usize,
    /// The audio track, as in the project's `audio_sources`.
    pub source: String,
    /// Seconds into the recording.
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// The line at `line_index` alone, when `text` goes on into later ones.
    #[serde(skip)]
    pub line: crate::LineRef,
    /// The found words, as bytes of `text`.
    pub marks: Vec<Range<usize>>,
    /// Found only by allowing for typos.
    pub similar: bool,
    pub context_before: Option<ContextLine>,
    pub context_after: Option<ContextLine>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContextLine {
    pub speaker: String,
    pub speaker_index: usize,
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Results {
    /// Grouped by project, best project first, in the order they were said. In each
    /// project, `similar` ones come last.
    pub hits: Vec<Hit>,
    /// There are more than `limit`.
    pub more: bool,
    /// Nothing had every word, so everyday words such as "when did we" were left out.
    pub loose: bool,
    /// Not every project was read since the index was made, so more may be found soon.
    pub filling: bool,
}

/// Lines the index hands over for checking at least, best first.
const CANDIDATES: usize = 1200;
/// Below this many finds, words with a typo are looked up too.
const FEW: usize = 5;
const SIMILAR_WORDS: usize = 8;
/// How much of a speaker's next lines is stored with each line, in words.
pub(super) const TAIL_WORDS: usize = 12;

const EXACT: u8 = 4;
const ENDING: u8 = 3;
const UNFINISHED: u8 = 2;
const SIMILAR: u8 = 1;

/// One way to say one part of the query.
#[derive(Debug, Clone, PartialEq)]
struct Way {
    words: Vec<String>,
    unfinished: bool,
    worth: u8,
}

#[derive(Debug, Clone)]
struct Part {
    ways: Vec<Way>,
    everyday: bool,
}

impl Way {
    fn fts(&self) -> String {
        // Words hold letters and digits only, so they need no escaping.
        format!("\"{}\"{}", self.words.join(" "), if self.unfinished { " *" } else { "" })
    }

    fn starts_at(&self, tokens: &[text::Token]) -> bool {
        tokens.len() >= self.words.len()
            && self.words.iter().zip(tokens).enumerate().all(|(i, (w, t))| {
                t.text == *w || self.unfinished && i + 1 == self.words.len() && t.text.starts_with(w.as_str())
            })
    }
}

impl Part {
    fn fts(&self) -> String {
        format!("({})", self.ways.iter().map(Way::fts).collect::<Vec<_>>().join(" OR "))
    }

    /// Where this part is said: first token, one past the last, worth.
    fn places(&self, tokens: &[text::Token]) -> Vec<(usize, usize, u8)> {
        (0..tokens.len())
            .filter_map(|i| {
                let way = self.ways.iter().filter(|w| w.starts_at(&tokens[i..])).max_by_key(|w| (w.worth, w.words.len()))?;
                Some((i, i + way.words.len(), way.worth))
            })
            .collect()
    }
}

/// Words that say little about what is being looked for. Only left out when nothing has them all.
const EVERYDAY: &str = "a about am an and any are at be been can could did do does for from had has have he her him his how i if in is it its \
    just me my not of on or our said say she should so some talk talked talking tell that the their them then there these they thing this \
    those to told us was we were what when where which who whom why will with would you your \
    aber als am an auch auf aus bei bin das dass dem den der die du ein eine einen er es fur gesagt geredet haben hat hatte ich ihr im in \
    ist mal mein mit nach nicht noch oder reden sie sind uber um und uns von wann war waren warum was wer wie wir wo zu zum zur";

fn everyday(word: &str) -> bool {
    EVERYDAY.split_ascii_whitespace().any(|w| w == word)
}

enum Piece {
    Quoted(Vec<String>),
    Loose(Vec<String>),
}

/// Splits at quotation marks of any style. A quote still being typed runs to the end.
fn pieces(typed: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    for (i, piece) in typed.split(['"', '“', '”', '„', '‟', '«', '»']).enumerate() {
        if i % 2 == 1 {
            let words = text::words(piece);
            if !words.is_empty() {
                out.push(Piece::Quoted(words));
            }
        } else {
            // "5-4" or a word written without spaces stays together.
            out.extend(piece.split_whitespace().map(text::words).filter(|w| !w.is_empty()).map(Piece::Loose));
        }
    }
    out
}

impl Reader {
    fn plan(&mut self, query: &Query, synonyms: &Synonyms) -> Result<Vec<Part>> {
        let pieces = pieces(&query.text);
        let open_quote = query.text.chars().filter(|c| "\"“”„‟«»".contains(*c)).count() % 2 == 1;
        let mut parts = Vec::new();
        let mut i = 0;
        while i < pieces.len() {
            let words = match &pieces[i] {
                Piece::Quoted(words) => {
                    i += 1;
                    let unfinished = query.typing && open_quote && i == pieces.len();
                    parts.push(Part { ways: vec![Way { words: words.clone(), unfinished, worth: EXACT }], everyday: false });
                    continue;
                }
                Piece::Loose(words) => words,
            };
            // A name from a word pack can take several words.
            let mut run: Vec<String> = Vec::new();
            let mut name = None;
            for (n, piece) in pieces[i..].iter().enumerate() {
                let Piece::Loose(more) = piece else { break };
                run.extend_from_slice(more);
                if run.len() > synonyms.longest {
                    break;
                }
                let groups = synonyms.of(&run);
                if !groups.is_empty() {
                    name = Some((n + 1, run.clone(), groups.to_vec()));
                }
            }
            let (used, words, groups) = name.unwrap_or_else(|| (1, words.clone(), Vec::new()));
            i += used;
            parts.push(self.part(words, &groups, query.typing && i == pieces.len(), synonyms)?);
        }
        Ok(parts)
    }

    fn part(&mut self, words: Vec<String>, groups: &[usize], last: bool, synonyms: &Synonyms) -> Result<Part> {
        let way = |words: Vec<String>, worth| Way { words, unfinished: false, worth };
        let letters = words.iter().map(|w| w.chars().count()).sum::<usize>();
        let mut ways = vec![way(words.clone(), EXACT)];
        for &g in groups {
            ways.extend(synonyms.groups[g].iter().map(|w| way(w.clone(), EXACT)));
        }
        if let [word] = words.as_slice() {
            // Priya also finds "Priya's", and tanks finds "tank".
            if letters >= 3 {
                ways.push(way(vec![format!("{word}s")], ENDING));
            }
            if let Some(plain) = word.strip_suffix('s').filter(|_| letters >= 4) {
                ways.push(way(vec![plain.to_string()], ENDING));
            }
        }
        let unspaced = words.iter().all(|w| w.chars().count() == 1) && !words[0].is_ascii();
        if last && (letters >= 2 || unspaced) {
            ways.push(Way { words: words.clone(), unfinished: true, worth: UNFINISHED });
            if letters >= 3 {
                let typed = Way { words: words.clone(), unfinished: true, worth: 0 };
                let tokens = |w: &[String]| w.iter().map(|t| text::Token { text: t.clone(), at: 0..0 }).collect::<Vec<_>>();
                for group in synonyms.groups.iter().filter(|g| typed.starts_at(&tokens(&g[0]))) {
                    ways.extend(group.iter().map(|w| way(w.clone(), UNFINISHED)));
                }
            }
        }
        if let [word] = words.as_slice() {
            if text::typos(letters) > 0 && self.count(&ways, FEW)? < FEW {
                let near = self.similar(word, last && letters >= 5, synonyms)?;
                ways.extend(near.into_iter().map(|w| way(w, SIMILAR)));
            }
        }
        let mut seen: Vec<Way> = Vec::new();
        for w in ways {
            if !seen.iter().any(|s| s.words == w.words && s.unfinished == w.unfinished) {
                seen.push(w);
            }
        }
        let everyday = words.iter().all(|w| everyday(w));
        Ok(Part { ways: seen, everyday })
    }

    fn count(&self, ways: &[Way], up_to: usize) -> Result<usize> {
        let query = ways.iter().map(Way::fts).collect::<Vec<_>>().join(" OR ");
        let mut found = self.db.prepare_cached("SELECT count(*) FROM (SELECT 1 FROM words WHERE words MATCH ?1 LIMIT ?2)")?;
        Ok(found.query_row((query, up_to as i64), |r| r.get::<_, i64>(0))? as usize)
    }

    /// Words in the index, or names in a word pack, that are a typo away.
    fn similar(&mut self, word: &str, unfinished: bool, synonyms: &Synonyms) -> Result<Vec<Vec<String>>> {
        let typed: Vec<char> = word.chars().collect();
        let max = text::typos(typed.len());
        let letters = letters(word);
        let vocabulary = self.vocabulary()?;
        let mut other = Vec::new();
        let mut near = |candidate: &str| {
            other.clear();
            other.extend(candidate.chars());
            let whole = text::distance(&typed, &other, false, max);
            let start = unfinished.then(|| text::distance(&typed, &other, true, max)).flatten();
            // A whole word is the better guess.
            whole.map(|d| d * 2).into_iter().chain(start.map(|d| d * 2 + 1)).min()
        };
        let mut found: Vec<(usize, bool, std::cmp::Reverse<i64>, Vec<String>)> = Vec::new();
        for (candidate, has, count) in &vocabulary.words {
            // Every letter that is missing takes an edit.
            let likely = (letters & !has).count_ones() as usize <= max && candidate != word;
            if let Some(d) = likely.then(|| near(candidate)).flatten() {
                found.push((d, candidate.chars().next() != typed.first().copied(), std::cmp::Reverse(*count), vec![candidate.clone()]));
            }
        }
        found.sort();
        found.truncate(SIMILAR_WORDS);
        for group in &synonyms.groups {
            if matches!(group[0].as_slice(), [name] if near(name).is_some()) {
                found.extend(group.iter().map(|w| (0, false, std::cmp::Reverse(0), w.clone())));
            }
        }
        Ok(found.into_iter().map(|f| f.3).collect())
    }

    /// Every word in the index, reread after the index changes.
    fn vocabulary(&mut self) -> Result<std::sync::Arc<Vocabulary>> {
        let version: i64 = self.db.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        if let Some(v) = self.vocabulary.as_ref().filter(|v| v.version == version) {
            return Ok(v.clone());
        }
        let mut all = self.db.prepare("SELECT term, doc FROM temp.vocabulary")?;
        let words = all
            .query_map([], |r| {
                let word: String = r.get(0)?;
                let letters = letters(&word);
                Ok((word, letters, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        drop(all);
        let v = std::sync::Arc::new(Vocabulary { version, words });
        self.vocabulary = Some(v.clone());
        Ok(v)
    }

    /// Gets the typo lookup ready, so the first search doesn't wait for it.
    pub(super) fn warm(&mut self) -> Result<()> {
        self.vocabulary().map(|_| ())
    }

    pub(super) fn is_filled(&self) -> Result<bool> {
        Ok(self.db.query_row("SELECT filled FROM meta", [], |r| r.get(0))?)
    }

    pub(super) fn search(&mut self, query: &Query, synonyms: &Synonyms) -> Result<Results> {
        let parts = self.plan(query, synonyms)?;
        if parts.is_empty() || query.limit == 0 {
            return Ok(Results::default());
        }
        let Some(filter) = self.filter(query)? else { return Ok(Results::default()) };
        let mut results = self.run(&parts, &filter, query.limit)?;
        if results.hits.is_empty() && parts.iter().any(|p| p.everyday) {
            let telling: Vec<Part> = parts.into_iter().filter(|p| !p.everyday).collect();
            if !telling.is_empty() {
                results = self.run(&telling, &filter, query.limit)?;
                results.loose = !results.hits.is_empty();
            }
        }
        Ok(results)
    }

    /// `None` when no project or speaker fits.
    fn filter(&self, query: &Query) -> Result<Option<Filter>> {
        let mut filter = Filter::default();
        let set = |s: &Option<String>| s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        let project = set(&query.project);
        let dates = query.from.is_some() || query.to.is_some();
        if project.is_some() || dates {
            let first = query.from.unwrap_or(NaiveDate::MIN).and_time(Default::default());
            let end = query.to.and_then(|d| d.succ_opt()).unwrap_or(NaiveDate::MAX).and_time(Default::default());
            let mut all = self.db.prepare_cached("SELECT id, key, title FROM projects WHERE ?3 = 0 OR date >= ?1 AND date < ?2")?;
            let projects: Vec<(i64, String, String)> = all
                .query_map([first.and_utc().timestamp(), end.and_utc().timestamp(), i64::from(dates)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let ids = match &project {
                None => projects.iter().map(|p| p.0).collect(),
                Some(wanted) => {
                    let (key, name) = (super::key(wanted.as_ref()), text::fold(wanted));
                    let exact: Vec<i64> = projects.iter().filter(|p| p.1 == key || p.2 == *wanted).map(|p| p.0).collect();
                    let part = || projects.iter().filter(|p| !name.is_empty() && text::fold(&p.2).contains(&name)).map(|p| p.0).collect();
                    if exact.is_empty() { part() } else { exact }
                }
            };
            if ids.is_empty() {
                return Ok(None);
            }
            filter.projects = Some(ids);
        }
        if let Some(name) = set(&query.speaker) {
            let name = super::person(&name);
            let mut all = self.db.prepare_cached("SELECT DISTINCT fold FROM speakers")?;
            let names: Vec<String> = all.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            let names: Vec<String> = if names.contains(&name) {
                vec![name]
            } else {
                names.into_iter().filter(|n| !name.is_empty() && n.contains(&name)).collect()
            };
            if names.is_empty() {
                return Ok(None);
            }
            filter.speakers = Some(names);
        }
        Ok(Some(filter))
    }

    fn run(&self, parts: &[Part], filter: &Filter, limit: usize) -> Result<Results> {
        let mut sql = String::from("SELECT words.rowid FROM words");
        let mut args = vec![Value::Text(parts.iter().map(Part::fts).collect::<Vec<_>>().join(" AND "))];
        if filter.speakers.is_some() {
            sql += " JOIN lines ON lines.id = words.rowid JOIN speakers ON speakers.project = lines.id >> 20 AND speakers.speaker = lines.speaker";
        }
        sql += " WHERE words MATCH ?";
        let mut only = |what: &str, values: Vec<Value>| {
            sql += &format!(" AND {what} IN ({})", vec!["?"; values.len()].join(","));
            args.extend(values);
        };
        if let Some(names) = &filter.speakers {
            only("speakers.fold", names.iter().cloned().map(Value::Text).collect());
        }
        let ids = filter.projects.as_deref().unwrap_or_default();
        // SQLite takes a limited number of arguments. Past that, check afterwards.
        let few = ids.len() <= 5000;
        if filter.projects.is_some() && few {
            only("(words.rowid >> 20)", ids.iter().copied().map(Value::Integer).collect());
        }
        sql += " ORDER BY rank LIMIT ?";
        // Enough to fill the limit and to know whether there is more.
        let candidates = CANDIDATES.max(limit.saturating_add(1));
        args.push(Value::Integer(if few { i64::try_from(candidates).unwrap_or(i64::MAX) } else { i64::MAX }));
        let mut find = self.db.prepare_cached(&sql)?;
        let rows: Vec<i64> = find.query_map(params_from_iter(args), |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let rows: Vec<i64> = if few {
            rows
        } else {
            let ids: std::collections::HashSet<_> = ids.iter().copied().collect();
            rows.into_iter().filter(|r| ids.contains(&(r >> 20))).take(candidates).collect()
        };
        let mut more = rows.len() == candidates;

        let mut projects: HashMap<i64, Project> = HashMap::new();
        let mut found: Vec<Found> = Vec::new();
        for id in rows {
            if let std::collections::hash_map::Entry::Vacant(slot) = projects.entry(id >> 20) {
                let p = self.project(id >> 20)?.ok_or(Damage)?;
                slot.insert(p);
            }
            found.extend(self.check(id, parts)?);
        }
        let when = |f: &Found| projects[&(f.first.id >> 20)].date;
        found.sort_by(|a, b| b.worth.total_cmp(&a.worth).then_with(|| when(b).cmp(&when(a))).then(a.first.id.cmp(&b.first.id)));
        more |= found.len() > limit;
        found.truncate(limit);
        // Projects in the order of their best line, and lines in the order they were said,
        // with those that only look alike at the end.
        let mut order: HashMap<i64, usize> = HashMap::new();
        for f in &found {
            let next = order.len();
            order.entry(f.first.id >> 20).or_insert(next);
        }
        found.sort_by_key(|f| (order[&(f.first.id >> 20)], f.similar, f.first.id));
        let hits = found.into_iter().map(|f| self.hit(f, &projects)).collect::<Result<_>>()?;
        Ok(Results { hits, more, ..Results::default() })
    }

    /// The index stores each line with the start of the speaker's next ones. Finds out
    /// whether the words are in this line, or begin in it and run on.
    fn check(&self, id: i64, parts: &[Part]) -> Result<Option<Found>> {
        // Lines and words are written together, and read here from one state.
        let first = self.line(id)?.ok_or(Damage)?;
        let mut lines = vec![first];
        let mut text = lines[0].text.clone();
        let mut tokens = text::tokens(&text);
        let alone = tokens.len();
        let mut places: Vec<Vec<_>> = parts.iter().map(|p| p.places(&tokens)).collect();
        // Where each line's words end.
        let mut ends = vec![alone];
        if places.iter().any(Vec::is_empty) {
            while let Some(next) = lines.last().unwrap().next.filter(|_| tokens.len() < alone + TAIL_WORDS) {
                let Some(line) = self.line(id >> 20 << 20 | next)? else { break };
                text.push(' ');
                text += &line.text;
                lines.push(line);
                tokens = text::tokens(&text);
                ends.push(tokens.len());
            }
            places = parts.iter().map(|p| p.places(&tokens)).collect();
            let starts_here = places.iter().flatten().any(|p| p.0 < alone);
            // Said entirely in the next lines, which are found on their own.
            let without = places.iter().all(|p| p.iter().any(|p| p.0 >= alone));
            if places.iter().any(Vec::is_empty) || !starts_here || without {
                return Ok(None);
            }
        }
        // The first place that says it best, in as few lines as possible.
        let line_of = |token: usize| ends.iter().position(|e| token < *e).unwrap_or(ends.len() - 1);
        let picks: Vec<_> = places.iter().map(|p| *p.iter().min_by_key(|p| (line_of(p.1 - 1), std::cmp::Reverse(p.2), p.0)).unwrap()).collect();
        let last = picks.iter().map(|p| line_of(p.1 - 1)).max().unwrap_or(0);
        let mut worth = picks.iter().map(|p| f32::from(p.2)).sum::<f32>() / picks.len() as f32;
        let together = |from: usize| picks.windows(2).all(|w| w[0].1 == w[1].0) && picks[0].0 == from;
        if picks.len() > 1 && together(picks[0].0) {
            worth += 1.;
        }
        if last > 0 {
            worth -= 0.5;
        }
        let mut marks: Vec<Range<usize>> = Vec::new();
        // Words that only look alike are not marked where the real one was said too.
        let real = |place: &(usize, usize, u8), pick: &(usize, usize, u8)| place.2 != SIMILAR || pick.2 == SIMILAR;
        let mut spans: Vec<_> = places.iter().zip(&picks).flat_map(|(all, pick)| all.iter().filter(move |p| real(p, pick))).filter(|p| p.1 <= ends[last]).collect();
        spans.sort();
        for (from, to, _) in spans {
            let at = tokens[*from].at.start..tokens[*to - 1].at.end;
            match marks.last_mut() {
                Some(m) if at.start <= m.end => m.end = m.end.max(at.end),
                _ => marks.push(at),
            }
        }
        lines.truncate(last + 1);
        text.truncate(lines.iter().map(|l| l.text.len() + 1).sum::<usize>() - 1);
        let end = lines.iter().map(|l| l.end).fold(f64::MIN, f64::max);
        let last = lines.last().unwrap().id;
        let first = lines.swap_remove(0);
        Ok(Some(Found { similar: picks.iter().any(|p| p.2 == SIMILAR), first, last, end, text, marks, worth }))
    }

    fn hit(&self, f: Found, projects: &HashMap<i64, Project>) -> Result<Hit> {
        let project = &projects[&(f.first.id >> 20)];
        let name = |index: usize| project.speakers.get(&index).cloned().unwrap_or_else(|| format!("Voice {:02}", index + 1));
        let context = |id: i64| -> Result<Option<ContextLine>> {
            let line = if id >> 20 == f.first.id >> 20 { self.line(id)? } else { None };
            Ok(line.map(|l| ContextLine { speaker: name(l.speaker), speaker_index: l.speaker, start: l.start, end: l.end, text: l.text }))
        };
        let index = |id: i64| (id & 0xf_ffff) as usize;
        Ok(Hit {
            project_path: project.path.clone(),
            project_title: project.title.clone(),
            date: project.date,
            date_source: project.date_source,
            line_index: index(f.first.id),
            last_line_index: index(f.last),
            speaker: name(f.first.speaker),
            line: crate::LineRef {
                index: index(f.first.id),
                start: f.first.start,
                end: f.first.end,
                text: f.first.text.clone(),
                speaker: f.first.speaker,
                source: f.first.source.clone(),
            },
            speaker_index: f.first.speaker,
            context_before: context(f.first.id - 1)?,
            context_after: context(f.last + 1)?,
            source: f.first.source,
            start: f.first.start,
            end: f.end,
            text: f.text,
            marks: f.marks,
            similar: f.similar,
        })
    }

    fn line(&self, id: i64) -> Result<Option<Line>> {
        let mut get = self.db.prepare_cached("SELECT start, end, speaker, source, next, text FROM lines WHERE id = ?1")?;
        Ok(get
            .query_row([id], |r| {
                Ok(Line { id, start: r.get(0)?, end: r.get(1)?, speaker: r.get::<_, i64>(2)? as usize, source: r.get(3)?, next: r.get(4)?, text: r.get(5)? })
            })
            .optional()?)
    }

    fn project(&self, id: i64) -> Result<Option<Project>> {
        let mut get = self.db.prepare_cached("SELECT path, title, date, source FROM projects WHERE id = ?1")?;
        let found = get.query_row([id], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get::<_, Option<i64>>(2)?, r.get::<_, Option<String>>(3)?))).optional()?;
        let Some((path, title, date, source)) = found else { return Ok(None) };
        let mut names = self.db.prepare_cached("SELECT speaker, name FROM speakers WHERE project = ?1")?;
        let speakers = names.query_map([id], |r| Ok((r.get::<_, i64>(0)? as usize, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(Some(Project { path: path.into(), title, date: date.map(local_time), date_source: source.and_then(|s| super::source(&s)), speakers }))
    }
}

/// Dates are stored as local wall clock seconds.
pub(super) fn local_time(seconds: i64) -> NaiveDateTime {
    DateTime::from_timestamp(seconds, 0).unwrap_or_default().naive_utc()
}

/// Which of a-z and 0-9 a word has, and whether it has anything else.
fn letters(word: &str) -> u64 {
    word.bytes().fold(0, |set, b| {
        set | match b {
            b'a'..=b'z' => 1 << (b - b'a'),
            b'0'..=b'9' => 1 << (26 + b - b'0'),
            _ => 0,
        }
    })
}

pub(super) struct Vocabulary {
    version: i64,
    /// Word, its letters, and in how many lines it is.
    words: Vec<(String, u64, i64)>,
}

#[derive(Default)]
struct Filter {
    projects: Option<Vec<i64>>,
    speakers: Option<Vec<String>>,
}

struct Project {
    path: PathBuf,
    title: String,
    date: Option<NaiveDateTime>,
    date_source: Option<crate::recorded::Source>,
    speakers: HashMap<usize, String>,
}

struct Line {
    id: i64,
    start: f64,
    end: f64,
    speaker: usize,
    source: String,
    /// The same speaker's next line, if it follows soon.
    next: Option<i64>,
    text: String,
}

struct Found {
    first: Line,
    last: i64,
    end: f64,
    text: String,
    marks: Vec<Range<usize>>,
    similar: bool,
    worth: f32,
}
