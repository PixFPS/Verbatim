//! Random sessions in Review against a slow model that knows every line by a number of its
//! own, never by its position.
use super::found::{blank_meta, frame, voice, Rng};
use super::*;
use std::collections::BTreeSet;

/// The regrouping that made it, and its start, which no two lines share.
type Id = (usize, u64);

#[derive(Clone, PartialEq, Debug)]
struct Line {
    id: Id,
    text: String,
    who: usize,
    review: bool,
}

#[derive(Default)]
struct Model {
    lines: Vec<Line>,
    past: Vec<Vec<Line>>,
    future: Vec<Vec<Line>>,
    selected: BTreeSet<Id>,
    anchor: Option<Id>,
    open: Option<(Id, String)>,
    playing: Option<Id>,
    filter: Option<usize>,
    only_review: bool,
    search: &'static str,
}

impl Model {
    fn at(&self, id: Id) -> Option<usize> {
        self.lines.iter().position(|l| l.id == id)
    }

    fn shown(&self) -> Vec<usize> {
        (0..self.lines.len()).filter(|&i| {
            let l = &self.lines[i];
            self.filter.is_none_or(|f| f == l.who) && (!self.only_review || l.review) && l.text.to_lowercase().contains(&self.search.to_lowercase())
        }).collect()
    }

    /// `lines` are the new ones. What points at a line that is gone points at nothing.
    fn become_(&mut self, lines: Vec<Line>) {
        self.lines = lines;
        let there: BTreeSet<Id> = self.lines.iter().map(|l| l.id).collect();
        self.selected.retain(|id| there.contains(id));
        self.anchor = self.anchor.filter(|id| there.contains(id));
        self.open.take_if(|(id, _)| !there.contains(id));
    }

    fn step(&mut self, lines: Vec<Line>) {
        if lines != self.lines {
            self.past.push(self.lines.clone());
            self.future.clear();
            self.become_(lines);
        }
    }

    fn edited(&self, change: impl Fn(&mut Line)) -> Vec<Line> {
        self.lines.iter().cloned().map(|mut l| { change(&mut l); l }).collect()
    }

    fn commit(&mut self) {
        let Some((id, text)) = self.open.take() else { return };
        let mut lines = self.edited(|l| if l.id == id { l.text = text.trim().into() });
        lines.retain(|l| !l.text.is_empty());
        self.step(lines);
    }

    fn select(&mut self, row: usize) {
        let id = self.lines[row].id;
        self.selected = [id].into();
        self.anchor = Some(id);
    }

    /// What every frame does: hidden lines don't stay selected.
    fn hide(&mut self) {
        let shown: Vec<Id> = self.shown().iter().map(|&i| self.lines[i].id).collect();
        let had = self.selected.len();
        self.selected.retain(|id| shown.contains(id));
        if self.selected.len() == had {
            return;
        }
        if self.selected.is_empty() {
            if let Some(&first) = self.shown().first() { self.select(first); }
        }
        if self.anchor.is_none_or(|id| !shown.contains(&id)) {
            self.anchor = self.first_selected().map(|i| self.lines[i].id);
        }
    }

    fn first_selected(&self) -> Option<usize> {
        self.lines.iter().position(|l| self.selected.contains(&l.id))
    }
}

fn who_says(wb: &WorkbenchState, speaker: usize) -> usize {
    voice(&wb.project.as_ref().unwrap().names[speaker]).0
}

fn compare(m: &Model, wb: &WorkbenchState, player: &AudioPlayer, what: &str) {
    let p = wb.project.as_ref().unwrap();
    let start = |row: usize| p.rows[row].start as u64;
    let now: Vec<_> = p.rows.iter().map(|r| (r.start as u64, r.text.as_str(), who_says(wb, r.speaker), r.needs_review)).collect();
    let want: Vec<_> = m.lines.iter().map(|l| (l.id.1, l.text.as_str(), l.who, l.review)).collect();
    assert_eq!(now, want, "{what}: the lines");
    let selected: BTreeSet<u64> = wb.selected_rows.iter().map(|&r| start(r)).collect();
    assert_eq!(selected, m.selected.iter().map(|id| id.1).collect(), "{what}: the selection");
    assert_eq!(wb.anchor_row.map(start), m.anchor.map(|id| id.1), "{what}: where Shift starts");
    assert_eq!(wb.editing_row.clone().map(|(r, t)| (start(r), t)), m.open.clone().map(|(id, t)| (id.1, t)), "{what}: the open line");
    let playing = player.last_meta.as_ref().and_then(|meta| p.rows.get(meta.row_index)).map(|r| r.start as u64);
    assert_eq!(playing, m.playing.filter(|&id| m.at(id).is_some()).map(|id| id.1), "{what}: the playing line");
    assert_eq!((wb.undo_stack.len(), wb.redo_stack.len()), (m.past.len(), m.future.len()), "{what}: steps");
}

