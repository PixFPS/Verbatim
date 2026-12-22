use crate::audio::player::AudioPlayer;
use crate::project::{format_timestamp, EditAction, Project};
use crate::theme::{
    self, muted, panel_frame, primary_button, sample_button, secondary_button, section_title,
    semibold, speaker_color, status_badge, BORDER, CONTROL, GREEN, INK, MUTED,
    PANEL, PURPLE, ROW_SELECTED, TABLE_HEADER, TABLE_HEADER_TEXT, YELLOW, YELLOW_BG,
};
use crate::ui::components;
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Id, Key, Layout, Margin, RichText,
    ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2,
};
use egui_extras::{Column, TableBuilder};
use std::collections::BTreeSet;

pub struct WorkbenchState {
    pub project: Option<Project>,
    pub save_status: String,
    pub save_ok: bool,
    saved_revision: Option<(std::path::PathBuf, Vec<u8>)>,

    // Speaker roster & sample playback state
    pub active_speaker: usize,
    pub sample_picks: Vec<Vec<usize>>,
    pub sample_cursors: Vec<usize>,
    pub focus_speaker_input: Option<usize>,

    // Filters & search/replace
    pub filter_speaker: Option<usize>,
    pub search_query: String,
    pub only_needs_review: bool,
    pub show_replace: bool,
    pub replace_with: String,

    // Table selection, scrolling & inline editing
    pub selected_rows: BTreeSet<usize>,
    pub anchor_row: Option<usize>,
    pub scroll_to_row: Option<usize>,
    pub editing_row: Option<(usize, String)>,
    pub assign_speaker: usize,

    // Undo / Redo stacks
    pub undo_stack: Vec<EditAction>,
    pub redo_stack: Vec<EditAction>,
}

impl Default for WorkbenchState {
    fn default() -> Self {
        Self {
            project: None,
            save_status: String::new(),
            save_ok: true,
            saved_revision: None,
            active_speaker: 0,
            sample_picks: Vec::new(),
            sample_cursors: Vec::new(),
            focus_speaker_input: None,
            filter_speaker: None,
            search_query: String::new(),
            only_needs_review: false,
            show_replace: false,
            replace_with: String::new(),
            selected_rows: BTreeSet::new(),
            anchor_row: None,
            scroll_to_row: None,
            editing_row: None,
            assign_speaker: 0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }
}

pub enum WorkbenchAction {
    None,
    OpenNewRecording,
    OpenProjectDialog,
    OpenVoiceCount,
    CloseProject,
    DeleteProject,
    StatusMessage(String),
}

impl WorkbenchState {
    pub fn load_project(&mut self, project: Project, player: &mut AudioPlayer) {
        player.stop();
        let n = project.names.len().max(1);
        let picks = (0..n).map(|i| project.suggest_samples(i)).collect();
        let first_unnamed = project
            .names
            .iter()
            .position(|s| s.trim().is_empty())
            .unwrap_or(0);

        self.saved_revision = project.revision().ok();
        self.project = Some(project);
        self.sample_picks = picks;
        self.sample_cursors = vec![0; n];
        self.active_speaker = first_unnamed;
        self.assign_speaker = first_unnamed;
        self.filter_speaker = None;
        self.search_query.clear();
        self.only_needs_review = false;
        self.selected_rows.clear();
        self.anchor_row = None;
        self.editing_row = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.save_status = "Saved locally".to_string();
        self.save_ok = true;
    }

    pub fn rebuild_sample_picks(&mut self) {
        let Some(proj) = &self.project else {
            return;
        };
        let n = proj.names.len();
        self.sample_picks = (0..n).map(|i| proj.suggest_samples(i)).collect();
        self.sample_cursors.resize(n, 0);
    }

    pub fn save_project(&mut self) -> bool {
        let Some(proj) = &self.project else {
            return true;
        };
        if proj.path.is_none() {
            return true;
        }
        // Compare with what we loaded, not a re-encoding of a legacy file.
        // Closing an untouched project must not rotate backups or undo external edits.
        let revision = proj.revision().ok();
        if revision.is_some() && self.saved_revision == revision {
            self.save_ok = true;
            self.save_status = "Saved locally".into();
            return true;
        }
        match proj.save() {
            Ok(()) => {
                self.saved_revision = revision;
                self.save_status = "Saved locally".to_string();
                self.save_ok = true;
                true
            }
            Err(e) => {
                self.save_status = format!("Save failed: {e}");
                self.save_ok = false;
                false
            }
        }
    }

    /// Reassign, Mark Reviewed and Merge act on the selection, so drop lines a filter hides.
    /// Then select the first line shown, so those actions are ready to use.
    fn select_only_shown_rows(&mut self) {
        let shown = self.filtered_indices();
        self.selected_rows.retain(|r| shown.binary_search(r).is_ok());
        if let (true, Some(&first)) = (self.selected_rows.is_empty(), shown.first()) {
            self.selected_rows.insert(first);
            self.anchor_row = Some(first);
            self.assign_speaker = self.project.as_ref().map_or(0, |p| p.rows[first].speaker);
        }
    }

    /// Saves the line being typed, if it changed.
    pub fn commit_edit(&mut self) -> Option<String> {
        let (row, text) = self.editing_row.take()?;
        let text = text.trim();
        let old = &self.project.as_ref()?.rows.get(row)?.text;
        if text.is_empty() || text == old.trim() {
            return None;
        }
        self.apply_row_changes(&[row], None, Some(text.to_string()), false)
    }

    /// For closing, switching projects and quitting.
    pub fn save_before_leaving(&mut self) -> bool {
        self.commit_edit();
        self.save_project()
    }

