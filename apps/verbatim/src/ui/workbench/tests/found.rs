//! Second test round: each test here fails because of one bug in Review.
use super::*;

pub(super) fn key(ctx: &egui::Context, wb: &mut WorkbenchState, player: &mut AudioPlayer, key: Key) {
    let event = egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
    frame(ctx, wb, player, vec![event], Default::default());
}

pub(super) fn frame(ctx: &egui::Context, wb: &mut WorkbenchState, player: &mut AudioPlayer, mut events: Vec<egui::Event>, modifiers: egui::Modifiers) -> Vec<(String, egui::Pos2)> {
    events.insert(0, egui::Event::ModifiersChanged(modifiers));
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1500.0, 900.0))),
        events, ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| { wb.show(ui, player, &|_| false); });
    });
    out.textures_delta.clear();
    out.shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.size() / 2.0)),
        _ => None,
    }).collect()
}

fn names(wb: &WorkbenchState) -> &[String] {
    &wb.project.as_ref().unwrap().names
}

/// Search, open a line, clear it, click Replace All: the line is deleted in the middle of a
/// frame that still draws the old number of lines.
#[test]
fn replace_all_with_a_cleared_line_open_does_not_crash() {
    let (ctx, mut player) = headless();
    let mut wb = bench();
    wb.show_replace = true;
    wb.search_query = "bob".into();
    wb.replace_with = "Rob".into();
    wb.project.as_mut().unwrap().rows.pop();
    draw(&ctx, &mut wb, &mut player, None);
    wb.editing_row = Some((0, String::new()));
    draw(&ctx, &mut wb, &mut player, Some("Replace All"));
    assert_eq!(texts(&wb).len(), 2);
}

/// Older projects, and Replace All with nothing, leave lines without text. The box says
/// "Enter deletes this line".
#[test]
fn enter_deletes_a_line_that_was_already_empty() {
    let (ctx, mut player) = headless();
    let mut wb = bench();
    wb.project.as_mut().unwrap().rows[3].text = String::new();
    draw(&ctx, &mut wb, &mut player, None);
    wb.editing_row = Some((3, String::new()));
    draw(&ctx, &mut wb, &mut player, None);
    let hint = frame(&ctx, &mut wb, &mut player, vec![], Default::default());
    assert!(hint.iter().any(|(t, _)| t.starts_with("Enter deletes this line.")));
    key(&ctx, &mut wb, &mut player, Key::Enter);
    assert_eq!(texts(&wb).len(), 3, "the empty line is still there");
}

#[test]
fn replacing_a_whole_line_with_nothing_leaves_no_empty_line() {
    let mut wb = bench();
    wb.search_query = "bye".into();
    wb.replace_all_matches();
    assert!(!texts(&wb).iter().any(String::is_empty), "{:?}", texts(&wb));
}

#[test]
fn replacing_a_word_with_itself_changes_nothing() {
    let mut wb = bench();
    wb.search_query = "Bob".into();
    wb.replace_with = "Bob".into();
    let before = wb.project.as_ref().unwrap().rows.clone();
    wb.replace_all_matches();
    assert!(before == wb.project.as_ref().unwrap().rows, "the word times are gone");
    assert!(wb.undo_stack.is_empty());
}

#[test]
fn marking_a_reviewed_line_again_keeps_redo() {
    let mut wb = bench();
    wb.apply_row_changes(&[0], None, None, true);
    wb.apply_row_changes(&[3], None, Some("edited".into()), false);
    wb.undo();
    assert_eq!(wb.redo_stack.len(), 1);
    wb.apply_row_changes(&[0], None, None, true);
    assert_eq!((wb.undo_stack.len(), wb.redo_stack.len()), (1, 1), "a click that changed nothing took Redo away");
}

#[test]
fn undoing_a_deleted_line_keeps_the_same_line_selected() {
    let (ctx, mut player) = headless();
    let mut wb = bench();
    draw(&ctx, &mut wb, &mut player, Some("bye"));
    wb.editing_row = Some((0, String::new()));
    wb.commit_edit();
    let selected = |wb: &WorkbenchState| wb.selected_rows.iter().map(|&i| wb.project.as_ref().unwrap().rows[i].text.clone()).collect::<Vec<_>>();
    assert_eq!(selected(&wb), ["bye"]);
    wb.undo();
    assert_eq!(selected(&wb), ["bye"], "Mark Reviewed or Reassign now changes another line");
}

