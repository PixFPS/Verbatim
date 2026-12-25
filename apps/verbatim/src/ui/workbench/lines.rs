//! Which line is which. The editor shows and selects lines by their position, and every change
//! that adds, removes or moves lines goes through here, so that what pointed at a line still
//! does afterwards: the selection, the open editor, the start of a Shift click, the line to
//! scroll to and the line that plays.
use super::WorkbenchState;
use crate::audio::player::AudioPlayer;
use crate::project::{new_line_id, LineId, Lines, TranscriptRow};
use std::collections::HashMap;

/// Where the player's line is when it was deleted. Undo may bring it back.
const GONE: usize = usize::MAX - 1;

#[derive(Default)]
pub(super) struct LineIds {
    /// Of each line, by position.
    now: Vec<LineId>,
    /// The same when the player last knew where its line is.
    player: Option<Vec<LineId>>,
    /// The line the player had when it was deleted.
    gone: Option<LineId>,
    /// The line of the last click. The second click of a double-click means the same one, even
    /// if the first moved another line under the pointer.
    pub(super) clicked: Option<LineId>,
}

impl LineIds {
    pub(super) fn numbers(&self) -> &[LineId] {
        &self.now
    }
}

struct Pointers {
    selected: Vec<LineId>,
    anchor: Option<LineId>,
    scroll: Option<LineId>,
    editing: Option<(LineId, String)>,
}

impl WorkbenchState {
    /// Tests and extensions add lines to the project itself, which are new ones then.
    pub(super) fn number_lines(&mut self) {
        let lines = self.project.as_ref().map_or(0, |p| p.rows.len());
        self.number_lines_to(lines);
    }

    fn number_lines_to(&mut self, lines: usize) {
        self.ids.now.resize_with(lines, new_line_id);
    }

    pub(super) fn line_at(&self, row: usize) -> Option<LineId> {
        self.ids.now.get(row).copied()
    }

    pub(super) fn row_of(&self, line: LineId) -> Option<usize> {
        self.ids.now.iter().position(|&id| id == line)
    }

    pub(super) fn rows_by_line(&self) -> HashMap<LineId, usize> {
        self.ids.now.iter().enumerate().map(|(row, &id)| (id, row)).collect()
    }

    /// All lines, to go back to.
    pub(super) fn all_lines(&mut self) -> Lines {
        self.number_lines();
        Lines { rows: self.project.as_ref().map(|p| p.rows.clone()).unwrap_or_default(), ids: self.ids.now.clone() }
    }

    fn pointers(&self) -> Pointers {
        let line = |row: Option<usize>| row.and_then(|row| self.line_at(row));
        Pointers {
            selected: self.selected_rows.iter().filter_map(|&row| self.line_at(row)).collect(),
            anchor: line(self.anchor_row),
            scroll: line(self.scroll_to_row),
            editing: self.editing_row.as_ref().and_then(|(row, typed)| Some((self.line_at(*row)?, typed.clone()))),
        }
    }

    fn point_again(&mut self, to: Pointers, before: Vec<LineId>) {
        let rows = self.rows_by_line();
        let row = |line: Option<LineId>| line.and_then(|line| rows.get(&line).copied());
        let had = to.selected.len();
        self.selected_rows = to.selected.iter().filter_map(|&line| row(Some(line))).collect();
        self.anchor_row = row(to.anchor);
        self.scroll_to_row = row(to.scroll);
        self.editing_row = to.editing.and_then(|(line, typed)| Some((row(Some(line))?, typed)));
        self.ids.player.get_or_insert(before);
        if self.selected_rows.len() != had {
            self.assign_voice_of_selection();
        }
    }

    /// Adds, removes or replaces lines. What `change` leaves in the second list says which
    /// lines there are then.
    pub(super) fn change_lines<R>(&mut self, change: impl FnOnce(&mut Vec<TranscriptRow>, &mut Vec<LineId>) -> R) -> Option<R> {
        self.number_lines();
        let (pointers, before) = (self.pointers(), self.ids.now.clone());
        let done = change(&mut self.project.as_mut()?.rows, &mut self.ids.now);
        self.number_lines();
        if self.ids.now != before {
            self.point_again(pointers, before);
        }
        Some(done)
    }

    /// After someone else changed the project: `now` has where each line went. Returns which
    /// lines there were before.
    pub(super) fn lines_went(&mut self, now: &[Option<usize>]) -> Vec<LineId> {
        self.number_lines_to(now.len());
        let pointers = self.pointers();
        let before = std::mem::take(&mut self.ids.now);
        self.number_lines();
        for (&line, &at) in before.iter().zip(now) {
            if let Some(at) = at {
                self.ids.now[at] = line;
            }
        }
        self.point_again(pointers, before.clone());
        before
    }

    /// Tells the player where its line is now. Runs in every frame and before a line is played.
    pub fn follow_player(&mut self, player: &mut AudioPlayer) {
        let Some(before) = self.ids.player.take() else { return };
        let Some(meta) = &mut player.last_meta else { return };
        let line = if meta.row_index == GONE { self.ids.gone } else { before.get(meta.row_index).copied() };
        let Some(line) = line else { return };
        let row = self.row_of(line);
        meta.row_index = row.unwrap_or(GONE);
        self.ids.gone = row.is_none().then_some(line);
    }

    /// Another project: nothing points at a line, and all lines are new.
    pub(super) fn forget_lines(&mut self) {
        self.ids = LineIds::default();
        self.selected_rows.clear();
        self.anchor_row = None;
        self.scroll_to_row = None;
        self.editing_row = None;
        self.number_lines();
    }

    /// The box beside Reassign has the voice of a selected line, the last one clicked if it can.
    pub(super) fn assign_voice_of_selection(&mut self) {
        let row = self.anchor_row.filter(|row| self.selected_rows.contains(row)).or_else(|| self.selected_rows.first().copied());
        if let Some(line) = row.and_then(|row| self.project.as_ref()?.rows.get(row)) {
            self.assign_speaker = line.speaker;
        }
    }

    pub(super) fn select_row(&mut self, row: usize) {
        self.selected_rows = [row].into();
        self.anchor_row = Some(row);
        self.assign_voice_of_selection();
    }

    /// Selects a line and scrolls to it.
    pub(super) fn go_to_row(&mut self, row: usize) {
        self.select_row(row);
        self.scroll_to_row = Some(row);
    }
}

/// Takes out what is at these places, which are in order. One by one, each would move all that follow.
pub(super) fn take_out<T>(list: &mut Vec<T>, places: &[usize]) {
    let (mut at, mut gone) = (0, places.iter().peekable());
    list.retain(|_| {
        let stays = gone.next_if(|&&place| place == at).is_none();
        at += 1;
        stays
    });
}

#[test]
fn taking_out_many_is_the_same_as_one_by_one() {
    for places in 0..1u32 << 8 {
        let places: Vec<usize> = (0..8).filter(|i| places >> i & 1 == 1).collect();
        let mut one_by_one: Vec<usize> = (0..8).collect();
        let mut at_once = one_by_one.clone();
        places.iter().rev().for_each(|&i| { one_by_one.remove(i); });
        take_out(&mut at_once, &places);
        assert_eq!(at_once, one_by_one);
    }
}