    fn filtered_indices(&self) -> Vec<usize> {
        let Some(proj) = &self.project else {
            return Vec::new();
        };
        let q = self.search_query.trim().to_lowercase();
        proj.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                if let Some(spk) = self.filter_speaker {
                    if r.speaker != spk {
                        return false;
                    }
                }
                if self.only_needs_review && !r.needs_review {
                    return false;
                }
                if !q.is_empty() {
                    let ts = format_timestamp(r.start);
                    if !r.text.to_lowercase().contains(&q) && !ts.contains(&q) {
                        return false;
                    }
                }
                true
            })
            .map(|(i, _)| i)
            .collect()
    }

    pub fn play_sample(&mut self, speaker_idx: usize, player: &mut AudioPlayer) -> Option<String> {
        self.active_speaker = speaker_idx;
        self.filter_speaker = Some(speaker_idx);
        self.only_needs_review = false;
        self.search_query.clear();
        self.focus_speaker_input = Some(speaker_idx);

        let candidates = self.sample_picks.get(speaker_idx).cloned().unwrap_or_default();
        if candidates.is_empty() {
            return Some("No lines assigned to this voice.".to_string());
        }
        let cursor = self.sample_cursors.get_mut(speaker_idx)?;
        let n = *cursor % candidates.len();
        let row_idx = candidates[n];
        *cursor += 1;

        self.selected_rows.clear();
        self.selected_rows.insert(row_idx);
        self.anchor_row = Some(row_idx);
        self.scroll_to_row = Some(row_idx);

        self.play_row(
            row_idx,
            9.0,
            format!("Sample {} of {}", n + 1, candidates.len()),
            player,
        )
    }

    pub fn play_selected(&mut self, player: &mut AudioPlayer) -> Option<String> {
        let row_idx = self.selected_rows.iter().next().copied()?;
        self.play_row(row_idx, 20.0, "Line".to_string(), player)
    }

    fn play_row(
        &self,
        row_idx: usize,
        limit_secs: f64,
        kind: String,
        player: &mut AudioPlayer,
    ) -> Option<String> {
        let proj = self.project.as_ref()?;
        let row = proj.rows.get(row_idx)?;
        let Some(audio_path) = proj.resolve_audio_path(&row.source) else {
            return Some(format!(
                "Audio file for track '{}' not found beside this project.",
                row.source
            ));
        };
        if let Err(e) = player.play_segment(
            &audio_path,
            row_idx,
            row.start,
            row.end,
            limit_secs,
            kind,
            row.source.to_uppercase(),
            row.text.chars().take(140).collect(),
        ) {
            return Some(format!("Audio playback error: {e}"));
        }
        None
    }

    pub fn apply_row_changes(
        &mut self,
        ids: &[usize],
        new_speaker: Option<usize>,
        new_text: Option<String>,
        mark_checked: bool,
    ) -> Option<String> {
        if ids.is_empty() {
            return Some("Select one or more transcript lines first.".to_string());
        }
        let proj = self.project.as_mut()?;
        let mut prev = Vec::new();
        for &k in ids {
            if let Some(row) = proj.rows.get_mut(k) {
                prev.push((k, row.clone()));
                if let Some(spk) = new_speaker {
                    row.speaker = spk;
                    row.needs_review = false;
                }
                if let Some(ref txt) = new_text {
                    if row.text != *txt {
                        row.text = txt.clone();
                        // Word timings describe the old text.
                        row.words.clear();
                    }
                }
                if mark_checked {
                    row.needs_review = false;
                }
            }
        }
        if !prev.is_empty() {
            push_undo(&mut self.undo_stack, EditAction::UpdateRows(prev));
            self.redo_stack.clear();
            self.rebuild_sample_picks();
            self.save_project();
            return Some(format!("Updated {} line(s).", ids.len()));
        }
        None
    }

    pub fn merge_selected_rows(&mut self) -> Option<String> {
        self.commit_edit();
        if self.selected_rows.len() < 2 {
            return Some("Select 2 or more lines to merge.".to_string());
        }
        let proj = self.project.as_mut()?;
        let ids: Vec<usize> = self
            .selected_rows
            .iter()
            .copied()
            .filter(|&i| i < proj.rows.len())
            .collect();
        if ids.len() < 2 {
            return Some("Select 2 or more lines to merge.".to_string());
        }
        push_undo(&mut self.undo_stack, EditAction::ReplaceAllRows(proj.rows.clone()));
        self.redo_stack.clear();

        let first = ids[0];
        let mut combined_text = String::new();
        let mut end = proj.rows[first].end;
        // An edited line has no word timings. Partial ones would lose its text when regrouping.
        let (mut words, mut timed) = (Vec::new(), true);
        for &idx in &ids {
            if let Some(r) = proj.rows.get(idx) {
                if !combined_text.is_empty() {
                    combined_text.push(' ');
                }
                combined_text.push_str(r.text.trim());
                end = end.max(r.end);
                timed &= !r.words.is_empty() || r.text.trim().is_empty();
                words.extend_from_slice(&r.words);
            }
        }
        proj.rows[first].text = combined_text;
        proj.rows[first].end = end;
        proj.rows[first].words = if timed { words } else { Vec::new() };
        proj.rows[first].needs_review = false;

        for &idx in ids.iter().skip(1).rev() {
            if idx < proj.rows.len() {
                proj.rows.remove(idx);
            }
        }

        self.selected_rows.clear();
        self.selected_rows.insert(first);
        self.anchor_row = Some(first);
        self.editing_row = None;
        self.rebuild_sample_picks();
        self.save_project();
        Some(format!("Merged {} lines into one.", ids.len()))
    }

    pub fn merge_duplicate_speaker(&mut self, dup_idx: usize, target_idx: usize) -> Option<String> {
        let proj = self.project.as_mut()?;
        if dup_idx == target_idx || dup_idx >= proj.names.len() || target_idx >= proj.names.len() {
            return None;
        }
        push_undo(&mut self.undo_stack, EditAction::ReplaceProject {
            rows: proj.rows.clone(),
            names: proj.names.clone(),
            active: self.active_speaker,
            assign: self.assign_speaker,
            filter: self.filter_speaker,
        });
        self.redo_stack.clear();

        let target_name = proj.speaker_label(target_idx);
        let new_target = if target_idx > dup_idx {
            target_idx - 1
        } else {
            target_idx
        };
        let mut moved = 0usize;
        for row in &mut proj.rows {
            if row.speaker == dup_idx {
                row.speaker = new_target;
                moved += 1;
            } else if row.speaker > dup_idx {
                row.speaker -= 1;
            }
        }
        proj.names.remove(dup_idx);
        let remap = |index: usize| {
            if index == dup_idx {
                new_target
            } else if index > dup_idx {
                index - 1
            } else {
                index
            }
        };
        self.active_speaker = remap(self.active_speaker);
        self.assign_speaker = remap(self.assign_speaker);
        self.filter_speaker = self.filter_speaker.map(remap);
        self.focus_speaker_input = None;
        self.rebuild_sample_picks();
        self.save_project();
        Some(format!(
            "Merged {} line(s) into {} (#{:02}).",
            moved,
            target_name,
            new_target + 1
        ))
    }

    pub fn undo(&mut self) -> Option<String> {
        self.commit_edit();
        let action = self.undo_stack.pop()?;
        let proj = self.project.as_mut()?;
        match action {
            EditAction::UpdateRows(old_rows) => {
                let mut redo_rows = Vec::new();
                for (k, old_row) in old_rows {
                    if let Some(cur) = proj.rows.get_mut(k) {
                        redo_rows.push((k, cur.clone()));
                        *cur = old_row;
                    }
                }
                self.redo_stack.push(EditAction::UpdateRows(redo_rows));
            }
            EditAction::ReplaceAllRows(old_all) => {
                let cur_all = std::mem::replace(&mut proj.rows, old_all);
                self.redo_stack.push(EditAction::ReplaceAllRows(cur_all));
            }
            EditAction::ReplaceProject { rows, names, active, assign, filter } => {
                self.focus_speaker_input = None;
                let cur_rows = std::mem::replace(&mut proj.rows, rows);
                let cur_names = std::mem::replace(&mut proj.names, names);
                self.redo_stack.push(EditAction::ReplaceProject {
                    rows: cur_rows,
                    names: cur_names,
                    active: std::mem::replace(&mut self.active_speaker, active),
                    assign: std::mem::replace(&mut self.assign_speaker, assign),
                    filter: std::mem::replace(&mut self.filter_speaker, filter),
                });
            }
        }
        let row_len = proj.rows.len();
        let name_len = proj.names.len().max(1);
        self.selected_rows.retain(|&i| i < row_len);
        if let Some(a) = self.anchor_row {
            if a >= row_len {
                self.anchor_row = row_len.checked_sub(1);
            }
        }
        self.editing_row = None;
        if self.active_speaker >= name_len {
            self.active_speaker = name_len - 1;
        }
        if self.assign_speaker >= name_len {
            self.assign_speaker = name_len - 1;
        }
        self.rebuild_sample_picks();
        self.save_project();
        Some("Undid last edit.".to_string())
    }

    pub fn redo(&mut self) -> Option<String> {
        self.commit_edit();
        let action = self.redo_stack.pop()?;
        let proj = self.project.as_mut()?;
        match action {
            EditAction::UpdateRows(rows) => {
                let mut undo_rows = Vec::new();
                for (k, next_row) in rows {
                    if let Some(cur) = proj.rows.get_mut(k) {
                        undo_rows.push((k, cur.clone()));
                        *cur = next_row;
                    }
                }
                self.undo_stack.push(EditAction::UpdateRows(undo_rows));
            }
            EditAction::ReplaceAllRows(next_all) => {
                let cur_all = std::mem::replace(&mut proj.rows, next_all);
                self.undo_stack.push(EditAction::ReplaceAllRows(cur_all));
            }
            EditAction::ReplaceProject { rows, names, active, assign, filter } => {
                self.focus_speaker_input = None;
                let cur_rows = std::mem::replace(&mut proj.rows, rows);
                let cur_names = std::mem::replace(&mut proj.names, names);
                self.undo_stack.push(EditAction::ReplaceProject {
                    rows: cur_rows,
                    names: cur_names,
                    active: std::mem::replace(&mut self.active_speaker, active),
                    assign: std::mem::replace(&mut self.assign_speaker, assign),
                    filter: std::mem::replace(&mut self.filter_speaker, filter),
                });
            }
        }
        let row_len = proj.rows.len();
        let name_len = proj.names.len().max(1);
        self.selected_rows.retain(|&i| i < row_len);
        if let Some(a) = self.anchor_row {
            if a >= row_len {
                self.anchor_row = row_len.checked_sub(1);
            }
        }
        self.editing_row = None;
        if self.active_speaker >= name_len {
            self.active_speaker = name_len - 1;
        }
        if self.assign_speaker >= name_len {
            self.assign_speaker = name_len - 1;
        }
        self.rebuild_sample_picks();
        self.save_project();
        Some("Redid edit.".to_string())
    }

    pub fn replace_all_matches(&mut self) -> Option<String> {
        self.commit_edit();
        let needle = self.search_query.trim().to_string();
        if needle.is_empty() {
            return Some("Enter search text first.".to_string());
        }
        let replacement = self.replace_with.clone();
        // Only touch lines the current voice and review filters show.
        let visible = self.filtered_indices();
        let proj = self.project.as_mut()?;
        let mut changed = Vec::new();
        for idx in visible {
            let row = &mut proj.rows[idx];
            if row.text.contains(&needle) {
                changed.push((idx, row.clone()));
                row.text = row.text.replace(&needle, &replacement);
                row.words.clear();
            }
        }
        let count = changed.len();
        if count > 0 {
            push_undo(&mut self.undo_stack, EditAction::UpdateRows(changed));
            self.redo_stack.clear();
            self.save_project();
            Some(format!("Replaced text in {count} line(s)."))
        } else {
            Some("No exact matches in the lines shown. Replace matches capitals exactly.".to_string())
        }
    }

    pub fn show(&mut self, ui: &mut Ui, player: &mut AudioPlayer) -> WorkbenchAction {
        let mut action = WorkbenchAction::None;

        // Keyboard shortcuts when not editing text
        let text_focused = ui.ctx().wants_keyboard_input();
        if !text_focused && self.project.is_some() {
            if ui.input(|i| i.key_pressed(Key::Space)) {
                if player.is_playing() {
                    player.stop();
                } else if let Some(msg) = self.play_selected(player) {
                    action = WorkbenchAction::StatusMessage(msg);
                }
            }
            if ui.input(|i| i.key_pressed(Key::J) || i.key_pressed(Key::ArrowDown)) {
                let filtered = self.filtered_indices();
                if !filtered.is_empty() {
                    let cur = self.selected_rows.iter().next().copied();
                    let next_pos = cur
                        .and_then(|c| filtered.iter().position(|&r| r == c))
                        .map(|p| (p + 1).min(filtered.len() - 1))
                        .unwrap_or(0);
                    let next_row = filtered[next_pos];
                    self.selected_rows.clear();
                    self.selected_rows.insert(next_row);
                    self.anchor_row = Some(next_row);
                    self.scroll_to_row = Some(next_row);
                }
            }
            if ui.input(|i| i.key_pressed(Key::K) || i.key_pressed(Key::ArrowUp)) {
                let filtered = self.filtered_indices();
                if !filtered.is_empty() {
                    let cur = self.selected_rows.iter().next().copied();
                    let prev_pos = cur
                        .and_then(|c| filtered.iter().position(|&r| r == c))
                        .map(|p| p.saturating_sub(1))
                        .unwrap_or(0);
                    let prev_row = filtered[prev_pos];
                    self.selected_rows.clear();
                    self.selected_rows.insert(prev_row);
                    self.anchor_row = Some(prev_row);
                    self.scroll_to_row = Some(prev_row);
                }
            }
            if ui.input(|i| i.key_pressed(Key::N)) {
                if let Some(proj) = &self.project {
                    let filtered = self.filtered_indices();
                    let cur = self.selected_rows.iter().next().copied().unwrap_or(0);
                    let next_rev = filtered
                        .iter()
                        .copied()
                        .find(|&r| r > cur && proj.rows[r].needs_review)
                        .or_else(|| {
                            filtered
                                .iter()
                                .copied()
                                .find(|&r| proj.rows[r].needs_review)
                        });
                    if let Some(r) = next_rev {
                        self.selected_rows.clear();
                        self.selected_rows.insert(r);
                        self.anchor_row = Some(r);
                        self.scroll_to_row = Some(r);
                    }
                }
            }
            if ui.input(|i| i.modifiers.command && i.key_pressed(Key::Z)) {
                if let Some(msg) = self.undo() {
                    action = WorkbenchAction::StatusMessage(msg);
                }
            }
            if ui.input(|i| i.modifiers.command && i.key_pressed(Key::Y)) {
                if let Some(msg) = self.redo() {
                    action = WorkbenchAction::StatusMessage(msg);
                }
            }
        }

        if self.project.is_none() {
            return self.show_empty_state(ui);
        }

        // Full-bleed studio workbench
        self.select_only_shown_rows();

        // Two equal-height rounded cards with fluid workspace split
        let avail = ui.available_size();
        let pane_h = (avail.y - 10.0).max(320.0);
        let left_w = (avail.x * 0.27).clamp(320.0, 380.0);
        let right_w = (avail.x - left_w - 16.0).max(400.0);

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;

            ui.allocate_ui_with_layout(
                Vec2::new(left_w, pane_h),
                Layout::top_down(Align::Min),
                |ui| {
                    panel_frame().show(ui, |ui| {
                        ui.set_width(left_w - 34.0);
                        ui.set_min_height(pane_h - 34.0);
                        ui.set_max_height(pane_h - 34.0);
                        if let Some(a) = self.show_speakers_pane(ui, player) {
                            action = a;
                        }
                    });
                },
            );

            ui.allocate_ui_with_layout(
                Vec2::new(right_w, pane_h),
                Layout::top_down(Align::Min),
                |ui| {
                    panel_frame().show(ui, |ui| {
                        ui.set_width(right_w - 34.0);
                        ui.set_max_width(right_w - 34.0);
                        ui.set_min_height(pane_h - 34.0);
                        ui.set_max_height(pane_h - 34.0);
                        if let Some(a) = self.show_transcript_pane(ui, player) {
                            action = a;
                        }
                    });
                },
            );
        });

        action
    }

    fn show_empty_state(&self, ui: &mut Ui) -> WorkbenchAction {
        let mut action = WorkbenchAction::None;
        components::empty_state(
            ui,
            "No Project Open",
            "Drop an audio or video file anywhere in this window, start a new transcription, or open an existing Verbatim or VoiceDesk (.vdesk) project.",
            |ui| {
                ui.horizontal(|ui| {
                    let pad = ((ui.available_width() - 252.0) * 0.5).max(0.0);
                    ui.add_space(pad);
                    if ui.add(primary_button("New Recording")).clicked() {
                        action = WorkbenchAction::OpenNewRecording;
                    }
                    if ui.add(secondary_button("Open Project")).clicked() {
                        action = WorkbenchAction::OpenProjectDialog;
                    }
                });
            },
        );
        action
    }

    fn show_speakers_pane(
        &mut self,
        ui: &mut Ui,
        player: &mut AudioPlayer,
    ) -> Option<WorkbenchAction> {
        let mut out_action = None;
        let (named, total) = {
            let p = self.project.as_ref()?;
            (p.named_speaker_count(), p.names.len())
        };

        // Header (Count + + Voice placed right beside what they change)
        ui.horizontal(|ui| {
            ui.label(section_title("Speakers"));
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("{named}/{total}"))
                    .monospace()
                    .size(12.0)
                    .color(MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(secondary_button("+ Voice").min_size(Vec2::new(0.0, 28.0)))
                    .on_hover_text("Add an extra speaker slot manually")
                    .clicked()
                {
                    if let Some(p) = self.project.as_mut() {
                        p.add_speaker(String::new());
                    }
                    self.rebuild_sample_picks();
                    self.save_project();
                }
                if ui
                    .add(secondary_button("Count").min_size(Vec2::new(0.0, 28.0)))
                    .on_hover_text("Separate speakers again with a different number of voices. Rebuilds every line from the original transcript, replacing your edits.")
                    .clicked()
                {
                    out_action = Some(WorkbenchAction::OpenVoiceCount);
                }
            });
        });
        ui.add_space(2.0);
        ui.label(muted(
            "Play samples to check each voice. Press Enter after naming to advance.",
        ));
        ui.add_space(8.0);

        // Scrollable speaker list (transport moved to docked studio bar — full height for speakers!)
        let list_height = (ui.available_height() - 8.0).max(160.0);
        let mut trigger_sample: Option<usize> = None;
        let mut trigger_filter_only: Option<usize> = None;
        let mut trigger_next_after: Option<usize> = None;
        let mut trigger_merge_dup: Option<(usize, usize)> = None;
        let mut changed_name = false;

        // Precompute duplicate speaker names (matches first earlier speaker with identical trimmed lowercase name)
        let dup_targets: Vec<Option<usize>> = {
            let names = &self.project.as_ref().unwrap().names;
            let mut first_seen: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            names
                .iter()
                .enumerate()
                .map(|(idx, raw)| {
                    let key = raw.trim().to_lowercase();
                    if key.is_empty() {
                        None
                    } else if let Some(&first_idx) = first_seen.get(&key) {
                        Some(first_idx)
                    } else {
                        first_seen.insert(key, idx);
                        None
                    }
                })
                .collect()
        };

        ScrollArea::vertical()
            .id_salt("speaker_roster_scroll")
            .max_height(list_height)
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
            .show(ui, |ui| {
                let row_inner_w = (ui.available_width() - 16.0).max(240.0);
                let n = self.project.as_ref().map(|p| p.names.len()).unwrap_or(0);
                for i in 0..n {
                    let is_active = self.active_speaker == i;
                    let col = speaker_color(i);
                    let line_count = self.sample_picks.get(i).map(|v| v.len()).unwrap_or(0);
                    let dup_target = dup_targets.get(i).copied().flatten();

                    let row_frame = egui::Frame::new()
                        .fill(if is_active {
                            ROW_SELECTED
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(6, 3));

                    let resp_frame = row_frame.show(ui, |ui| {
                        ui.set_width(row_inner_w);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                // 01, 02 tabular monospace index
                                ui.add_sized(
                                    [24.0, 30.0],
                                    egui::Label::new(
                                        RichText::new(format!("{:02}", i + 1))
                                            .monospace()
                                            .size(13.0)
                                            .color(col),
                                    ),
                                );

                                // Exact fixed input width — same on EVERY row (no duplicate column!)
                                let input_w = (row_inner_w - 24.0 - 32.0 - 42.0 - 22.0).max(90.0);
                                let input_id = Id::new(("speaker_name_input", i));
                                let name_val = &mut self.project.as_mut().unwrap().names[i];
                                let resp = ui.scope(|ui| {
                                    if dup_target.is_some() {
                                        ui.visuals_mut().widgets.inactive.bg_stroke =
                                            Stroke::new(1.0_f32, theme::WARN_BORDER);
                                    }
                                    ui.add_sized(
                                        [input_w, 30.0],
                                        TextEdit::singleline(name_val)
                                            .id(input_id)
                                            .hint_text(format!("Voice {:02}", i + 1))
                                            .char_limit(60)
                                            .margin(Margin::symmetric(8, 5)),
                                    )
                                }).inner;
                                if self.focus_speaker_input == Some(i) {
                                    resp.request_focus();
                                    self.focus_speaker_input = None;
                                }
                                if resp.changed() {
                                    self.active_speaker = i;
                                    changed_name = true;
                                }
                                if resp.lost_focus() && ui.input(|inp| inp.key_pressed(Key::Enter)) {
                                    trigger_next_after = Some(i);
                                }

                                // Calm ghost vector play button (28x28 hit area, crisp 11px vector triangle)
                                let is_playing_this = player.is_playing() && self.active_speaker == i;
                                let (play_rect, play_resp) =
                                    ui.allocate_exact_size(Vec2::new(28.0, 28.0), Sense::click());
                                if is_playing_this {
                                    ui.painter().rect_filled(play_rect, 7.0, theme::SAMPLE_BG);
                                } else if play_resp.hovered() {
                                    ui.painter().rect_filled(play_rect, 7.0, theme::HOVER);
                                }
                                crate::paint::paint_play(
                                    ui.painter(),
                                    play_rect.center(),
                                    11.0,
                                    if is_playing_this || play_resp.hovered() {
                                        GREEN
                                    } else {
                                        theme::MUTED
                                    },
                                );
                                if play_resp.on_hover_text("Play sample").clicked() {
                                    trigger_sample = Some(i);
                                }

                                // Clickable tabular line count
                                let cnt_resp = ui
                                    .add_sized(
                                        [42.0, 30.0],
                                        egui::Button::new(
                                            RichText::new(line_count.to_string())
                                                .monospace()
                                                .size(12.5)
                                                .color(if self.filter_speaker == Some(i) {
                                                    PURPLE
                                                } else {
                                                    MUTED
                                                }),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE),
                                    )
                                    .on_hover_text("Show all lines for this speaker");
                                if cnt_resp.clicked() {
                                    trigger_filter_only = Some(i);
                                }
                            });

                            // Clean 12px inline duplicate hint + purple Merge action (no stray trailing dot!)
                            if let Some(target_idx) = dup_target {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    ui.add_space(25.0);
                                    let (dot_r, _) = ui.allocate_exact_size(
                                        Vec2::splat(8.0),
                                        Sense::hover(),
                                    );
                                    ui.painter().circle_filled(dot_r.center(), 3.0, YELLOW);
                                    ui.label(
                                        RichText::new(format!("Sounds like {:02} ·", target_idx + 1))
                                            .size(11.5)
                                            .color(theme::INK_3),
                                    );
                                    let link = egui::Button::new(
                                        RichText::new("Merge")
                                            .size(11.5)
                                            .color(PURPLE),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::NONE)
                                    .min_size(Vec2::new(0.0, 18.0));
                                    if ui
                                        .add(link)
                                        .on_hover_text(format!(
                                            "Merge all lines from {:02} into {:02}",
                                            i + 1,
                                            target_idx + 1
                                        ))
                                        .clicked()
                                    {
                                        trigger_merge_dup = Some((i, target_idx));
                                    }
                                });
                            }
                        });
                    });

                    // Left 3px purple accent bar only on active speaker (no yellow borders!)
                    if is_active {
                        let r = resp_frame.response.rect;
                        let bar = egui::Rect::from_min_size(
                            egui::pos2(r.left(), r.top() + 3.0),
                            Vec2::new(3.0, (r.height() - 6.0).max(4.0)),
                        );
                        ui.painter().rect_filled(bar, 1.5, PURPLE);
                    }
                    ui.add_space(2.0);
                }
            });

        if changed_name {
            self.save_project();
        }
        if let Some((dup_i, target_i)) = trigger_merge_dup {
            if let Some(msg) = self.merge_duplicate_speaker(dup_i, target_i) {
                out_action = Some(WorkbenchAction::StatusMessage(msg));
            }
        }
        if let Some(i) = trigger_filter_only {
            self.active_speaker = i;
            self.filter_speaker = Some(i);
            self.only_needs_review = false;
            self.search_query.clear();
        }
        if let Some(i) = trigger_sample {
            if let Some(msg) = self.play_sample(i, player) {
                out_action = Some(WorkbenchAction::StatusMessage(msg));
            }
        }
        if let Some(i) = trigger_next_after {
            self.save_project();
            let n = self.project.as_ref().map(|p| p.names.len()).unwrap_or(1);
            if i + 1 < n {
                if let Some(msg) = self.play_sample(i + 1, player) {
                    out_action = Some(WorkbenchAction::StatusMessage(msg));
                }
            } else {
                player.stop();
                self.filter_speaker = None;
                out_action = Some(WorkbenchAction::StatusMessage(
                    "End of roster. Review any line or export.".to_string(),
                ));
            }
        }

        out_action
    }

    fn show_transcript_pane(
        &mut self,
        ui: &mut Ui,
        player: &mut AudioPlayer,
    ) -> Option<WorkbenchAction> {
        let mut out_action = None;
        let filtered = self.filtered_indices();
        let (title, total_rows, review_count, model_badge, lang_badge, speaker_labels) = {
            let p = self.project.as_ref()?;
            let labels: Vec<String> = (0..p.names.len()).map(|i| p.speaker_label(i)).collect();
            (
                p.title.clone(),
                p.rows.len(),
                p.review_count(),
                p.model_name.clone(),
                p.language.clone(),
                labels,
            )
        };

        // Top Title, Muted Save State & Line Counter
        ui.horizontal(|ui| {
            ui.label(section_title(&title));
            if !self.save_status.is_empty() {
                ui.label(
                    RichText::new(if self.save_ok { "· Saved" } else { &self.save_status })
                        .size(12.5)
                        .color(if self.save_ok { MUTED } else { theme::RED }),
                );
            }
            if let Some(lang) = &lang_badge {
                status_badge(ui, &lang.to_uppercase(), MUTED, CONTROL);
            }
            let _ = &model_badge;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(components::ghost_button("Delete", theme::RED))
                    .on_hover_text("Move this project to the Recycle Bin")
                    .clicked()
                {
                    out_action = Some(WorkbenchAction::DeleteProject);
                }
                if ui
                    .add(components::ghost_button("Close", MUTED))
                    .on_hover_text("Save and close this project")
                    .clicked()
                {
                    out_action = Some(WorkbenchAction::CloseProject);
                }
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!("{} / {} lines", filtered.len(), total_rows))
                        .monospace()
                        .size(12.5)
                        .color(MUTED),
                );
            });
        });

        ui.add_space(6.0);

        // Filter & Search Toolbar
        ui.horizontal(|ui| {
            let filter_label = match self.filter_speaker {
                None => "All Speakers".to_string(),
                Some(i) => speaker_labels
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| format!("Voice {:02}", i + 1)),
            };
            egui::ComboBox::from_id_salt("workbench_speaker_filter")
                .width(155.0)
                .selected_text(filter_label)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filter_speaker, None, "All Speakers");
                    for (i, lbl) in speaker_labels.iter().enumerate() {
                        ui.selectable_value(
                            &mut self.filter_speaker,
                            Some(i),
                            RichText::new(lbl).color(speaker_color(i)),
                        );
                    }
                });

            let right_controls_reserve = if review_count > 0 { 354.0_f32 } else { 294.0_f32 };
            let search_w = (ui.available_width() - right_controls_reserve).max(120.0);
            ui.add_sized(
                [search_w, 34.0],
                TextEdit::singleline(&mut self.search_query)
                    .hint_text(RichText::new("Find words or 00:12:34").color(theme::INK_3))
                    .margin(Margin::symmetric(10, 7)),
            );

            // Needs Review toggle chip
            let rev_text = if review_count > 0 {
                format!("Needs Review ({review_count})")
            } else {
                "Needs Review".to_string()
            };
            let rev_btn = egui::Button::new(
                RichText::new(rev_text)
                    .size(13.0)
                    .color(if self.only_needs_review { YELLOW } else { INK }),
            )
            .fill(if self.only_needs_review { YELLOW_BG } else { CONTROL })
            .stroke(Stroke::new(
                1.0_f32,
                if self.only_needs_review {
                    YELLOW
                } else {
                    theme::CONTROL_BORDER
                },
            ))
            .corner_radius(CornerRadius::same(theme::CONTROL_RADIUS))
            .min_size(Vec2::new(0.0, 34.0));
            if ui
                .add(rev_btn)
                .on_hover_text("Filter to overlapping speech or uncertain speaker boundaries")
                .clicked()
            {
                self.only_needs_review = !self.only_needs_review;
            }

            if ui
                .add(secondary_button("Replace").min_size(Vec2::new(0.0, 34.0)))
                .on_hover_text("Toggle Find & Replace")
                .clicked()
            {
                self.show_replace = !self.show_replace;
            }

            if ui
                .add(secondary_button("Clear").min_size(Vec2::new(0.0, 34.0)))
                .clicked()
            {
                self.filter_speaker = None;
                self.search_query.clear();
                self.only_needs_review = false;
            }
        });

        // Optional Find & Replace bar
        if self.show_replace {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(muted("Replace with:"));
                ui.add_sized(
                    [240.0, 32.0],
                    TextEdit::singleline(&mut self.replace_with)
                        .hint_text("Replacement text")
                        .margin(Margin::symmetric(8, 6)),
                );
                if ui
                    .add(secondary_button("Replace All").min_size(Vec2::new(0.0, 32.0)))
                    .clicked()
                {
                    if let Some(msg) = self.replace_all_matches() {
                        out_action = Some(WorkbenchAction::StatusMessage(msg));
                    }
                }
            });
        }

        // Interactive Speaker Activity Timeline (8px pill with playhead & click-to-jump)
        if let Some(proj) = &self.project {
            ui.add_space(6.0);
            let active_time = player
                .last_meta
                .as_ref()
                .and_then(|m| proj.rows.get(m.row_index))
                .map(|r| r.start)
                .or_else(|| {
                    self.selected_rows
                        .iter()
                        .next()
                        .and_then(|&idx| proj.rows.get(idx))
                        .map(|r| r.start)
                });
            if let Some(jump_t) = crate::paint::speaker_timeline(ui, proj, active_time) {
                let distance = |r: usize| (proj.rows[r].start - jump_t).abs();
                if let Some(nearest_idx) = filtered.iter().copied()
                    .min_by(|&a, &b| distance(a).total_cmp(&distance(b)))
                {
                    self.selected_rows.clear();
                    self.selected_rows.insert(nearest_idx);
                    self.anchor_row = Some(nearest_idx);
                    self.scroll_to_row = Some(nearest_idx);
                }
            }
        }

        ui.add_space(8.0);

        // Virtualized Transcript Table (exact height so action bar + keycap row stay INSIDE the closed right panel!)
        let table_height = (ui.available_height() - 134.0).max(160.0);
        let mut clicked_row: Option<(usize, bool, bool)> = None; // (row_idx, shift, ctrl)
        let mut play_row_idx: Option<usize> = None;
        let mut commit_edit: Option<(usize, String)> = None;
        let mut cancel_edit = false;
        let mut start_edit: Option<(usize, String)> = None;

        let scroll_to_filtered_idx = self
            .scroll_to_row
            .take()
            .and_then(|target| filtered.iter().position(|&r| r == target));

        egui::Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(10))
            .show(ui, |ui| {
                // Zero column spacing so header & rows render as ONE seamless surface (no separate boxes!)
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let inner_w = ui.available_width();
                ui.set_max_width(inner_w);
                let time_w = 84.0_f32;
                let spk_w = 104.0_f32;
                let chk_w = 54.0_f32;
                let text_w = (inner_w - time_w - spk_w - chk_w - 18.0).max(180.0);

                // Precompute wrapped row heights so ZERO transcript text is ever cut off with "…"
                let chars_per_line = ((text_w - 16.0) / 7.6).max(24.0) as usize;
                let row_heights: Vec<f32> = {
                    let p = self.project.as_ref().unwrap();
                    filtered
                        .iter()
                        .map(|&row_idx| {
                            let len = p.rows[row_idx].text.len();
                            let lines = (len + chars_per_line - 1).max(1) / chars_per_line;
                            let lines = lines.clamp(1, 5);
                            if lines <= 1 {
                                38.0_f32
                            } else {
                                (lines as f32 * 20.0 + 18.0).max(38.0)
                            }
                        })
                        .collect()
                };

                let mut builder = TableBuilder::new(ui)
                    .id_salt("transcript_table")
                    .striped(false)
                    .resizable(false)
                    .max_scroll_height(table_height)
                    .min_scrolled_height(table_height)
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::exact(time_w))
                    .column(Column::exact(spk_w))
                    .column(Column::exact(text_w))
                    .column(Column::exact(chk_w));

                if let Some(f_idx) = scroll_to_filtered_idx {
                    builder = builder.scroll_to_row(f_idx, Some(Align::Center));
                }

                builder
                    .header(34.0, |mut header| {
                        let titles = ["Time", "Speaker", "Transcript", "Review"];
                        for t in titles {
                            header.col(|ui| {
                                let r = ui.max_rect();
                                ui.painter().rect_filled(r, 0.0, TABLE_HEADER);
                                ui.painter().line_segment(
                                    [r.left_bottom(), r.right_bottom()],
                                    Stroke::new(1.0_f32, BORDER),
                                );
                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new(t)
                                        .font(FontId::new(
                                            12.5,
                                            FontFamily::Name(theme::SEMIBOLD_FONT.into()),
                                        ))
                                        .color(TABLE_HEADER_TEXT),
                                );
                            });
                        }
                    })
                    .body(|body| {
                        body.heterogeneous_rows(row_heights.into_iter(), |mut row_ui| {
                            let f_idx = row_ui.index();
                            let row_idx = filtered[f_idx];
                            let is_selected = self.selected_rows.contains(&row_idx);
                            let is_playing_row = player.is_playing()
                                && player
                                    .last_meta
                                    .as_ref()
                                    .map(|m| m.row_index == row_idx)
                                    .unwrap_or(false);

                            // Seamless Linear/Descript row: clean PANEL base + 1px hairline divider (no zebra boxes!)
                            let bg = if is_playing_row {
                                theme::ROW_PLAYING
                            } else if is_selected {
                                ROW_SELECTED
                            } else {
                                PANEL
                            };

                            let (start_s, spk_idx, spk_name, text_str, needs_review) = {
                                let p = self.project.as_ref().unwrap();
                                let r = &p.rows[row_idx];
                                (
                                    r.start,
                                    r.speaker,
                                    p.speaker_label(r.speaker),
                                    r.text.clone(),
                                    r.needs_review,
                                )
                            };

                            // Col 0: Time
                            row_ui.col(|ui| {
                                let r = ui.max_rect();
                                ui.painter().rect_filled(r, 0.0, bg);
                                ui.painter().line_segment(
                                    [r.left_bottom(), r.right_bottom()],
                                    Stroke::new(1.0_f32, theme::HAIRLINE),
                                );
                                if is_selected || is_playing_row {
                                    let bar = egui::Rect::from_min_size(
                                        r.min,
                                        Vec2::new(2.5, r.height()),
                                    );
                                    ui.painter().rect_filled(
                                        bar,
                                        0.0,
                                        if is_playing_row { GREEN } else { PURPLE },
                                    );
                                }
                                ui.add_space(10.0);
                                let resp = ui.interact(
                                    r,
                                    Id::new(("row_time", row_idx)),
                                    Sense::click(),
                                );
                                // Selectable text takes the clicks on it, so count those as clicks on the line too.
                                let resp = resp | ui.label(
                                    RichText::new(format_timestamp(start_s))
                                        .monospace()
                                        .size(12.5)
                                        .color(if is_playing_row { GREEN } else { MUTED }),
                                );
                                if resp.double_clicked() {
                                    play_row_idx = Some(row_idx);
                                } else if resp.clicked() {
                                    let (sh, ct) =
                                        ui.input(|i| (i.modifiers.shift, i.modifiers.command));
                                    clicked_row = Some((row_idx, sh, ct));
                                }
                            });

                            // Col 1: Speaker
                            row_ui.col(|ui| {
                                let r = ui.max_rect();
                                ui.painter().rect_filled(r, 0.0, bg);
                                ui.painter().line_segment(
                                    [r.left_bottom(), r.right_bottom()],
                                    Stroke::new(1.0_f32, theme::HAIRLINE),
                                );
                                ui.add_space(6.0);
                                let resp = ui.interact(
                                    r,
                                    Id::new(("row_spk", row_idx)),
                                    Sense::click(),
                                );
                                let resp = resp | ui.label(
                                    RichText::new(&spk_name)
                                        .font(FontId::new(
                                            13.5,
                                            FontFamily::Name(theme::SEMIBOLD_FONT.into()),
                                        ))
                                        .color(speaker_color(spk_idx)),
                                );
                                if resp.double_clicked() {
                                    play_row_idx = Some(row_idx);
                                } else if resp.clicked() {
                                    let (sh, ct) =
                                        ui.input(|i| (i.modifiers.shift, i.modifiers.command));
                                    clicked_row = Some((row_idx, sh, ct));
                                }
                            });

                            // Col 2: Transcript text (full wrapped text, inline edit on double-click)
                            row_ui.col(|ui| {
                                let r = ui.max_rect();
                                ui.painter().rect_filled(r, 0.0, bg);
                                ui.painter().line_segment(
                                    [r.left_bottom(), r.right_bottom()],
                                    Stroke::new(1.0_f32, theme::HAIRLINE),
                                );
                                ui.add_space(6.0);
                                let is_editing = self
                                    .editing_row
                                    .as_ref()
                                    .map(|(k, _)| *k == row_idx)
                                    .unwrap_or(false);

                                if is_editing {
                                    let (_, buf) = self.editing_row.as_mut().unwrap();
                                    let edit_resp = ui.add_sized(
                                        [ui.available_width() - 8.0, 32.0],
                                        TextEdit::singleline(buf).margin(Margin::symmetric(8, 5)),
                                    );
                                    edit_resp.request_focus();
                                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                                        commit_edit = Some((row_idx, buf.clone()));
                                    } else if ui.input(|i| i.key_pressed(Key::Escape)) {
                                        cancel_edit = true;
                                    }
                                } else {
                                    let resp = ui.interact(
                                        r,
                                        Id::new(("row_txt", row_idx)),
                                        Sense::click(),
                                    );
                                    let resp = resp | ui.add(
                                        egui::Label::new(
                                            RichText::new(&text_str).size(13.5).color(INK),
                                        )
                                        .wrap(),
                                    );
                                    if resp.double_clicked() {
                                        start_edit = Some((row_idx, text_str.clone()));
                                    } else if resp.clicked() {
                                        let (sh, ct) =
                                            ui.input(|i| (i.modifiers.shift, i.modifiers.command));
                                        clicked_row = Some((row_idx, sh, ct));
                                    }
                                }
                            });

                            // Col 3: Review (vector `!` badge — never color alone!)
                            row_ui.col(|ui| {
                                let r = ui.max_rect();
                                ui.painter().rect_filled(r, 0.0, bg);
                                ui.painter().line_segment(
                                    [r.left_bottom(), r.right_bottom()],
                                    Stroke::new(1.0_f32, theme::HAIRLINE),
                                );
                                let resp = ui
                                    .interact(
                                        r,
                                        Id::new(("row_chk", row_idx)),
                                        Sense::click(),
                                    )
                                    .on_hover_text(if needs_review {
                                        "Low confidence or overlap — click Mark Reviewed"
                                    } else {
                                        "Reviewed"
                                    });
                                if needs_review {
                                    crate::paint::paint_review_badge(
                                        ui.painter(),
                                        r.center(),
                                        13.0,
                                        YELLOW,
                                    );
                                }
                                if resp.double_clicked() {
                                    play_row_idx = Some(row_idx);
                                } else if resp.clicked() {
                                    let (sh, ct) =
                                        ui.input(|i| (i.modifiers.shift, i.modifiers.command));
                                    clicked_row = Some((row_idx, sh, ct));
                                }
                            });
                        });
                    });
            });

        // Process table interactions
        if let Some((row_idx, shift, ctrl)) = clicked_row {
            if let Some(msg) = self.commit_edit() {
                out_action = Some(WorkbenchAction::StatusMessage(msg));
            }
            if shift {
                if let Some(anchor) = self.anchor_row {
                    let a_pos = filtered.iter().position(|&r| r == anchor);
                    let b_pos = filtered.iter().position(|&r| r == row_idx);
                    if let (Some(a), Some(b)) = (a_pos, b_pos) {
                        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                        self.selected_rows.clear();
                        for &r in &filtered[lo..=hi] {
                            self.selected_rows.insert(r);
                        }
                    }
                } else {
                    self.selected_rows.clear();
                    self.selected_rows.insert(row_idx);
                    self.anchor_row = Some(row_idx);
                }
            } else if ctrl {
                if !self.selected_rows.remove(&row_idx) {
                    self.selected_rows.insert(row_idx);
                }
                self.anchor_row = Some(row_idx);
            } else {
                self.selected_rows.clear();
                self.selected_rows.insert(row_idx);
                self.anchor_row = Some(row_idx);
            }
            if let Some(proj) = &self.project {
                if let Some(r) = proj.rows.get(row_idx) {
                    self.active_speaker = r.speaker;
                    self.assign_speaker = r.speaker;
                }
            }
        }

        if let Some((row_idx, txt)) = start_edit {
            self.commit_edit();
            self.editing_row = Some((row_idx, txt));
        }
        if let Some((row_idx, new_txt)) = commit_edit {
            self.editing_row = Some((row_idx, new_txt));
            if let Some(msg) = self.commit_edit() {
                out_action = Some(WorkbenchAction::StatusMessage(msg));
            }
        }
        if cancel_edit {
            self.editing_row = None;
        }
        if let Some(r_idx) = play_row_idx {
            self.selected_rows.clear();
            self.selected_rows.insert(r_idx);
            if let Some(msg) = self.play_row(r_idx, 20.0, "Line".to_string(), player) {
                out_action = Some(WorkbenchAction::StatusMessage(msg));
            }
        }

        ui.add_space(8.0);

        // Bottom Action Bar (neutral grey when disabled so all disabled buttons match!)
        let has_sel = !self.selected_rows.is_empty();
        ui.horizontal(|ui| {
            let play_btn = if has_sel {
                sample_button("Play Line").min_size(Vec2::new(102.0, 36.0))
            } else {
                secondary_button("Play Line").min_size(Vec2::new(102.0, 36.0))
            };
            if ui.add_enabled(has_sel, play_btn).clicked() {
                if let Some(msg) = self.play_selected(player) {
                    out_action = Some(WorkbenchAction::StatusMessage(msg));
                }
            }

            let cur_assign = if has_sel {
                speaker_labels
                    .get(self.assign_speaker)
                    .cloned()
                    .unwrap_or_else(|| "Voice 01".to_string())
            } else {
                "Speaker…".to_string()
            };
            ui.add_enabled_ui(has_sel, |ui| {
                egui::ComboBox::from_id_salt("workbench_reassign_combo")
                    .width(128.0)
                    .selected_text(cur_assign)
                    .show_ui(ui, |ui| {
                        for (i, lbl) in speaker_labels.iter().enumerate() {
                            ui.selectable_value(
                                &mut self.assign_speaker,
                                i,
                                RichText::new(lbl).color(speaker_color(i)),
                            );
                        }
                    });
            });

            if ui
                .add_enabled(
                    has_sel,
                    secondary_button("Reassign").min_size(Vec2::new(86.0, 36.0)),
                )
                .clicked()
            {
                let ids: Vec<usize> = self.selected_rows.iter().copied().collect();
                if let Some(msg) =
                    self.apply_row_changes(&ids, Some(self.assign_speaker), None, true)
                {
                    out_action = Some(WorkbenchAction::StatusMessage(msg));
                }
            }

            if ui
                .add_enabled(
                    has_sel,
                    secondary_button("Mark Reviewed").min_size(Vec2::new(112.0, 36.0)),
                )
                .clicked()
            {
                let ids: Vec<usize> = self.selected_rows.iter().copied().collect();
                if let Some(msg) = self.apply_row_changes(&ids, None, None, true) {
                    out_action = Some(WorkbenchAction::StatusMessage(msg));
                }
            }

            if self.selected_rows.len() >= 2
                && ui
                    .add(secondary_button("Merge").min_size(Vec2::new(68.0, 36.0)))
                    .on_hover_text("Combine selected lines into one segment")
                    .clicked()
            {
                if let Some(msg) = self.merge_selected_rows() {
                    out_action = Some(WorkbenchAction::StatusMessage(msg));
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let redo_enabled = !self.redo_stack.is_empty();
                if ui
                    .add_enabled(
                        redo_enabled,
                        secondary_button("Redo").min_size(Vec2::new(64.0, 36.0)),
                    )
                    .clicked()
                {
                    if let Some(msg) = self.redo() {
                        out_action = Some(WorkbenchAction::StatusMessage(msg));
                    }
                }
                let undo_enabled = !self.undo_stack.is_empty();
                if ui
                    .add_enabled(
                        undo_enabled,
                        secondary_button("Undo").min_size(Vec2::new(66.0, 36.0)),
                    )
                    .clicked()
                {
                    if let Some(msg) = self.undo() {
                        out_action = Some(WorkbenchAction::StatusMessage(msg));
                    }
                }
                if ui
                    .add(secondary_button("Copy").min_size(Vec2::new(70.0, 36.0)))
                    .on_hover_text("Copy selected lines (or entire filtered transcript) to clipboard")
                    .clicked()
                {
                    if let Some(proj) = &self.project {
                        let rows_to_copy: Vec<usize> = if self.selected_rows.is_empty() {
                            filtered.clone()
                        } else {
                            self.selected_rows.iter().copied().collect()
                        };
                        let text = rows_to_copy
                            .iter()
                            .filter_map(|&k| proj.rows.get(k))
                            .map(|r| {
                                format!(
                                    "[{}] {}: {}",
                                    format_timestamp(r.start),
                                    proj.speaker_label(r.speaker),
                                    r.text
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            let _ = cb.set_text(text);
                            out_action = Some(WorkbenchAction::StatusMessage(format!(
                                "Copied {} line(s) to clipboard.",
                                rows_to_copy.len()
                            )));
                        }
                    }
                }
            });
        });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            crate::paint::keycap_hint(ui, "Space", "Play");
            crate::paint::keycap_hint(ui, "J/K", "Move");
            crate::paint::keycap_hint(ui, "N", "Next Review");
            crate::paint::keycap_hint(ui, "Ctrl+Z", "Undo");
            if !self.selected_rows.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(semibold(format!("{} selected", self.selected_rows.len())).color(PURPLE));
                });
            }
        });

        out_action
    }
}