/// The line that plays has its own background and moves the playhead.
#[test]
fn deleting_an_earlier_line_keeps_the_playing_line_marked() {
    let (ctx, mut player) = headless();
    let mut wb = bench();
    player.last_meta = Some(meta(3, "bye"));
    wb.editing_row = Some((0, String::new()));
    wb.commit_edit();
    draw(&ctx, &mut wb, &mut player, None);
    let row = player.last_meta.as_ref().map(|m| m.row_index);
    let marked = row.and_then(|r| wb.project.as_ref().unwrap().rows.get(r)).map(|r| r.text.as_str());
    assert_eq!(marked, Some("bye"));
}

fn meta(row_index: usize, text: &str) -> crate::audio::player::PlaybackMeta {
    crate::audio::player::PlaybackMeta {
        row_index, text_preview: text.into(), ..blank_meta()
    }
}

#[test]
fn another_project_does_not_show_the_line_last_played_in_the_first() {
    let (_, mut player) = headless();
    let mut wb = bench();
    player.last_meta = Some(meta(2, "a line of the first project"));
    let mut other = Project::new_empty("other".into());
    other.rows = vec![row(0.0, 0, "x"), row(1.0, 0, "y"), row(2.0, 0, "z")];
    wb.load_project(other, &mut player);
    assert!(player.last_meta.is_none(), "Replay plays the other project's audio");
}

/// The first of two selected lines is hidden by a filter and was the last one clicked.
#[test]
fn shift_click_works_after_a_filter_hid_the_line_clicked_last() {
    let (ctx, mut player) = headless();
    let mut wb = bench();
    wb.selected_rows = [0, 1].into();
    wb.anchor_row = Some(0);
    wb.filter_speaker = Some(1);
    draw(&ctx, &mut wb, &mut player, None);
    assert_eq!(wb.selected_rows, [1].into());
    let shift = egui::Modifiers::SHIFT;
    let shown = frame(&ctx, &mut wb, &mut player, vec![], shift);
    let pos = shown.iter().filter(|(t, _)| t == "bye").map(|t| t.1).max_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
    let button = |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: shift };
    for events in [vec![egui::Event::PointerMoved(pos)], vec![button(true)], vec![button(false)]] {
        frame(&ctx, &mut wb, &mut player, events, shift);
    }
    assert_eq!(wb.selected_rows, [1, 3].into(), "the click did nothing");
}

/// The box next to Reassign shows the voice of the selected line after a click.
#[test]
fn reassign_shows_the_voice_of_a_line_reached_with_the_keyboard() {
    let (ctx, mut player) = headless();
    let mut wb = bench();
    draw(&ctx, &mut wb, &mut player, Some("Hello Bob"));
    assert_eq!(wb.assign_speaker, 2);
    key(&ctx, &mut wb, &mut player, Key::J);
    assert_eq!(wb.selected_rows, [3].into());
    assert_eq!(wb.assign_speaker, 1, "one press of Reassign gives this line the voice of the line before");
}

/// Regrouping is `ReplaceProject`. A model of what a user expects: names typed after an
/// undoable step survive its undo, as they do for a merge of voices.
#[test]
fn undoing_a_regroup_goes_back_to_the_old_speaker_count() {
    let mut wb = bench();
    let (rows, old_names) = { let p = wb.project.as_mut().unwrap(); p.expected_speakers = 3; (p.rows.clone(), p.names.clone()) };
    let p = wb.project.as_mut().unwrap();
    p.names = vec![String::new(), String::new()].into();
    p.expected_speakers = 2;
    p.rows.iter_mut().for_each(|r| r.speaker %= 2);
    push_undo(&mut wb.undo_stack, EditAction::ReplaceProject { rows: rows.into(), names: old_names, expected: 3, active: 0, assign: 0, filter: None });
    wb.undo();
    assert_eq!(names(&wb).len(), 3);
    assert_eq!(wb.project.as_ref().unwrap().expected_speakers, 3, "Count opens with the number that was undone");
}

pub(super) fn blank_meta() -> crate::audio::player::PlaybackMeta {
    crate::audio::player::PlaybackMeta {
        row_index: 0, start_secs: 0.0, end_secs: 1.0, duration_secs: 1.0, kind_label: String::new(),
        source_label: String::new(), text_preview: String::new(), audio_path: Default::default(), limit_secs: 9.0,
    }
}