#[test]
fn what_points_at_a_line_follows_it_through_random_sessions() {
    let (ctx, mut player) = headless();
    let mut checked = 0;
    for case in 0..160u64 {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03 ^ (case + 1).wrapping_mul(0x2545_F491_4F6C_DD1D));
        let mut wb = bench();
        let (mut voices, mut starts, mut round) = (3, 8, 0);
        {
            let p = wb.project.as_mut().unwrap();
            p.names = (0..3).map(|i| format!("v{i}r0")).collect();
            p.rows = (0..8).map(|i| row(i as f64, i % 3, ["hello Bob", "bye", "Bob and bob", "so be it"][i % 4])).collect();
        }
        player.last_meta = None;
        frame(&ctx, &mut wb, &mut player, vec![], Default::default());
        let mut m = Model {
            lines: (0..8).map(|i| Line { id: (0, i as u64), text: ["hello Bob", "bye", "Bob and bob", "so be it"][i % 4].into(), who: i % 3, review: true }).collect(),
            ..Default::default()
        };
        let mut log: Vec<String> = Vec::new();
        for step in 0..45 {
            let n = m.lines.len();
            let count = wb.project.as_ref().unwrap().names.len();
            let mut keys = Vec::new();
            let mut assigned = false;
            let op = rng.below(22);
            match op {
                // Opening another line keeps what was typed in the first.
                0 | 1 if n > 0 => {
                    let id = m.lines[rng.below(n)].id;
                    let text = ["", "typed Bob", " "][rng.below(3)].to_string();
                    let (_, row) = wb.commit_edit_before(m.at(id).unwrap());
                    m.commit();
                    assert_eq!(row, m.at(id));
                    if let Some(row) = row {
                        wb.editing_row = Some((row, text.clone()));
                        m.open = Some((id, text));
                    }
                    log.push(format!("open {id:?}"));
                }
                2 => { wb.commit_edit(); m.commit(); log.push("commit".into()); }
                3 if n > 0 => {
                    let v = rng.below(count);
                    let rows: Vec<usize> = wb.selected_rows.iter().copied().collect();
                    wb.apply_row_changes(&rows, Some(v), None, false);
                    let (who, chosen) = (who_says(&wb, v), m.selected.clone());
                    m.step(m.edited(|l| if chosen.contains(&l.id) { l.who = who; l.review = false }));
                    log.push(format!("reassign to {who}"));
                }
                4 if n > 0 => {
                    let rows: Vec<usize> = wb.selected_rows.iter().copied().collect();
                    wb.apply_row_changes(&rows, None, None, true);
                    let chosen = m.selected.clone();
                    m.step(m.edited(|l| if chosen.contains(&l.id) { l.review = false }));
                    log.push("reviewed".into());
                }
                5 => {
                    wb.merge_selected_rows();
                    m.commit();
                    if m.selected.len() > 1 {
                        let first = m.first_selected().unwrap();
                        let chosen = m.selected.clone();
                        let text = m.lines.iter().filter(|l| chosen.contains(&l.id)).map(|l| l.text.trim()).collect::<Vec<_>>().join(" ");
                        let id = m.lines[first].id;
                        let mut lines = m.edited(|l| if l.id == id { l.text.clone_from(&text); l.review = false });
                        lines.retain(|l| l.id == id || !chosen.contains(&l.id));
                        // Two lines are never one, even if they say the same.
                        m.step(lines);
                        m.select(first);
                    }
                    log.push("merge lines".into());
                }
                6 if count > 1 => {
                    let (from, into) = (rng.below(count), rng.below(count));
                    if from != into {
                        let (from_id, into_id) = (who_says(&wb, from), who_says(&wb, into));
                        wb.merge_duplicate_speaker(from, into);
                        m.past.push(m.lines.clone());
                        m.future.clear();
                        m.lines = m.edited(|l| if l.who == from_id { l.who = into_id });
                        m.filter = m.filter.map(|f| if f == from_id { into_id } else { f });
                        log.push(format!("voice {from_id} is {into_id}"));
                    }
                }
                7 | 8 => {
                    let with = ["", "Rob", "Bob"][rng.below(3)];
                    m.search = ["Bob", "bye", "b"][rng.below(3)];
                    wb.search_query = m.search.into();
                    wb.replace_with = with.into();
                    wb.replace_all_matches();
                    m.commit();
                    let shown: Vec<Id> = m.shown().iter().map(|&i| m.lines[i].id).collect();
                    let search = m.search;
                    let mut lines = m.edited(|l| if shown.contains(&l.id) { l.text = l.text.replace(search, with) });
                    lines.retain(|l| !l.text.trim().is_empty());
                    m.step(lines);
                    log.push(format!("replace {search} with {with:?}"));
                }
                9 => {
                    m.search = ["", "", "bob", "be"][rng.below(4)];
                    wb.search_query = m.search.into();
                    m.only_review = rng.below(4) == 0;
                    wb.only_needs_review = m.only_review;
                    wb.filter_speaker = (rng.below(2) == 0).then(|| rng.below(count));
                    m.filter = wb.filter_speaker.map(|v| who_says(&wb, v));
                    log.push(format!("show {:?} {:?} {}", m.search, m.filter, m.only_review));
                }
                10 | 11 if n > 0 => {
                    let shown = m.shown();
                    if shown.is_empty() { continue }
                    let to = shown[rng.below(shown.len())];
                    let (shift, ctrl) = [(false, false), (true, false), (false, true)][rng.below(3)];
                    wb.click_row(to, shift, ctrl, &shown);
                    let id = m.lines[to].id;
                    let from = m.anchor.and_then(|a| m.at(a)).filter(|a| shown.contains(a));
                    match from {
                        Some(from) if shift => {
                            m.selected = shown.iter().filter(|&&i| i >= from.min(to) && i <= from.max(to)).map(|&i| m.lines[i].id).collect();
                        }
                        _ if ctrl => {
                            if !m.selected.remove(&id) { m.selected.insert(id); }
                            m.anchor = Some(id);
                        }
                        _ => m.select(to),
                    }
                    assigned = m.selected.contains(&id);
                    if assigned { assert_eq!(who_says(&wb, wb.assign_speaker), m.lines[to].who, "case {case} {log:?}"); }
                    log.push(format!("click {id:?} shift {shift} ctrl {ctrl}"));
                }
                12..=14 if m.open.is_none() => {
                    let shown = m.shown();
                    let first = m.first_selected();
                    let place = first.and_then(|f| shown.iter().position(|&i| i == f));
                    let key = [Key::J, Key::K, Key::N, Key::Escape][rng.below(4)];
                    keys.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
                    let to = match key {
                        Key::J => shown.get(place.map_or(0, |p| (p + 1).min(shown.len() - 1))).copied(),
                        Key::K => shown.get(place.map_or(0, |p| p.saturating_sub(1))).copied(),
                        Key::N => {
                            let open = |i: &&usize| m.lines[**i].review;
                            shown.iter().filter(open).find(|&&i| first.is_none_or(|f| i > f)).or_else(|| shown.iter().find(open)).copied()
                        }
                        _ => { m.selected.clear(); m.anchor = None; None }
                    };
                    if let Some(to) = to { m.select(to); assigned = true; }
                    log.push(format!("{key:?}"));
                }
                15 if n > 0 => {
                    let at = rng.below(n);
                    player.last_meta = Some(crate::audio::player::PlaybackMeta { row_index: at, ..blank_meta() });
                    m.playing = Some(m.lines[at].id);
                    log.push(format!("play {:?}", m.lines[at].id));
                }
                16 => {
                    // An extension adds a line in front, removes one or gives one a new voice.
                    let (rows, was, open) = { let p = wb.project.as_ref().unwrap(); (p.rows.clone(), p.names.clone(), wb.open_line()) };
                    let mut lines = m.lines.clone();
                    let p = wb.project.as_mut().unwrap();
                    match rng.below(3) {
                        0 => {
                            p.rows.insert(0, TranscriptRow { needs_review: false, ..row(starts as f64, 0, "added") });
                            lines.insert(0, Line { id: (round, starts as u64), text: "added".into(), who: voice(&p.names[0]).0, review: false });
                            starts += 1;
                        }
                        1 if n > 0 => { let i = rng.below(n); p.rows.remove(i); lines.remove(i); }
                        2 if n > 0 => {
                            let i = rng.below(n);
                            p.names.push(format!("v{voices}r0"));
                            p.rows[i].speaker = p.names.len() - 1;
                            lines[i].who = voices;
                            voices += 1;
                        }
                        _ => continue,
                    }
                    wb.project_edited(rows, was, open.as_ref());
                    m.step(lines);
                    log.push("extension".into());
                }
                17 if m.open.is_none() && rng.below(2) == 0 && n > 0 => {
                    round += 1;
                    let mut p = wb.project.clone().unwrap();
                    p.names = (0..2).map(|i| format!("v{}r0", voices + i)).collect();
                    let who: Vec<usize> = (0..n).map(|_| rng.below(2)).collect();
                    p.rows.iter_mut().zip(&who).for_each(|(r, &w)| r.speaker = w);
                    wb.show_regrouped(p, true, &mut player);
                    m.past.clear();
                    m.past.push(m.lines.clone());
                    m.future.clear();
                    let lines = m.lines.iter().zip(who).map(|(l, w)| Line { id: (round, l.id.1), who: voices + w, ..l.clone() }).collect();
                    m.become_(lines);
                    (m.playing, m.filter, m.search, m.only_review) = (None, None, "", false);
                    voices += 2;
                    log.push("regroup".into());
                }
                18 | 19 => {
                    wb.undo();
                    m.commit();
                    if let Some(lines) = m.past.pop() {
                        m.future.push(m.lines.clone());
                        m.become_(lines);
                    }
                    log.push("undo".into());
                }
                20 => {
                    wb.redo();
                    m.commit();
                    if let Some(lines) = m.future.pop() {
                        m.past.push(m.lines.clone());
                        m.become_(lines);
                    }
                    log.push("redo".into());
                }
                _ => continue,
            }
            if (18..=20).contains(&op) {
                // A step that changes the voices brings back the filter of its time.
                m.filter = wb.filter_speaker.map(|v| who_says(&wb, v));
            }
            let what = format!("case {case} step {step} {log:?}");
            frame(&ctx, &mut wb, &mut player, keys, Default::default());
            m.hide();
            compare(&m, &wb, &player, &what);
            if assigned && m.open.is_none() {
                if let (1, Some(first)) = (m.selected.len(), m.first_selected()) {
                    assert_eq!(who_says(&wb, wb.assign_speaker), m.lines[first].who, "{what}: Reassign");
                }
            }
            // Focus leaves a line that was closed.
            if m.open.is_none() { frame(&ctx, &mut wb, &mut player, vec![], Default::default()); }
            compare(&m, &wb, &player, &what);
            checked += 1;
        }
    }
    println!("{checked} steps compared");
}