#[test]
fn unchanged_legacy_project_does_not_replace_external_changes() -> anyhow::Result<()> {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir)?;
    let path = dir.join("legacy.vdesk");
    let original = r#"{"title":"Test","expected":1,"names":["A"],"rows":[],"extra":42}"#;
    std::fs::write(&path, original)?;
    let mut workbench = WorkbenchState::default();
    workbench.load_project(Project::load(&path)?, &mut AudioPlayer::silent());
    assert!(workbench.save_project());
    assert_eq!(std::fs::read_to_string(&path)?, original);
    assert!(!path.with_extension("previous").exists());
    std::fs::write(&path, original.replace("Test", "Changed elsewhere"))?;
    assert!(workbench.save_project());
    assert_eq!(Project::load(&path)?.title, "Changed elsewhere");
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn merging_speakers_keeps_selection_through_undo_redo() {
    for (duplicate, target) in [(0, 2), (2, 0), (1, 3)] {
        for selected in 0..4 {
            let mut view = WorkbenchState::default();
            let mut project = Project::new_empty("test".into());
            project.names = ["A", "B", "C", "D"].map(String::from).to_vec();
            let expected = project.names[if selected == duplicate { target } else { selected }].clone();
            view.project = Some(project);
            view.active_speaker = selected;
            view.assign_speaker = selected;
            view.filter_speaker = Some(selected);
            view.merge_duplicate_speaker(duplicate, target).unwrap();
            let verify = |state: &WorkbenchState| {
                let names = &state.project.as_ref().unwrap().names;
                assert_eq!(names[state.active_speaker], expected);
                assert_eq!(names[state.assign_speaker], expected);
                assert_eq!(names[state.filter_speaker.unwrap()], expected);
            };
            verify(&view);
            view.undo().unwrap();
            assert_eq!(view.active_speaker, selected);
            assert_eq!(view.assign_speaker, selected);
            assert_eq!(view.filter_speaker, Some(selected));
            view.redo().unwrap();
            verify(&view);
        }
    }
}