pub(super) struct Rng(pub(super) u64);

impl Rng {
    pub(super) fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n.max(1)
    }
}

/// A voice's name is `v<id>r<times renamed>`, so it can be followed wherever its number goes.
pub(super) fn voice(name: &str) -> (usize, usize) {
    let (id, rev) = name[1..].split_once('r').unwrap();
    (id.parse().unwrap(), rev.parse().unwrap())
}

/// What the user sees of each line: its times, words and who says it.
fn seen(wb: &WorkbenchState) -> Vec<(u64, u64, String, usize, bool)> {
    let p = wb.project.as_ref().unwrap();
    p.rows.iter().map(|r| ((r.start * 10.0) as u64, (r.end * 10.0) as u64, r.text.clone(), voice(&p.names[r.speaker]).0, r.needs_review)).collect()
}

/// Every kind of change in any order, with new and renamed voices, changes from an extension
/// and regrouping in between. The model keeps a full copy of the lines after each step.
#[test]
fn model_of_undo_and_redo_with_every_kind_of_change() {
    for case in 0..1500u64 {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (case + 1).wrapping_mul(0x2545_F491_4F6C_DD1D));
        let mut wb = bench();
        let mut ids = 3;
        wb.project.as_mut().unwrap().names = (0..3).map(|i| format!("v{i}r0")).collect();
        let (mut past, mut future) = (Vec::<(Vec<_>, bool)>::new(), Vec::<(Vec<_>, bool)>::new());
        let mut log = Vec::new();
        for step in 0..50 {
            let (n, v) = { let p = wb.project.as_ref().unwrap(); (p.rows.len(), p.names.len()) };
            let before = seen(&wb);
            let old_names = names(&wb).to_vec();
            let steps = wb.undo_stack.len();
            let op = rng.below(14);
            log.push(op);
            let mut regroup = false;
            match op {
                0 if n > 0 => { let i = rng.below(n); wb.editing_row = Some((i, format!("t{step}"))); wb.commit_edit(); }
                1 if n > 0 => { let i = rng.below(n); wb.apply_row_changes(&[i], Some(rng.below(v)), None, false); }
                2 if n > 1 => { wb.selected_rows = (0..n).filter(|_| rng.below(3) == 0).collect(); wb.merge_selected_rows(); }
                3 if v > 1 => { wb.merge_duplicate_speaker(rng.below(v), rng.below(v)); }
                4 => { wb.project.as_mut().unwrap().add_speaker(format!("v{ids}r0")); ids += 1; wb.rebuild_sample_picks(); }
                5 => {
                    let i = rng.below(v);
                    let (id, rev) = voice(&names(&wb)[i]);
                    wb.project.as_mut().unwrap().names[i] = format!("v{id}r{}", rev + 1);
                }
                6 if n > 1 => { wb.editing_row = Some((rng.below(n), String::new())); wb.commit_edit(); }
                7 => { wb.search_query = "b".into(); wb.replace_with = format!("{step}"); wb.replace_all_matches(); wb.search_query.clear(); }
                8 => {
                    // An extension splits a line or adds a voice for one.
                    let (rows, was) = { let p = wb.project.as_ref().unwrap(); (p.rows.clone(), p.names.clone()) };
                    let p = wb.project.as_mut().unwrap();
                    if rng.below(2) == 0 && n > 0 {
                        let i = rng.below(n);
                        p.names.push(format!("v{ids}r0"));
                        ids += 1;
                        p.rows[i].speaker = p.names.len() - 1;
                    } else {
                        p.rows.push(row(100.0 + step as f64, rng.below(v), "added"));
                    }
                    wb.project_edited(rows, was, None);
                }
                9 if rng.below(3) == 0 => {
                    // As the app does when the worker is done.
                    regroup = true;
                    let mut p = wb.project.clone().unwrap();
                    let (rows, was) = (p.rows.clone(), p.names.clone());
                    p.names = (0..2).map(|i| format!("v{}r0", ids + i)).collect();
                    ids += 2;
                    p.rows.iter_mut().for_each(|r| r.speaker = rng.below(2));
                    wb.load_project(p, &mut AudioPlayer::silent());
                    past.clear();
                    push_undo(&mut wb.undo_stack, EditAction::ReplaceProject { rows: rows.into(), expected: was.len(), names: was, active: 0, assign: 0, filter: None });
                }
                10..=11 => {
                    if let Some((want, whole)) = past.pop() {
                        wb.undo().unwrap();
                        assert_eq!(seen(&wb), want, "case {case} step {step}: undo {log:?}");
                        future.push((before, whole));
                        names_survive(&old_names, &wb, whole, &format!("case {case} undo {log:?}"));
                    } else { assert!(wb.undo().is_none()); }
                    continue;
                }
                12 => {
                    if let Some((want, whole)) = future.pop() {
                        wb.redo().unwrap();
                        assert_eq!(seen(&wb), want, "case {case} step {step}: redo {log:?}");
                        past.push((before, whole));
                        names_survive(&old_names, &wb, whole, &format!("case {case} redo {log:?}"));
                    } else { assert!(wb.redo().is_none()); }
                    continue;
                }
                _ => {}
            }
            if wb.undo_stack.len() > steps || regroup {
                past.push((before, regroup));
                future.clear();
            }
            let p = wb.project.as_ref().unwrap();
            assert!(p.rows.iter().all(|r| r.speaker < p.names.len()), "case {case} {log:?}");
        }
    }
}