/// The first click clears the open line above, which moves the next lines up. The second
/// click of the double-click must not open the line that is under the pointer now.
#[test]
fn a_double_click_below_a_cleared_line_opens_the_line_that_was_clicked() {
    let (ctx, mut player) = headless();
    let mut wb = bench();
    wb.project.as_mut().unwrap().rows = ["one", "two", "three", "four"].iter().enumerate().map(|(i, t)| row(i as f64, 0, t)).collect();
    wb.editing_row = Some((0, String::new()));
    draw(&ctx, &mut wb, &mut player, None);
    let shown = frame(&ctx, &mut wb, &mut player, vec![], Default::default());
    let pos = shown.iter().filter(|(t, _)| t == "two").map(|t| t.1).max_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
    let button = |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
    for events in [vec![egui::Event::PointerMoved(pos)], vec![button(true)], vec![button(false)], vec![button(true)], vec![button(false)]] {
        frame(&ctx, &mut wb, &mut player, events, Default::default());
    }
    assert_eq!(texts(&wb), ["two", "three", "four"]);
    let open = wb.editing_row.as_ref().map(|(row, _)| texts(&wb)[*row].clone());
    assert_eq!(open.as_deref(), Some("two"));
}

/// A line has one track, so of merged lines from two, Play Line has only the first one's
/// audio. The message says so.
#[test]
fn merging_lines_of_two_tracks_says_what_plays() {
    let mut wb = bench();
    wb.selected_rows = [0, 1].into();
    assert_eq!(wb.merge_selected_rows().unwrap(), "Merged 2 lines into one.");
    wb.project.as_mut().unwrap().rows[0].source = "track_2".into();
    wb.selected_rows = [0, 1].into();
    assert!(wb.merge_selected_rows().unwrap().contains("different tracks"));
}