/// Undo keeps the last 100 steps; merges copy every line, so an unlimited history keeps growing.
pub(crate) const UNDO_LIMIT: usize = 100;

pub(crate) fn push_undo(stack: &mut Vec<EditAction>, action: EditAction) {
    stack.push(action);
    if stack.len() > UNDO_LIMIT {
        stack.drain(..stack.len() - UNDO_LIMIT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::TranscriptRow;

    fn row(start: f64, speaker: usize, text: &str) -> TranscriptRow {
        TranscriptRow {
            start,
            end: start + 1.0,
            text: text.into(),
            speaker,
            source: "audio".into(),
            needs_review: true,
            words: vec![crate::project::WordTiming {
                start,
                end: start + 1.0,
                text: text.into(),
                probability: None,
            }],
        }
    }

    fn bench() -> WorkbenchState {
        let mut p = Project::new_empty("t".into());
        p.names = vec!["Ann".into(), "Bo".into(), String::new()];
        p.rows = vec![
            row(0.0, 0, "hello Bob"),
            row(1.0, 1, "hello Bob"),
            row(2.0, 2, "Hello Bob"),
            row(3.0, 1, "bye"),
        ];
        let mut wb = WorkbenchState { project: Some(p), ..Default::default() };
        wb.rebuild_sample_picks();
        wb
    }

    fn texts(wb: &WorkbenchState) -> Vec<String> {
        wb.project.as_ref().unwrap().rows.iter().map(|r| r.text.clone()).collect()
    }

    /// Draws the editor headlessly, then clicks the text `click` when given.
    fn draw(ctx: &egui::Context, wb: &mut WorkbenchState, player: &mut AudioPlayer, click: Option<&str>) {
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1500.0, 900.0))),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| { wb.show(ui, player); });
            })
        };
        // Fonts and column widths settle over the first passes.
        for _ in 0..3 {
            frame(vec![]);
        }
        let Some(click) = click else { return };
        let shapes = frame(vec![]).shapes;
        // The transcript is the rightmost place that shows a line.
        let pos = shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == click => Some(t.pos + t.galley.size() / 2.0),
            _ => None,
        }).max_by(|a, b| a.x.total_cmp(&b.x)).expect("text is not shown");
        let button = |pressed| egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default(),
        };
        frame(vec![egui::Event::PointerMoved(pos)]);
        frame(vec![button(true)]);
        frame(vec![button(false)]);
    }

    fn headless() -> (egui::Context, AudioPlayer) {
        let ctx = egui::Context::default();
        crate::theme::install_fonts_and_theme(&ctx);
        (ctx, AudioPlayer::silent())
    }

    /// Reassign, Mark Reviewed and Merge act on the selection, so it must match what is shown.
    #[test]
    fn hidden_lines_do_not_stay_selected() {
        let (ctx, mut player) = headless();
        let mut wb = bench();
        wb.selected_rows = [0, 1, 3].into();
        wb.filter_speaker = Some(1);
        draw(&ctx, &mut wb, &mut player, None);
        assert_eq!(wb.selected_rows, [1, 3].into());
        // With nothing visible selected, the first visible line is the default.
        wb.filter_speaker = Some(2);
        draw(&ctx, &mut wb, &mut player, None);
        assert_eq!((&wb.selected_rows, wb.assign_speaker), (&[2].into(), 2));
        wb.search_query = "no such text".into();
        draw(&ctx, &mut wb, &mut player, None);
        assert!(wb.selected_rows.is_empty());
    }

    /// The words themselves must react like the rest of the line: click selects, double-click edits.
    #[test]
    fn clicking_on_the_words_selects_and_edits_the_line() {
        for column in ["bye", "00:00:03"] {
            let (ctx, mut player) = headless();
            let mut wb = bench();
            draw(&ctx, &mut wb, &mut player, Some(column));
            assert_eq!(wb.selected_rows, [3].into(), "{column}");
        }
        let (ctx, mut player) = headless();
        let mut wb = bench();
        draw(&ctx, &mut wb, &mut player, Some("bye"));
        draw(&ctx, &mut wb, &mut player, Some("bye"));
        assert_eq!(wb.editing_row, Some((3, "bye".into())));
    }

    #[test]
    fn replace_all_includes_the_line_being_edited() {
        let mut wb = bench();
        wb.search_query = "Bob".into();
        wb.replace_with = "Rob".into();
        wb.editing_row = Some((0, "hello dear Bob".into()));
        wb.replace_all_matches();
        assert!(wb.editing_row.is_none());
        assert_eq!(texts(&wb)[0], "hello dear Rob");
    }

    /// Closing, switching projects and quitting all save through here.
    #[test]
    fn saving_before_leaving_keeps_a_half_typed_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("call.verbatim.json");
        let mut wb = bench();
        wb.project.as_mut().unwrap().path = Some(path.clone());
        wb.editing_row = Some((3, "bye for now".into()));
        assert!(wb.save_before_leaving());
        assert_eq!(Project::load(&path).unwrap().rows[3].text, "bye for now");
    }

    #[test]
    fn undo_while_typing_takes_back_only_the_typed_edit() {
        let mut wb = bench();
        wb.apply_row_changes(&[1], None, Some("earlier".into()), false);
        wb.editing_row = Some((0, "typed".into()));
        wb.undo();
        assert_eq!(texts(&wb)[..2], ["hello Bob", "earlier"]);
        wb.redo();
        assert_eq!(texts(&wb)[..2], ["typed", "earlier"]);
    }

    #[test]
    fn clicking_another_line_keeps_the_typed_edit() {
        let (ctx, mut player) = headless();
        let mut wb = bench();
        wb.editing_row = Some((0, "hello Robert".into()));
        draw(&ctx, &mut wb, &mut player, Some("bye"));
        assert!(wb.editing_row.is_none());
        assert_eq!(texts(&wb)[0], "hello Robert");
        assert_eq!(wb.selected_rows, [3].into());
        // Looking at a line without changing it adds nothing to undo.
        let undo = wb.undo_stack.len();
        wb.editing_row = Some((1, "hello Bob".into()));
        draw(&ctx, &mut wb, &mut player, Some("bye"));
        assert_eq!(wb.undo_stack.len(), undo);
    }

    /// Regrouping can rebuild a line from its words, so they must cover all of its text.
    #[test]
    fn merging_an_edited_line_drops_the_partial_words() {
        let mut wb = bench();
        wb.apply_row_changes(&[0], None, Some("changed".into()), false);
        wb.selected_rows = [0, 1].into();
        wb.merge_selected_rows();
        assert!(wb.project.as_ref().unwrap().rows[0].words.is_empty());
        wb.selected_rows = [1, 2].into();
        wb.merge_selected_rows();
        assert_eq!(wb.project.as_ref().unwrap().rows[1].words.len(), 2);
    }

    #[test]
    fn replace_all_only_changes_lines_that_are_shown() {
        let mut wb = bench();
        wb.filter_speaker = Some(1);
        wb.search_query = "Bob".into();
        wb.replace_with = "Rob".into();
        assert_eq!(wb.replace_all_matches().unwrap(), "Replaced text in 1 line(s).");
        assert_eq!(texts(&wb), ["hello Bob", "hello Rob", "Hello Bob", "bye"]);
        assert!(wb.project.as_ref().unwrap().rows[1].words.is_empty());
        wb.undo();
        assert_eq!(texts(&wb)[1], "hello Bob");
        wb.filter_speaker = None;
        wb.search_query = "hello".into();
        wb.replace_with = "hi".into();
        wb.replace_all_matches();
        assert_eq!(texts(&wb), ["hi Bob", "hi Bob", "Hello Bob", "bye"]);
        wb.search_query = "zzz".into();
        assert!(wb.replace_all_matches().unwrap().starts_with("No exact matches"));
    }

    #[test]
    fn edits_merges_and_voice_merges_undo_and_redo() {
        let mut wb = bench();
        // Text edit drops stale word timings; an unchanged text keeps them.
        wb.apply_row_changes(&[0], None, Some("hello Bob".into()), true);
        assert_eq!(wb.project.as_ref().unwrap().rows[0].words.len(), 1);
        wb.apply_row_changes(&[0], None, Some("edited".into()), false);
        assert!(wb.project.as_ref().unwrap().rows[0].words.is_empty());
        wb.undo();
        assert_eq!(texts(&wb)[0], "hello Bob");
        assert_eq!(wb.project.as_ref().unwrap().rows[0].words.len(), 1);

        wb.selected_rows = [1, 3].into();
        assert_eq!(wb.merge_selected_rows().unwrap(), "Merged 2 lines into one.");
        assert_eq!(texts(&wb), ["hello Bob", "hello Bob bye", "Hello Bob"]);
        assert_eq!(wb.project.as_ref().unwrap().rows[1].end, 4.0);
        wb.undo();
        assert_eq!(texts(&wb).len(), 4);
        wb.redo();
        assert_eq!(texts(&wb).len(), 3);
        wb.undo();

        // Voice 3 into Ann: later indices shift down, names go with them.
        wb.filter_speaker = Some(2);
        wb.merge_duplicate_speaker(2, 0).unwrap();
        let p = wb.project.as_ref().unwrap();
        assert_eq!(p.names, ["Ann", "Bo"]);
        assert_eq!(p.rows.iter().map(|r| r.speaker).collect::<Vec<_>>(), [0, 1, 0, 1]);
        assert_eq!(wb.filter_speaker, Some(0));
        wb.undo();
        let p = wb.project.as_ref().unwrap();
        assert_eq!(p.names.len(), 3);
        assert_eq!(p.rows[2].speaker, 2);
        assert_eq!(wb.filter_speaker, Some(2));
        wb.redo();
        assert_eq!(wb.project.as_ref().unwrap().names.len(), 2);
        assert_eq!(wb.sample_picks.len(), 2);
    }

    /// Seeded property test: any mix of edits, merges and voice merges undoes
    /// and redoes to exactly the states the user saw, and speakers stay valid.
    #[test]
    fn random_edit_sessions_undo_and_redo_exactly() {
        let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let snap = |wb: &WorkbenchState| {
            let p = wb.project.as_ref().unwrap();
            format!("{:?}|{:?}", p.rows, p.names)
        };
        let words = ["hello", "Bob", "bye", "é", "👍", "", " "];
        for case in 0..400 {
            let mut wb = bench();
            let mut past: Vec<String> = Vec::new();
            let mut future: Vec<String> = Vec::new();
            for step in 0..60 {
                let before = snap(&wb);
                let undo_len = wb.undo_stack.len();
                let n_rows = wb.project.as_ref().unwrap().rows.len();
                let n_names = wb.project.as_ref().unwrap().names.len();
                let op = next() % 8;
                match op {
                    0 | 1 if n_rows > 0 => {
                        let i = (next() as usize) % n_rows;
                        let text = format!("{} {}", words[(next() % 7) as usize], words[(next() % 7) as usize]);
                        wb.apply_row_changes(&[i], None, Some(text), next() % 2 == 0);
                    }
                    2 if n_rows > 0 && n_names > 0 => {
                        let ids: Vec<usize> = (0..n_rows).filter(|_| next() % 2 == 0).collect();
                        wb.apply_row_changes(&ids, Some((next() as usize) % n_names), None, true);
                    }
                    3 if n_rows > 0 => {
                        wb.selected_rows = (0..n_rows).filter(|_| next() % 3 == 0).collect();
                        wb.merge_selected_rows();
                    }
                    4 if n_names > 1 => {
                        let a = (next() as usize) % n_names;
                        let b = (next() as usize) % n_names;
                        wb.merge_duplicate_speaker(a, b);
                    }
                    5 => {
                        wb.filter_speaker = if n_names > 0 && next() % 2 == 0 { Some((next() as usize) % n_names) } else { None };
                        wb.search_query = words[(next() % 4) as usize].into();
                        wb.replace_with = words[(next() % 7) as usize].into();
                        wb.replace_all_matches();
                    }
                    0..=4 => {}
                    6 => {
                        let had = !past.is_empty();
                        wb.undo();
                        if had {
                            future.push(before.clone());
                            let expected = past.pop().unwrap();
                            assert_eq!(snap(&wb), expected, "case {case} step {step}: undo");
                        } else {
                            assert_eq!(snap(&wb), before, "case {case} step {step}: empty undo changed state");
                        }
                    }
                    _ => {
                        let had = !future.is_empty();
                        wb.redo();
                        if had {
                            past.push(before.clone());
                            let expected = future.pop().unwrap();
                            assert_eq!(snap(&wb), expected, "case {case} step {step}: redo");
                        } else {
                            assert_eq!(snap(&wb), before, "case {case} step {step}: empty redo changed state");
                        }
                    }
                }
                if op < 6 && wb.undo_stack.len() > undo_len {
                    past.push(before);
                    future.clear();
                } else if op < 6 {
                    assert_eq!(snap(&wb), before, "case {case} step {step}: change without an undo step (op {op})");
                }
                let p = wb.project.as_ref().unwrap();
                assert!(p.rows.iter().all(|r| r.speaker < p.names.len().max(1)), "case {case} step {step}: speaker out of range (op {op})");
                assert!(wb.selected_rows.iter().all(|&i| i < p.rows.len()), "case {case} step {step}: stale selection (op {op})");
            }
        }
    }

    #[test]
    fn long_sessions_keep_the_last_hundred_undo_steps() {
        let mut wb = bench();
        let mut states = vec![texts(&wb)];
        for i in 0..150 {
            if i % 2 == 0 {
                wb.selected_rows = [0, 1].into();
                wb.merge_selected_rows();
                // Put a second line back so the next merge has something to join.
                wb.project.as_mut().unwrap().rows.insert(1, row(9.0, 1, "x"));
            } else {
                wb.search_query = "x".into();
                wb.replace_with = "y".into();
                wb.replace_all_matches();
            }
            states.push(texts(&wb));
        }
        assert_eq!(wb.undo_stack.len(), UNDO_LIMIT);
        for _ in 0..UNDO_LIMIT {
            wb.undo().unwrap();
        }
        assert!(wb.undo().is_none(), "older steps are dropped");
        assert_eq!(texts(&wb), states[150 - UNDO_LIMIT]);
    }
}