/// Undo of one step doesn't take back a name typed since, unless every voice was replaced.
fn names_survive(old: &[String], wb: &WorkbenchState, whole: bool, what: &str) {
    if whole { return; }
    for name in names(wb) {
        let (id, rev) = voice(name);
        if let Some(was) = old.iter().map(|n| voice(n)).find(|o| o.0 == id) {
            assert_eq!(rev, was.1, "{what}: a name changed back, {old:?} to {:?}", names(wb));
        }
    }
}

/// Typing a name saves at every key. Prints how long one key takes with a long transcript.
#[test]
#[ignore = "measures"]
fn time_of_one_key_in_a_name_with_50_000_lines() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut player) = headless();
    let mut wb = bench();
    let p = wb.project.as_mut().unwrap();
    p.rows = (0..std::env::var("LINES_").map_or(50_000, |n| n.parse().unwrap())).map(|i| {
        let mut r = row(i as f64 * 2.0, i % 3, "these are about ten words said by one of them");
        r.words = (0..10).map(|w| crate::project::WordTiming { start: i as f64 * 2.0 + w as f64 * 0.2, end: i as f64 * 2.0 + w as f64 * 0.2 + 0.1, text: "words".into(), probability: Some(0.9) }).collect();
        r
    }).collect();
    p.path = Some(dir.path().join("long.verbatim.json"));
    wb.rebuild_sample_picks();
    wb.save_project();
    draw(&ctx, &mut wb, &mut player, None);
    wb.focus_speaker_input = Some(0);
    for _ in 0..3 { frame(&ctx, &mut wb, &mut player, vec![], Default::default()); }
    let mut times = Vec::new();
    for c in ["a", "b", "c", "d", "e"] {
        let start = std::time::Instant::now();
        frame(&ctx, &mut wb, &mut player, vec![egui::Event::Text(c.into())], Default::default());
        times.push(start.elapsed().as_millis());
    }
    // The same in a line, with a pause for a save in the middle, and then Enter.
    wb.editing_row = Some((3, "x".into()));
    for _ in 0..3 { frame(&ctx, &mut wb, &mut player, vec![], Default::default()); }
    let mut line = Vec::new();
    for c in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        std::thread::sleep(std::time::Duration::from_millis(150));
        let start = std::time::Instant::now();
        frame(&ctx, &mut wb, &mut player, vec![egui::Event::Text(c.into())], Default::default());
        line.push(start.elapsed().as_millis());
    }
    let start = std::time::Instant::now();
    key(&ctx, &mut wb, &mut player, Key::Enter);
    println!("a line: {line:?} ms a key, Enter {} ms, now {:?}", start.elapsed().as_millis(), texts(&wb)[3]);
    let start = std::time::Instant::now();
    frame(&ctx, &mut wb, &mut player, vec![], Default::default());
    println!("name now {:?}; {times:?} ms a key, {} ms for a frame without one, file {} MB", names(&wb)[0], start.elapsed().as_millis(), std::fs::metadata(dir.path().join("long.verbatim.json")).unwrap().len() >> 20);
}
