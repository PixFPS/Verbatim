use crate::focus::{Following, Named};
use crate::audio::player::{AudioPlayer, PlaybackMeta};
use crate::ext::LineRef;
use crate::project::{followed, format_timestamp, lines_now, EditAction, LineId, Lines, Names, Project, Saved, TranscriptRow, Voice};
use crate::theme::{
    self, muted, panel_frame, primary_button, sample_button, secondary_button, section_title,
    semibold, speaker_color, status_badge, BORDER, CONTROL, GREEN, INK, MUTED,
    PANEL, RED, accent, row_selected, TABLE_HEADER, TABLE_HEADER_TEXT, YELLOW, YELLOW_BG,
};
use crate::ui::components;
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Id, Key, Layout, Margin, RichText,
    ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2,
};
use egui_extras::{Column, TableBuilder};
use std::collections::BTreeSet;
use std::path::PathBuf;

mod lines;
mod saving;
#[cfg(test)]
pub(crate) use saving::SAVES_BY_ITSELF;

/// Nothing was edited since the last save, but its file is not there any more.
pub const FILE_GONE: &str = "The project file was moved or deleted";
const SAVE_FAILED: &str = "Save failed: ";

/// Where the text of a transcript column starts, in its heading and in its lines. The time
/// leaves room for the mark of the selected line.
const TIME_INSET: f32 = 10.0;
const CELL_INSET: f32 = 6.0;

/// The few words that fit beside the title for the usual reasons a save fails.
fn short_reason(why: &str) -> Option<&'static str> {
    let why = why.to_lowercase();
    [
        ("moved or deleted", "File Is Gone"),
        ("file is read-only", "File Is Read-Only"),
        ("disk is read-only", "Disk Is Read-Only"),
        ("disk is full", "Disk Is Full"),
        ("access is denied", "No Access"),
        ("folder is missing", "Folder Is Missing"),
    ]
    .into_iter()
    .find_map(|(part, short)| why.contains(part).then_some(short))
}

pub struct WorkbenchState {
    pub project: Option<Project>,
    pub save_status: String,
    pub save_ok: bool,
    saved_revision: Option<std::sync::Arc<(std::path::PathBuf, Vec<u8>)>>,
    saver: saving::Saver,
    /// While [`show`](Self::show) runs, edits are saved in the background.
    in_review: bool,
    /// A save took over what someone else had saved, and the user doesn't know yet.
    pub took_over: Option<Saved>,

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
    /// The voice whose name box had the keyboard in the last frame.
    typing_name: Option<usize>,
    pub assign_speaker: usize,
    /// Which lines these positions mean, wherever they move.
    ids: lines::LineIds,
    line_sizes: Vec<LineSize>,
    /// The line the keyboard was on in the last frame.
    line_with_focus: Option<Id>,
    /// The line to put the keyboard on once it is drawn.
    focus_line: Option<usize>,
    focus_after_edit: bool,
    /// What a voice takes in the list: without and with a note.
    voice_heights: [f32; 2],
    /// The names as they were, and for each one an earlier voice with the same name.
    doubles: (Vec<String>, Vec<Option<usize>>),

    // Undo / Redo stacks
    pub undo_stack: Vec<EditAction>,
    pub redo_stack: Vec<EditAction>,
}

/// The box for the text of a line. It is the same one wherever it is drawn.
fn line_editor(ui: &mut Ui, place: egui::Rect, line: Option<LineId>, text: &mut String, narrow: bool) -> egui::Response {
    let edit = TextEdit::singleline(text)
        .id(Id::unique(("row_edit", line)))
        .hint_text(if narrow { "Enter deletes this line." } else { "Enter deletes this line. Escape keeps it." })
        .margin(Margin::symmetric(8, 7));
    ui.put(place, edit).accessible_name("Text of the line")
}

/// What tells a line of the transcript apart for the keyboard.
fn line_id(line: Option<LineId>) -> Id {
    Id::unique(("row_time", line))
}

impl Default for WorkbenchState {
    fn default() -> Self {
        Self {
            project: None,
            save_status: String::new(),
            save_ok: true,
            saved_revision: None,
            saver: Default::default(),
            in_review: false,
            took_over: None,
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
            typing_name: None,
            assign_speaker: 0,
            ids: Default::default(),
            line_sizes: Vec::new(),
            line_with_focus: None,
            focus_line: None,
            focus_after_edit: false,
            voice_heights: [40.0, 60.0],
            doubles: Default::default(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }
}

/// What the list of speakers says below a voice.
enum VoiceNote {
    /// An earlier voice has the same name.
    Double(usize),
    /// The app recognized the voice and named it. It was called this before.
    Named(String),
    /// It could be this known person.
    Maybe(String),
    /// Has the name of a known person already, such as from the microphone. Only voices without a
    /// name are compared.
    Known,
    /// None of the known people.
    Unknown,
}

fn voice_note(p: &Project, voice: usize, double: Option<usize>, known: &dyn Fn(&str) -> bool) -> Option<VoiceNote> {
    if let Some(into) = double {
        return Some(VoiceNote::Double(into));
    }
    // Projects from 0.2.1-beta.1 only say whom the app recognized.
    let compared = p.compared || !p.recognized.is_empty();
    let named = || !p.is_unnamed(voice) && known(&p.names[voice]);
    let other = || compared.then(|| if named() { VoiceNote::Known } else { VoiceNote::Unknown });
    let Some(found) = p.recognized_in(voice) else { return other() };
    if crate::voices::same_name(&p.names[voice], &found.name) {
        return Some(VoiceNote::Named(found.before.clone()));
    }
    // Not someone who was forgotten since, or who is another voice here.
    let free = known(&found.name) && !p.names.iter().any(|n| crate::voices::same_name(n, &found.name));
    if free { Some(VoiceNote::Maybe(found.name.clone())) } else { other() }
}

/// How much room a line of the transcript needs, so only the lines on screen have to be
/// laid out.
#[derive(Clone, Default)]
struct LineSize {
    /// Where the measured text is, to notice another one.
    text: (usize, usize),
    width: f32,
    breaks: usize,
    /// The height it had on screen, for this width of the column.
    drawn: Option<(f32, f32)>,
}

impl LineSize {
    fn height(&self, column: f32, line_height: f32) -> f32 {
        let text = match self.drawn {
            Some((width, height)) if width == column => height,
            // Words don't fill a line to its end.
            _ => ((self.width / (column * 0.97)).ceil().max(1.0) + self.breaks as f32) * line_height,
        };
        (text + 18.0).max(38.0)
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
    pub fn load_project(&mut self, mut project: Project, player: &mut AudioPlayer) {
        player.stop();
        // Replay would play the other project, and mark a line of this one.
        player.last_meta = None;
        self.forget_saving();
        project.replaced = None;
        self.took_over = None;
        let n = project.names.len().max(1);
        let picks = (0..n).map(|i| project.suggest_samples(i)).collect();
        let first_unnamed = project
            .names
            .iter()
            .position(|s| s.trim().is_empty())
            .unwrap_or(0);

        self.saved_revision = project.revision().ok().map(Into::into);
        self.project = Some(project);
        self.sample_picks = picks;
        self.sample_cursors = vec![0; n];
        self.active_speaker = first_unnamed;
        self.assign_speaker = first_unnamed;
        self.filter_speaker = None;
        self.search_query.clear();
        self.only_needs_review = false;
        self.focus_speaker_input = None;
        self.forget_lines();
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

    /// The line being edited in Review, as it was before typing.
    pub fn open_line(&self) -> Option<TranscriptRow> {
        let (row, _) = self.editing_row.as_ref()?;
        self.project.as_ref()?.rows.get(*row).cloned()
    }

    /// After the project changed outside the editor: makes the change one undo step, from
    /// the lines and names it had `before`. `open_line` is what [`open_line`](Self::open_line)
    /// gave before the change: if that line is still there, the text being typed for it stays.
    pub fn project_edited(&mut self, rows: Vec<TranscriptRow>, names: Names, open_line: Option<&TranscriptRow>) {
        let Some(proj) = &self.project else { return };
        let same_rows = rows == proj.rows;
        let open = self.editing_row.take();
        let (mut ids, mut open_line_id) = (Vec::new(), None);
        if !same_rows {
            let now = lines_now(&rows, &proj.rows);
            ids = self.lines_went(&now);
            open_line_id = open.as_ref().and_then(|(row, _)| ids.get(*row).copied());
        }
        let Some(proj) = &self.project else { return };
        if !same_rows || names != proj.names {
            push_undo(&mut self.undo_stack, EditAction::Outside {
                rows: (!same_rows).then_some(Lines { rows, ids }),
                from: proj.names.clone(),
                to: names,
                active: self.active_speaker,
                assign: self.assign_speaker,
                filter: self.filter_speaker,
            });
            self.redo_stack.clear();
        }
        let last = proj.names.len().saturating_sub(1);
        self.active_speaker = self.active_speaker.min(last);
        self.assign_speaker = self.assign_speaker.min(last);
        self.filter_speaker = self.filter_speaker.filter(|&s| s <= last);
        self.focus_speaker_input = None;
        self.editing_row = open.and_then(|(row, typed)| {
            let was = open_line?;
            let same = |r: &TranscriptRow| (r.start, r.end, &r.source, &r.text) == (was.start, was.end, &was.source, &was.text);
            let row = if same_rows { Some(row) } else { open_line_id.and_then(|line| self.row_of(line)) };
            let row = row.filter(|&row| proj.rows.get(row).is_some_and(same)).or_else(|| proj.rows.iter().position(same))?;
            Some((row, typed))
        });
        self.assign_voice_of_selection();
        self.rebuild_sample_picks();
        self.save_now();
    }

    /// Saves now and waits for it. Also takes over what someone else saved since, see
    /// [`Project::save`].
    pub fn save_project(&mut self) -> bool {
        self.finish_saving();
        // What is being typed belongs to the line as it is now, so it goes along.
        if self.editing_row.is_some() && self.project.as_ref().is_some_and(Project::changed_elsewhere) {
            self.editing_row.take_if(|(_, text)| text.trim().is_empty());
            let in_review = std::mem::take(&mut self.in_review);
            let committed = self.commit_edit().is_some();
            self.in_review = in_review;
            if committed {
                return self.save_ok;
            }
        }
        let Some(proj) = &mut self.project else {
            return true;
        };
        let Some(path) = &proj.path else {
            return true;
        };
        // Compare with what we loaded, not a re-encoding of a legacy file.
        // Closing an untouched project must not rotate backups or undo external edits.
        let revision = proj.revision().ok();
        let unchanged = revision.is_some() && self.saved_revision.as_deref() == revision.as_ref();
        if unchanged && !path.exists() {
            self.save_ok = false;
            self.save_status = FILE_GONE.into();
            self.all_saved();
            return false;
        }
        let changed = self.saved_revision.is_some() && revision.is_some();
        match if unchanged { proj.refresh() } else if changed { proj.save_changes() } else { proj.save() } {
            Ok(did) => {
                let same = did == Saved::Written && revision.as_ref().is_some_and(|(path, _)| proj.path.as_ref() == Some(path));
                self.saved_revision = if same { revision } else { proj.revision().ok() }.map(Into::into);
                self.save_status = "Saved locally".to_string();
                self.save_ok = true;
                let replaced = proj.replaced.take();
                self.all_saved();
                if let Some((rows, names)) = replaced {
                    self.follow_lines(rows, &names);
                    self.took_over = Some(did);
                }
                true
            }
            Err(e) => {
                self.save_status = format!("{SAVE_FAILED}{}", speech_core::errors::explain(&e));
                self.save_ok = false;
                self.try_again_later();
                false
            }
        }
    }

    /// After a save took over someone else's changes: what pointed at a line or a voice does
    /// so where it is now. Undo never takes back what someone else did, so steps that would
    /// are dropped, with all before them.
    fn follow_lines(&mut self, rows: Vec<TranscriptRow>, names: &Names) {
        let Some(proj) = &self.project else { return };
        let names_before = names.len();
        let to = followed(rows, names, proj);
        let same_rows = to.rows.len() == proj.rows.len()
            && to.rows.iter().enumerate().all(|(i, at)| *at == Some((i, true)));
        let last = proj.names.len().saturating_sub(1);
        let voice = |v: usize| to.voices.as_ref().map_or(Some(v), |voices| voices.get(v).copied().flatten()).filter(|&v| v <= last);
        self.active_speaker = voice(self.active_speaker).unwrap_or(0);
        self.assign_speaker = voice(self.assign_speaker).unwrap_or(0);
        self.filter_speaker = self.filter_speaker.and_then(voice);
        self.focus_speaker_input = self.focus_speaker_input.or(self.typing_name).and_then(voice);
        let (same_voices, voice_count) = (to.voices.is_none(), proj.names.len());
        let now: Vec<Option<usize>> = to.rows.iter().map(|at| at.map(|(row, _)| row)).collect();
        let before = self.lines_went(&now);
        let untouched: std::collections::HashSet<LineId> = before.into_iter().zip(&to.rows)
            .filter(|(_, at)| at.is_some_and(|(_, same)| same)).map(|(line, _)| line).collect();
        for stack in [&mut self.undo_stack, &mut self.redo_stack] {
            let mut kept: Vec<EditAction> = Vec::new();
            for action in stack.drain(..).rev() {
                let action = match action {
                    _ if !same_voices => break,
                    EditAction::ReplaceProject { .. } => break,
                    action if same_rows && names_before == voice_count => action,
                    EditAction::UpdateRows(rows) if rows.iter().all(|(line, _)| untouched.contains(line)) => EditAction::UpdateRows(rows),
                    _ => break,
                };
                kept.push(action);
            }
            kept.reverse();
            *stack = kept;
        }
        self.assign_voice_of_selection();
        self.rebuild_sample_picks();
    }

    /// Reassign, Mark Reviewed and Merge act on the selection, so drop lines a filter hides.
    /// If that leaves none, select the first line shown. With nothing selected before,
    /// nothing is selected, and Copy takes every line shown.
    fn select_only_shown_rows(&mut self) {
        if self.selected_rows.is_empty() {
            return;
        }
        let shown = self.filtered_indices();
        let had = self.selected_rows.len();
        self.selected_rows.retain(|r| shown.binary_search(r).is_ok());
        if self.selected_rows.len() == had {
            return;
        }
        if let (true, Some(&first)) = (self.selected_rows.is_empty(), shown.first()) {
            self.select_row(first);
        }
        // Shift+click goes on from a line that is still there.
        self.anchor_row = self.anchor_row.filter(|r| shown.binary_search(r).is_ok()).or_else(|| self.selected_rows.first().copied());
        self.assign_voice_of_selection();
    }

    /// Enter in the open line. One that had no text before is deleted as well.
    fn confirm_edit(&mut self) -> Option<String> {
        let (row, text) = self.editing_row.as_ref()?;
        let empty = |text: &str| text.trim().is_empty();
        if empty(text) && self.project.as_ref()?.rows.get(*row).is_some_and(|r| empty(&r.text)) {
            let row = *row;
            self.editing_row = None;
            return self.delete_row(row);
        }
        self.commit_edit()
    }

    /// Saves the line being typed, if it changed. A line without text is deleted.
    pub fn commit_edit(&mut self) -> Option<String> {
        let (row, text) = self.editing_row.take()?;
        let text = text.trim();
        let old = &self.project.as_ref()?.rows.get(row)?.text;
        if text == old.trim() {
            return None;
        }
        if text.is_empty() {
            return self.delete_row(row);
        }
        self.apply_row_changes(&[row], None, Some(text.to_string()), false)
    }

    fn delete_row(&mut self, row: usize) -> Option<String> {
        let before = self.all_lines();
        push_undo(&mut self.undo_stack, EditAction::ReplaceAllRows(before));
        self.redo_stack.clear();
        self.change_lines(|rows, ids| {
            rows.remove(row);
            ids.remove(row);
        });
        self.rebuild_sample_picks();
        self.save_edit();
        Some("Deleted the line. Undo brings it back.".to_string())
    }

    /// [`commit_edit`](Self::commit_edit), and where the line `row` is after it, if it still is.
    fn commit_edit_before(&mut self, row: usize) -> (Option<String>, Option<usize>) {
        let line = self.line_at(row);
        let message = self.commit_edit();
        (message, line.and_then(|line| self.row_of(line)))
    }

    /// For another page: the open line is done, and saved soon.
    pub(super) fn leave_review(&mut self) -> Option<String> {
        self.in_review = true;
        let message = self.commit_edit();
        self.in_review = false;
        message
    }

    /// For closing, switching projects and quitting. There is no undo after that, so a
    /// line whose text was cleared but not confirmed keeps it.
    /// `None` while it takes longer than anyone waits for, see [`saved_soon`](Self::saved_soon).
    pub(super) fn saved_before_leaving(&mut self) -> Option<bool> {
        self.editing_row.take_if(|(_, text)| text.trim().is_empty());
        self.commit_edit();
        self.saved_soon(true)
    }

    #[cfg(test)]
    pub fn save_before_leaving(&mut self) -> bool {
        self.saved_before_leaving().unwrap()
    }

    /// Something typed is not on disk yet.
    pub fn has_unsaved(&self) -> bool {
        self.editing_row.is_some() || !self.save_ok || self.save_pending()
    }

    fn why_not_saved(&self) -> &str {
        self.save_status.strip_prefix(SAVE_FAILED).unwrap_or(&self.save_status).trim_end_matches('.')
    }

    /// The save state next to the title. A small window leaves out only "Saved".
    fn save_label(&self, narrow: bool) -> Option<(String, egui::Color32)> {
        if self.save_status.is_empty() {
            return None;
        }
        if !self.save_ok {
            // A word, never color alone. Pointing at it shows the whole reason.
            let text = match short_reason(self.why_not_saved()) {
                Some(reason) if !narrow => format!("· Not Saved: {reason}"),
                _ => "· Not Saved".into(),
            };
            return Some((text, theme::RED));
        }
        // A cleared line stays until that is confirmed.
        let cleared = self.editing_row.as_ref().is_some_and(|(row, text)| {
            let old = self.project.as_ref().and_then(|p| p.rows.get(*row));
            text.trim().is_empty() && old.is_some_and(|old| !old.text.trim().is_empty())
        });
        match (cleared || self.save_pending(), narrow) {
            (true, _) => Some(("· Not Saved Yet".into(), MUTED)),
            (false, true) => None,
            (false, false) => Some(("· Saved".into(), MUTED)),
        }
    }

    /// The selected lines, or without a selection every line shown.
    fn text_to_copy(&self) -> (String, usize) {
        let Some(proj) = &self.project else { return Default::default() };
        let rows = if self.selected_rows.is_empty() { self.filtered_indices() } else { self.selected_rows.iter().copied().collect() };
        let lines: Vec<String> = rows
            .iter()
            .filter_map(|&k| proj.rows.get(k))
            .map(|r| format!("[{}] {}: {}", format_timestamp(r.start), proj.speaker_label(r.speaker), r.text))
            .collect();
        (lines.join("\n"), lines.len())
    }

    /// The height of each of these lines in a column this wide.
    fn line_heights(&mut self, ui: &Ui, rows: &[usize], column: f32) -> Vec<f32> {
        let Some(proj) = &self.project else { return Vec::new() };
        let font = FontId::proportional(13.5);
        self.line_sizes.resize(proj.rows.len(), LineSize::default());
        let sizes = &mut self.line_sizes;
        ui.fonts_mut(|fonts| {
            let line_height = fonts.row_height(&font);
            let mut latin = [None; 128];
            rows.iter().map(|&i| {
                let text = &proj.rows[i].text;
                let at = (text.as_ptr() as usize, text.len());
                if sizes[i].text != at {
                    let width = text.chars().map(|c| match latin.get_mut(c as usize) {
                        Some(width) => *width.get_or_insert_with(|| fonts.glyph_width(&font, c)),
                        None => fonts.glyph_width(&font, c),
                    }).sum();
                    sizes[i] = LineSize { text: at, width, breaks: text.matches('\n').count(), drawn: None };
                }
                sizes[i].height(column, line_height)
            }).collect()
        })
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
        self.go_to_row(row_idx);

        self.play_row(
            row_idx,
            0.0,
            9.0,
            format!("Sample {} of {}", n + 1, candidates.len()),
            player,
        )
    }

    pub fn play_selected(&mut self, player: &mut AudioPlayer) -> Option<String> {
        let row_idx = self.selected_rows.iter().next().copied()?;
        self.play_row(row_idx, 0.0, 20.0, "Line".to_string(), player)
    }

    /// Selects and scrolls to the line spoken at `seconds`, or the nearest one, clearing
    /// filters that could hide it. Plays from that moment when asked.
    pub fn show_moment(&mut self, seconds: f64, play: bool, player: &mut AudioPlayer) -> Option<String> {
        self.commit_edit();
        let row_idx = self.row_at(seconds)?;
        self.show_row(row_idx, seconds, play, player)
    }

    /// The same for one particular line, which may have changed since it was read.
    pub fn show_line(&mut self, line: &LineRef, play: bool, player: &mut AudioPlayer) -> Option<String> {
        self.commit_edit();
        if let Some(row_idx) = self.find_line(line) {
            return self.show_row(row_idx, line.start, play, player);
        }
        let row_idx = self.row_at(line.start)?;
        self.show_row(row_idx, line.start, play, player)
            .or_else(|| Some("That line is no longer in this project. This is the nearest one.".into()))
    }

    /// Where a line is now: unchanged, edited, or its words inside another line around the
    /// same time after a split, merge or regroup.
    fn find_line(&self, line: &LineRef) -> Option<usize> {
        const SAME: f64 = 0.01;
        let split = |text: &str| -> Vec<String> { text.split_whitespace().map(str::to_lowercase).collect() };
        let wanted = split(&line.text);
        let rows = &self.project.as_ref()?.rows;
        rows.iter()
            .enumerate()
            .filter(|(_, r)| r.source == line.source)
            .filter(|(_, r)| r.start <= line.end.max(line.start) + SAME && r.end.max(r.start) >= line.start - SAME)
            .filter_map(|(i, r)| {
                let same_text = r.text == line.text;
                // Two people can start at the same moment on one track.
                let same_place = r.speaker == line.speaker && (r.start - line.start).abs() <= SAME;
                let words = split(&r.text);
                let shared = wanted.iter().filter(|w| words.contains(w)).count();
                // A few common words in someone else's line don't make it this one.
                let same_words = shared > 0 && shared * 2 >= wanted.len().min(words.len());
                (same_text || same_place || same_words)
                    .then_some((i, (same_text, same_place, shared, i == line.index)))
            })
            // The first of equals.
            .rev()
            .max_by_key(|&(_, likeness)| likeness)
            .map(|(i, _)| i)
    }

    fn row_at(&self, seconds: f64) -> Option<usize> {
        let rows = &self.project.as_ref()?.rows;
        // Zero inside a line. Of overlapping lines, the one that started last.
        let distance = |r: &TranscriptRow| (r.start - seconds).max(seconds - r.end).max(0.0);
        (0..rows.len()).min_by(|&a, &b| {
            distance(&rows[a]).total_cmp(&distance(&rows[b])).then(rows[b].start.total_cmp(&rows[a].start))
        })
    }

    fn show_row(&mut self, row_idx: usize, seconds: f64, play: bool, player: &mut AudioPlayer) -> Option<String> {
        self.project.as_ref()?.rows.get(row_idx)?;
        self.filter_speaker = None;
        self.only_needs_review = false;
        self.search_query.clear();
        self.go_to_row(row_idx);
        if play { self.play_row(row_idx, seconds, 20.0, "Line".to_string(), player) } else { None }
    }

    /// Plays a line, from `from` if that is inside it.
    fn play_row(
        &mut self,
        row_idx: usize,
        from: f64,
        limit_secs: f64,
        kind: String,
        player: &mut AudioPlayer,
    ) -> Option<String> {
        self.number_lines();
        self.follow_player(player);
        let proj = self.project.as_ref()?;
        let row = proj.rows.get(row_idx)?;
        player.play_from(proj, &row.source, PlaybackMeta {
            row_index: row_idx,
            start_secs: if from < row.end { from.max(row.start) } else { row.start },
            end_secs: row.end,
            duration_secs: 0.0,
            kind_label: kind,
            source_label: row.source.to_uppercase(),
            text_preview: row.text.chars().take(140).collect(),
            audio_path: PathBuf::new(),
            limit_secs,
        })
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
        self.number_lines();
        let numbers = self.ids.numbers();
        let proj = self.project.as_mut()?;
        let mut prev = Vec::new();
        for &k in ids {
            if let Some(row) = proj.rows.get_mut(k) {
                let before = row.clone();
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
                if *row != before {
                    prev.push((numbers[k], before));
                }
            }
        }
        // A click that changes nothing is no step, and leaves Redo alone.
        if prev.is_empty() {
            return Some("Nothing to change.".to_string());
        }
        let count = prev.len();
        push_undo(&mut self.undo_stack, EditAction::UpdateRows(prev));
        self.redo_stack.clear();
        self.rebuild_sample_picks();
        self.save_edit();
        Some(format!("Updated {}.", components::count(count, "line")))
    }

    pub fn merge_selected_rows(&mut self) -> Option<String> {
        self.commit_edit();
        if self.selected_rows.len() < 2 {
            return Some("Select 2 or more lines to merge.".to_string());
        }
        let proj = self.project.as_ref()?;
        let ids: Vec<usize> = self
            .selected_rows
            .iter()
            .copied()
            .filter(|&i| i < proj.rows.len())
            .collect();
        if ids.len() < 2 {
            return Some("Select 2 or more lines to merge.".to_string());
        }
        let tracks = ids.iter().map(|&i| proj.rows[i].source.as_str()).collect::<BTreeSet<_>>().len();
        let before = self.all_lines();
        push_undo(&mut self.undo_stack, EditAction::ReplaceAllRows(before));
        self.redo_stack.clear();
        let proj = self.project.as_mut()?;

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

        self.change_lines(|rows, lines| {
            lines::take_out(rows, &ids[1..]);
            lines::take_out(lines, &ids[1..]);
        });

        self.select_row(first);
        self.editing_row = None;
        self.rebuild_sample_picks();
        self.save_edit();
        let merged = format!("Merged {} into one.", components::count(ids.len(), "line"));
        // A line has one track.
        Some(if tracks > 1 { format!("{merged} They are from different tracks, and Play Line plays only the first one's.") } else { merged })
    }

    pub fn merge_duplicate_speaker(&mut self, dup_idx: usize, target_idx: usize) -> Option<String> {
        let proj = self.project.as_mut()?;
        if dup_idx == target_idx || dup_idx >= proj.names.len() || target_idx >= proj.names.len() {
            return None;
        }
        let target_name = proj.speaker_label(target_idx);
        let new_target = if target_idx > dup_idx {
            target_idx - 1
        } else {
            target_idx
        };
        let action = self.merge_voices(dup_idx, new_target)?;
        let moved = if let EditAction::MergeVoices { lines, .. } = &action { lines.len() } else { 0 };
        push_undo(&mut self.undo_stack, action);
        self.redo_stack.clear();
        self.assign_voice_of_selection();
        self.rebuild_sample_picks();
        self.save_edit();
        Some(format!(
            "Merged {} into {} (#{:02}).",
            components::count(moved, "line"),
            target_name,
            new_target + 1
        ))
    }

    /// Moves the lines of voice `from` to another and removes it. `into` is the other voice's
    /// number without it. Returns the way back.
    fn merge_voices(&mut self, from: usize, into: usize) -> Option<EditAction> {
        self.number_lines();
        let numbers = self.ids.numbers();
        let proj = self.project.as_mut()?;
        let remap = |index: usize| match index {
            i if i == from => into,
            i if i > from => i - 1,
            i => i,
        };
        let lines = proj.rows.iter().zip(numbers).filter(|(row, _)| row.speaker == from).map(|(_, &line)| line).collect();
        for row in &mut proj.rows {
            row.speaker = remap(row.speaker);
        }
        let voice = proj.names.merge(from, if into >= from { into + 1 } else { into });
        // So asking for the old count separates the voices again.
        let expected = std::mem::replace(&mut proj.expected_speakers, proj.names.len());
        let (active, assign, filter) = (self.active_speaker, self.assign_speaker, self.filter_speaker);
        self.active_speaker = remap(active);
        self.assign_speaker = remap(assign);
        self.filter_speaker = filter.map(remap);
        self.focus_speaker_input = None;
        Some(EditAction::MergeVoices { from, into, voice, lines, expected, active, assign, filter })
    }

    /// Goes one step back, or forward again. Returns the step the other way.
    fn take_step(&mut self, step: EditAction, back: bool) -> Option<EditAction> {
        self.number_lines();
        let was = (self.active_speaker, self.assign_speaker, self.filter_speaker);
        let choose = |wb: &mut Self, chosen: (usize, usize, Option<usize>)| {
            wb.focus_speaker_input = None;
            (wb.active_speaker, wb.assign_speaker, wb.filter_speaker) = chosen;
        };
        Some(match step {
            EditAction::UpdateRows(rows) => {
                let at = self.rows_by_line();
                let proj = self.project.as_mut()?;
                let rows = rows.into_iter().filter_map(|(line, row)| {
                    Some((line, std::mem::replace(proj.rows.get_mut(*at.get(&line)?)?, row)))
                });
                EditAction::UpdateRows(rows.collect())
            }
            EditAction::ReplaceAllRows(lines) => EditAction::ReplaceAllRows(self.put_lines(lines)?),
            EditAction::MergeVoices { from, into, .. } if !back => self.merge_voices(from, into)?,
            EditAction::MergeVoices { from, into, voice, lines, expected, active, assign, filter } => {
                let moved: std::collections::HashSet<_> = lines.iter().collect();
                let proj = self.project.as_mut()?;
                for (row, line) in proj.rows.iter_mut().zip(self.ids.numbers()) {
                    if moved.contains(line) {
                        row.speaker = from;
                    } else if row.speaker >= from {
                        row.speaker += 1;
                    }
                }
                proj.names.put_back(from.min(proj.names.len()), voice.clone());
                proj.expected_speakers = expected.max(proj.names.len());
                choose(self, (active, assign, filter));
                EditAction::MergeVoices { from, into, voice, lines, expected, active, assign, filter }
            }
            EditAction::Outside { rows, from, to, active, assign, filter } => {
                let rows = match rows {
                    Some(lines) => Some(self.put_lines(lines)?),
                    None => None,
                };
                let proj = self.project.as_mut()?;
                let all = proj.expected_speakers == proj.names.len();
                proj.names = carry_names(&proj.names, &from, &to);
                if all {
                    proj.expected_speakers = proj.names.len();
                }
                self.focus_speaker_input = None;
                // With the same voices, what is chosen now still fits.
                if from.len() != to.len() {
                    choose(self, (active, assign, filter));
                }
                EditAction::Outside { rows, from: to, to: from, active: was.0, assign: was.1, filter: was.2 }
            }
            EditAction::ReplaceProject { rows, names, expected, active, assign, filter } => {
                let rows = self.put_lines(rows)?;
                let proj = self.project.as_mut()?;
                let expected = expected.max(names.len());
                let names = std::mem::replace(&mut proj.names, names);
                let expected = std::mem::replace(&mut proj.expected_speakers, expected);
                choose(self, (active, assign, filter));
                EditAction::ReplaceProject { rows, names, expected, active: was.0, assign: was.1, filter: was.2 }
            }
        })
    }

    /// Puts other lines in place of all, and returns those.
    fn put_lines(&mut self, lines: Lines) -> Option<Lines> {
        self.change_lines(|rows, ids| Lines { rows: std::mem::replace(rows, lines.rows), ids: std::mem::replace(ids, lines.ids) })
    }

    fn after_step(&mut self) {
        let last = self.project.as_ref().map_or(0, |p| p.names.len().saturating_sub(1));
        self.active_speaker = self.active_speaker.min(last);
        self.assign_speaker = self.assign_speaker.min(last);
        self.filter_speaker = self.filter_speaker.filter(|&s| s <= last);
        self.editing_row = None;
        self.assign_voice_of_selection();
        self.rebuild_sample_picks();
        self.save_edit();
    }

    pub fn undo(&mut self) -> Option<String> {
        self.commit_edit();
        let step = self.undo_stack.pop()?;
        let step = self.take_step(step, true)?;
        self.redo_stack.push(step);
        self.after_step();
        Some("Undid last edit.".to_string())
    }

    pub fn redo(&mut self) -> Option<String> {
        self.commit_edit();
        let step = self.redo_stack.pop()?;
        let step = self.take_step(step, false)?;
        self.undo_stack.push(step);
        self.after_step();
        Some("Redid edit.".to_string())
    }

    /// Shows the project with new voice groups. With `undo`, one step goes back to the old ones.
    pub(crate) fn show_regrouped(&mut self, project: Project, undo: bool, player: &mut AudioPlayer) {
        let rows = self.all_lines();
        let before = self.project.as_mut().map(|p| (std::mem::take(&mut p.names), p.expected_speakers));
        self.load_project(project, player);
        if let Some((names, expected)) = before.filter(|_| undo) {
            let (active, assign) = (self.active_speaker, self.assign_speaker);
            push_undo(&mut self.undo_stack, EditAction::ReplaceProject { rows, names, expected, active, assign, filter: None });
        }
    }

    pub fn replace_all_matches(&mut self) -> Option<String> {
        self.commit_edit();
        let needle = self.search_query.trim().to_string();
        if needle.is_empty() {
            return Some("Enter search text first.".to_string());
        }
        self.number_lines();
        // Only touch lines the current voice and review filters show.
        let visible = self.filtered_indices();
        let proj = self.project.as_ref()?;
        let mut found = false;
        let changed: Vec<(usize, String)> = visible.into_iter()
            .filter(|&row| proj.rows[row].text.contains(&needle))
            .inspect(|_| found = true)
            .map(|row| (row, proj.rows[row].text.replace(&needle, &self.replace_with)))
            .filter(|(row, text)| proj.rows[*row].text != *text)
            .collect();
        if !found {
            return Some("No exact matches in the lines shown. Replace matches capitals exactly.".to_string());
        }
        if changed.is_empty() {
            return Some("The new text is the same, so nothing changed.".to_string());
        }
        // As when a line is cleared by hand, one without words goes.
        let emptied = changed.iter().filter(|(_, text)| text.trim().is_empty()).count();
        let before = if emptied > 0 {
            EditAction::ReplaceAllRows(self.all_lines())
        } else {
            EditAction::UpdateRows(changed.iter().filter_map(|&(row, _)| Some((self.line_at(row)?, proj.rows[row].clone()))).collect())
        };
        push_undo(&mut self.undo_stack, before);
        self.redo_stack.clear();
        let count = changed.len() - emptied;
        self.change_lines(|rows, ids| {
            let mut gone = Vec::new();
            for (row, text) in changed {
                if text.trim().is_empty() {
                    gone.push(row);
                } else {
                    rows[row].text = text;
                    // Word timings describe the old text.
                    rows[row].words.clear();
                }
            }
            lines::take_out(rows, &gone);
            lines::take_out(ids, &gone);
        });
        self.rebuild_sample_picks();
        self.save_edit();
        let lines = components::count(count, "line");
        Some(match emptied {
            0 => format!("Replaced text in {lines}."),
            _ => format!("Replaced text in {lines} and deleted {emptied} that had no text left. Undo brings them back."),
        })
    }

    /// `known` says whether Known Voices has someone of this name.
    pub fn show(&mut self, ui: &mut Ui, player: &mut AudioPlayer, known: &dyn Fn(&str) -> bool) -> WorkbenchAction {
        self.number_lines();
        self.follow_player(player);
        self.in_review = true;
        let action = self.show_review(ui, player, known);
        self.in_review = false;
        self.follow_player(player);
        self.save_when_due(ui.ctx());
        action
    }

    fn show_review(&mut self, ui: &mut Ui, player: &mut AudioPlayer, known: &dyn Fn(&str) -> bool) -> WorkbenchAction {
        let mut action = WorkbenchAction::None;

        // Keyboard shortcuts when not editing text
        // Space and the arrows belong to a button that has the focus, but not to a line, which
        // has none of its own.
        let focused = ui.memory(|m| m.focused());
        let on_line = self.line_with_focus.take().is_some_and(|line| focused == Some(line));
        let free = focused.is_none() || on_line;
        let was_at = self.selected_rows.iter().next().copied();
        if !ui.ctx().text_edit_focused() && !crate::focus::dialog_open(ui.ctx()) && self.editing_row.is_none() && self.project.is_some() {
            if free && ui.input(|i| i.key_pressed(Key::Space)) {
                if player.is_playing() {
                    player.stop();
                } else {
                    if let (true, Some(&first)) = (self.selected_rows.is_empty(), self.filtered_indices().first()) {
                        self.select_row(first);
                    }
                    if let Some(msg) = self.play_selected(player) {
                        action = WorkbenchAction::StatusMessage(msg);
                    }
                }
            }
            if free && ui.input(|i| i.key_pressed(Key::Escape)) {
                self.selected_rows.clear();
                self.anchor_row = None;
            }
            if ui.input(|i| i.key_pressed(Key::J) || free && i.key_pressed(Key::ArrowDown)) {
                let filtered = self.filtered_indices();
                if !filtered.is_empty() {
                    let cur = self.selected_rows.iter().next().copied();
                    let next_pos = cur
                        .and_then(|c| filtered.iter().position(|&r| r == c))
                        .map(|p| (p + 1).min(filtered.len() - 1))
                        .unwrap_or(0);
                    self.go_to_row(filtered[next_pos]);
                }
            }
            if ui.input(|i| i.key_pressed(Key::K) || free && i.key_pressed(Key::ArrowUp)) {
                let filtered = self.filtered_indices();
                if !filtered.is_empty() {
                    let cur = self.selected_rows.iter().next().copied();
                    let prev_pos = cur
                        .and_then(|c| filtered.iter().position(|&r| r == c))
                        .map(|p| p.saturating_sub(1))
                        .unwrap_or(0);
                    self.go_to_row(filtered[prev_pos]);
                }
            }
            if ui.input(|i| i.key_pressed(Key::N)) {
                if let Some(proj) = &self.project {
                    let filtered = self.filtered_indices();
                    let cur = self.selected_rows.iter().next().copied();
                    let next_rev = filtered
                        .iter()
                        .copied()
                        .find(|&r| cur.is_none_or(|c| r > c) && proj.rows[r].needs_review)
                        .or_else(|| {
                            filtered
                                .iter()
                                .copied()
                                .find(|&r| proj.rows[r].needs_review)
                        });
                    if let Some(r) = next_rev {
                        self.go_to_row(r);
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

        // The focus goes along to another line.
        let is_at = self.selected_rows.iter().next().copied();
        if on_line && is_at.is_some() && is_at != was_at {
            self.focus_line = is_at;
        }

        if self.project.is_none() {
            return self.show_empty_state(ui);
        }

        // Full-bleed studio workbench
        self.select_only_shown_rows();

        // Two equal-height rounded cards with fluid workspace split
        let avail = ui.available_size();
        let pane_h = (avail.y - 10.0).max(320.0);
        let narrow = avail.x < 1070.0;
        let left_w = (avail.x * 0.27).clamp(if narrow { 304.0 } else { 320.0 }, 380.0);
        let right_w = (avail.x - left_w - 16.0).max(340.0);

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;

            ui.allocate_ui_with_layout(
                Vec2::new(left_w, pane_h),
                Layout::top_down(Align::Min),
                |ui| {
                    panel_frame().show(ui, |ui| {
                        ui.set_width(left_w - 34.0);
                        if narrow {
                            ui.spacing_mut().item_spacing.x = 8.0;
                        }
                        ui.set_min_height(pane_h - 34.0);
                        ui.set_max_height(pane_h - 34.0);
                        if let Some(a) = self.show_speakers_pane(ui, player, known) {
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
                        if let Some(a) = self.show_transcript_pane(ui, player, narrow) {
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
            &format!("Drop an audio or video file anywhere in this window, start a new transcription, or open an existing {} or VoiceDesk (.vdesk) project.", crate::spec::app_name()),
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
        known: &dyn Fn(&str) -> bool,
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
                crate::theme::mono(ui, format!("{named}/{total}"), 12.0)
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
                    self.save_edit();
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
        let mut trigger_name: Option<(usize, String)> = None;
        let mut changed_name = false;

        // Precompute duplicate speaker names (matches first earlier speaker with identical trimmed lowercase name)
        let names = &self.project.as_ref().unwrap().names;
        if self.doubles.0 != *names {
            let mut first_seen: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            let doubles = names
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
                .collect();
            self.doubles = (names.to_vec(), doubles);
        }

        ScrollArea::vertical()
            .id_salt("speaker_roster_scroll")
            .max_height(list_height)
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
            .show_following(ui, |ui| {
                let row_inner_w = (ui.available_width() - 16.0).max(240.0);
                let n = self.project.as_ref().map(|p| p.names.len()).unwrap_or(0);
                let heights = self.voice_heights;
                let mut notes: Vec<Option<VoiceNote>> = self.project.as_ref().map(|p| (0..n).map(|i| voice_note(p, i, self.doubles.1.get(i).copied().flatten(), known)).collect()).unwrap_or_default();
                let has_note: Vec<bool> = notes.iter().map(Option::is_some).collect();
                let typing = self.focus_speaker_input.or(self.typing_name.take());
                components::rows_in_sight(ui, n, |i| heights[has_note[i] as usize], typing, |ui, i| {
                    let top = ui.cursor().top();
                    let is_active = self.active_speaker == i;
                    let col = speaker_color(i);
                    let line_count = self.sample_picks.get(i).map(|v| v.len()).unwrap_or(0);
                    let note = notes[i].take();

                    let row_frame = egui::Frame::new()
                        .fill(if is_active {
                            row_selected()
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(6, 3));

                    let voice = self.project.as_ref().and_then(|p| p.names.id(i)).unwrap_or_default().to_owned();
                    let resp_frame = row_frame.show(ui, |ui| components::own(ui, ("voice", &voice), |ui| {
                        ui.set_width(row_inner_w);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.horizontal(|ui| {
                                ui.set_min_height(34.0);
                                ui.spacing_mut().item_spacing.x = 6.0;
                                // 01, 02 tabular monospace index
                                ui.add_sized(
                                    [24.0, 30.0],
                                    egui::Label::new(
                                        crate::theme::mono(ui, format!("{:02}", i + 1), 13.0)
                                            .color(col),
                                    ),
                                );

                                // Exact fixed input width — same on EVERY row (no duplicate column!)
                                let input_w = (row_inner_w - 24.0 - 32.0 - 42.0 - 22.0).max(90.0);
                                let input_id = Id::unique(("speaker_name_input", &voice));
                                // Before the box, so it also gets what is typed in this frame.
                                if self.focus_speaker_input == Some(i) {
                                    ui.memory_mut(|m| m.request_focus(input_id));
                                    self.focus_speaker_input = None;
                                }
                                let name_val = &mut self.project.as_mut().unwrap().names[i];
                                let resp = ui.scope(|ui| {
                                    if matches!(note, Some(VoiceNote::Double(_))) {
                                        ui.visuals_mut().widgets.inactive.bg_stroke =
                                            Stroke::new(1.0_f32, theme::WARN_BORDER);
                                    }
                                    components::text_box(ui, input_id, [input_w, 30.0], Margin::symmetric(8, 6), name_val, |edit| {
                                        edit.hint_text(format!("Voice {:02}", i + 1)).char_limit(60)
                                    })
                                    .accessible_name(format!("Name of Voice {:02}", i + 1))
                                }).inner;
                                if resp.has_focus() {
                                    self.typing_name = Some(i);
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
                                crate::focus::button(&play_resp, &format!("Play a sample of Voice {:02}", i + 1));
                                if play_resp.on_hover_text("Play sample").clicked() {
                                    trigger_sample = Some(i);
                                }

                                // Clickable tabular line count
                                let cnt_resp = ui
                                    .add_sized(
                                        [42.0, 30.0],
                                        egui::Button::new(
                                            crate::theme::mono(ui, line_count.to_string(), 12.5)
                                                .color(if self.filter_speaker == Some(i) {
                                                    accent()
                                                } else {
                                                    MUTED
                                                }),
                                        )
                                        .small()
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE),
                                    )
                                    .on_hover_text("Show all lines for this speaker")
                                    .accessible_name(format!("Show {} of Voice {:02}", components::count(line_count, "line"), i + 1));
                                if cnt_resp.clicked() {
                                    trigger_filter_only = Some(i);
                                }
                            });

                            // A calm note, mostly with one thing to do about it.
                            if let Some(note) = &note {
                                let (dot, text, link, tip) = match note {
                                    VoiceNote::Double(into) => (YELLOW, format!("Sounds like {:02}", into + 1), "Merge", format!("Merge all lines from {:02} into {:02}", i + 1, into + 1)),
                                    VoiceNote::Named(before) => (GREEN, "Recognized by voice".into(), "Undo", if before.is_empty() { "Take the name away again".into() } else { format!("Call this voice {before} again") }),
                                    VoiceNote::Maybe(name) => (YELLOW, format!("Sounds like {name}"), "Use Name", format!("Call this voice {name}")),
                                    VoiceNote::Known => (GREEN, "Known voice".into(), "", String::new()),
                                    VoiceNote::Unknown => (RED, "Voice not recognized".into(), "", String::new()),
                                };
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    ui.add_space(25.0);
                                    let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                    ui.painter().circle_filled(dot_r.center(), 3.0, dot);
                                    crate::ui::page::name(ui, RichText::new(text).size(11.5).color(theme::INK_3), 76.0);
                                    let button = egui::Button::new(RichText::new(link).size(11.5).color(accent()))
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE)
                                        .min_size(Vec2::new(0.0, 18.0));
                                    if link.is_empty() {
                                        // As high as with a button.
                                        ui.add_visible(false, button);
                                    } else if ui.add(button).on_hover_text(tip).clicked() {
                                        match note {
                                            VoiceNote::Double(into) => trigger_merge_dup = Some((i, *into)),
                                            VoiceNote::Named(name) | VoiceNote::Maybe(name) => trigger_name = Some((i, name.clone())),
                                            VoiceNote::Known | VoiceNote::Unknown => {}
                                        }
                                    }
                                });
                            }
                        });
                    }));

                    // Left 3px purple accent bar only on active speaker (no yellow borders!)
                    if is_active {
                        let r = resp_frame.response.rect;
                        let bar = egui::Rect::from_min_size(
                            egui::pos2(r.left(), r.top() + 3.0),
                            Vec2::new(3.0, (r.height() - 6.0).max(4.0)),
                        );
                        ui.painter().rect_filled(bar, 1.5, accent());
                    }
                    ui.add_space(4.0);
                    self.voice_heights[note.is_some() as usize] = ui.cursor().top() - top;
                });
            });

        if changed_name {
            self.save_soon();
        }
        if let Some((dup_i, target_i)) = trigger_merge_dup {
            if let Some(msg) = self.merge_duplicate_speaker(dup_i, target_i) {
                out_action = Some(WorkbenchAction::StatusMessage(msg));
            }
        }
        if let Some((i, name)) = trigger_name {
            if let Some(p) = self.project.as_mut() {
                p.names[i] = name;
            }
            self.active_speaker = i;
            self.save_edit();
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
            self.save_edit();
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
        // A small window: the controls take two rows, and the speaker is under the time.
        narrow: bool,
    ) -> Option<WorkbenchAction> {
        if narrow {
            ui.spacing_mut().item_spacing.x = 8.0;
        }
        let mut out_action = None;
        let mut filtered = self.filtered_indices();
        let (title, mut total_rows, review_count, model_badge, lang_badge, speaker_labels) = {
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
            let gap = ui.spacing().item_spacing.x;
            let buttons = if narrow { 140.0 } else { 270.0 + 3.0 * gap };
            let label = self.save_label(narrow);
            // Something not saved matters more than the language.
            let lang_badge = lang_badge.filter(|_| self.save_ok && (!narrow || label.is_none()));
            let badge = if lang_badge.is_some() { 36.0 + gap } else { 0.0 };
            let room = ui.available_width() - buttons - badge;
            let status = label.map(|(text, color)| {
                let text = RichText::new(text).size(12.5).color(color);
                let full = egui::WidgetText::from(text.clone())
                    .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body)
                    .size()
                    .x;
                (text, (full.ceil() + 1.0).min(room - gap - 100.0).max(80.0))
            });
            let title_w = (room - status.as_ref().map_or(0.0, |(_, w)| w + gap)).max(80.0);
            ui.scope(|ui| {
                ui.set_max_width(title_w);
                ui.add(egui::Label::new(section_title(&title)).truncate());
            });
            if let Some((text, width)) = status {
                ui.scope(|ui| {
                    ui.set_max_width(width);
                    let label = ui.add(egui::Label::new(text).truncate());
                    if !self.save_ok {
                        // Screen readers get the reason too, as soon as saving fails.
                        let spoken = format!("Not Saved: {}", self.why_not_saved());
                        label.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Label, true, &spoken));
                        ui.ctx().accesskit_node_builder(label.id, |node| node.set_live(egui::accesskit::Live::Polite));
                        label.on_hover_text(self.why_not_saved());
                    }
                });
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
                if !narrow {
                    ui.add_space(8.0);
                    ui.label(
                        crate::theme::mono(ui, format!("{} / {}", filtered.len(), components::count(total_rows, "line")), 12.5)
                            .color(MUTED),
                    );
                }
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
            egui::ComboBox::from_id_salt("workbench_speaker_filter").show_named(ui, "Show Lines Of", 155.0, filter_label, |ui| {
                    ui.selectable_value(&mut self.filter_speaker, None, "All Speakers");
                    let height = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
                    components::rows_in_sight(ui, speaker_labels.len(), |_| height, None, |ui, i| {
                        ui.selectable_value(
                            &mut self.filter_speaker,
                            Some(i),
                            RichText::new(&speaker_labels[i]).color(speaker_color(i)),
                        );
                    });
                });

            let right_controls_reserve = match (narrow, review_count) {
                (true, _) => 0.0_f32,
                (false, 0) => 294.0,
                _ => 354.0,
            };
            let search_w = (ui.available_width() - right_controls_reserve).max(120.0);
            ui.add_sized(
                [search_w, 34.0],
                TextEdit::singleline(&mut self.search_query)
                    .id(Id::unique("find_in_review"))
                    .hint_text("Find words or 00:12:34")
                    .margin(Margin::symmetric(10, 8)),
            ).accessible_name("Find Words or a Time");

            if narrow {
                return;
            }
            self.filter_buttons(ui, review_count);
        });
        if narrow {
            ui.horizontal(|ui| self.filter_buttons(ui, review_count));
        }

        // Optional Find & Replace bar
        if self.show_replace {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(muted("Replace with:"));
                let w = (ui.available_width() - 110.0).clamp(90.0, 240.0);
                ui.add_sized(
                    [w, 32.0],
                    TextEdit::singleline(&mut self.replace_with)
                        .id(Id::unique("replace_in_review"))
                        .hint_text("Replacement text")
                        .margin(Margin::symmetric(8, 7)),
                ).accessible_name("Replace With");
                if ui
                    .add(secondary_button("Replace All").min_size(Vec2::new(0.0, 32.0)))
                    .clicked()
                {
                    if let Some(msg) = self.replace_all_matches() {
                        out_action = Some(WorkbenchAction::StatusMessage(msg));
                    }
                    // Lines may be gone, and others may not match any more.
                    filtered = self.filtered_indices();
                    total_rows = self.project.as_ref().map_or(0, |p| p.rows.len());
                    self.select_only_shown_rows();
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
                    self.go_to_row(nearest_idx);
                }
            }
        }

        ui.add_space(8.0);

        // Virtualized Transcript Table (exact height so action bar + keycap row stay INSIDE the closed right panel!)
        let table_height = (ui.available_height() - if narrow { 144.0 } else { 134.0 }).max(if narrow { 100.0 } else { 160.0 });
        let mut clicked_row: Option<(usize, bool, bool)> = None; // (row_idx, shift, ctrl)
        let mut play_row_idx: Option<usize> = None;
        let mut commit_edit: Option<(usize, String)> = None;
        let mut cancel_edit = false;
        let mut editor_drawn = false;
        let mut drawn: Vec<(usize, f32)> = Vec::new();
        let mut start_edit: Option<(usize, String)> = None;

        let scroll_to_filtered_idx = self
            .scroll_to_row
            .take()
            .and_then(|target| filtered.iter().position(|&r| r == target));

        let chosen = self.selected_rows.iter().next().map(|&row| line_id(self.line_at(row)));
        crate::focus::list(ui, chosen, |ui| {
            let table = egui::Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(10))
            .show(ui, |ui| {
                // Zero column spacing so header & rows render as ONE seamless surface (no separate boxes!)
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let inner_w = ui.available_width();
                ui.set_max_width(inner_w);
                let time_w = 84.0_f32;
                let spk_w = if narrow { 0.0 } else { 104.0_f32 };
                let chk_w = if narrow { 30.0 } else { 54.0_f32 };
                let text_w = (inner_w - time_w - spk_w - chk_w - 13.0).max(180.0);

                // Every line gets the height of its whole text, so none is ever cut off.
                let mut row_heights = self.line_heights(ui, &filtered, text_w);
                if narrow {
                    // The time and the speaker take two rows.
                    row_heights.iter_mut().for_each(|h| *h = h.max(48.0));
                }

                let mut builder = TableBuilder::new(ui)
                    .id_salt("transcript_table")
                    .striped(false)
                    .resizable(false)
                    .max_scroll_height(table_height)
                    .min_scrolled_height(table_height)
                    // The bar below stays where it is when a filter leaves a few lines.
                    .auto_shrink(false)
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::exact(time_w));
                if !narrow {
                    builder = builder.column(Column::exact(spk_w));
                }
                builder = builder
                    .column(Column::exact(text_w))
                    .column(Column::exact(chk_w));

                if let Some(f_idx) = scroll_to_filtered_idx {
                    builder = builder.scroll_to_row(f_idx, Some(Align::Center));
                }

                builder
                    .header(34.0, |mut header| {
                        let counted = format!("Transcript  ·  {} / {}", filtered.len(), components::count(total_rows, "line"));
                        let titles: &[&str] = if narrow { &["Time", &counted, ""] } else { &["Time", "Speaker", "Transcript", "Review"] };
                        for (column, &t) in titles.iter().enumerate() {
                            header.col(|ui| {
                                let r = ui.max_rect();
                                ui.painter().rect_filled(r, 0.0, TABLE_HEADER);
                                ui.painter().line_segment(
                                    [r.left_bottom(), r.right_bottom()],
                                    Stroke::new(1.0_f32, BORDER),
                                );
                                ui.add_space(if column == 0 { TIME_INSET } else { CELL_INSET });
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
                            let line = self.line_at(row_idx);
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
                                row_selected()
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
                                        if is_playing_row { GREEN } else { accent() },
                                    );
                                }
                                ui.add_space(TIME_INSET);
                                let resp = crate::focus::follow(ui, |ui| ui.interact(r, line_id(line), Sense::click()));
                                let whole = egui::Rect::from_x_y_ranges(r.left()..=r.left() + time_w + spk_w + text_w + chk_w, r.y_range().intersection(ui.clip_rect().y_range()));
                                crate::focus::ring(&resp, whole.shrink2(Vec2::new(2.0, 1.0)));
                                let mark = if needs_review { ", needs review" } else { "" };
                                crate::focus::chosen(&resp, egui::Role::ListBoxOption, is_selected, &format!("{}, {spk_name}{mark}: {text_str}", format_timestamp(start_s)));
                                if self.focus_line == Some(row_idx) {
                                    resp.request_focus();
                                    self.focus_line = None;
                                }
                                if resp.has_focus() {
                                    self.line_with_focus = Some(resp.id);
                                    let arrows = egui::EventFilter { vertical_arrows: true, ..Default::default() };
                                    ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, arrows));
                                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                                        start_edit = Some((row_idx, text_str.clone()));
                                        self.focus_after_edit = true;
                                    }
                                }
                                // Selectable text takes the clicks on it, so count those as clicks on the line too.
                                let time = crate::theme::mono(ui, format_timestamp(start_s), 12.5)
                                    .color(if is_playing_row { GREEN } else { MUTED });
                                let resp = resp | if narrow {
                                    let speaker = semibold(&spk_name).size(12.5).color(speaker_color(spk_idx));
                                    let cell = egui::Rect::from_center_size(r.center() + Vec2::new(5.0, 0.0), Vec2::new(r.width() - 10.0, 34.0));
                                    ui.scope_builder(egui::UiBuilder::new().max_rect(cell).layout(Layout::top_down(Align::Min)), |ui| {
                                        ui.spacing_mut().item_spacing.y = 2.0;
                                        ui.label(time) | ui.add(egui::Label::new(speaker).truncate())
                                    })
                                    .inner
                                } else {
                                    ui.label(time)
                                };
                                if resp.double_clicked() {
                                    play_row_idx = Some(row_idx);
                                } else if resp.clicked() {
                                    let (sh, ct) =
                                        ui.input(|i| (i.modifiers.shift, i.modifiers.command));
                                    clicked_row = Some((row_idx, sh, ct));
                                }
                            });

                            // Col 1: Speaker, except where it is under the time
                            if !narrow {
                                row_ui.col(|ui| {
                                    let r = ui.max_rect();
                                    ui.painter().rect_filled(r, 0.0, bg);
                                    ui.painter().line_segment(
                                        [r.left_bottom(), r.right_bottom()],
                                        Stroke::new(1.0_f32, theme::HAIRLINE),
                                    );
                                    ui.add_space(CELL_INSET);
                                    let resp = ui.interact(
                                        r,
                                        Id::unique(("row_spk", line)),
                                        Sense::CLICK,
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

                            }

                            // Col 2: Transcript text (full wrapped text, inline edit on double-click)
                            row_ui.col(|ui| {
                                let r = ui.max_rect();
                                ui.painter().rect_filled(r, 0.0, bg);
                                ui.painter().line_segment(
                                    [r.left_bottom(), r.right_bottom()],
                                    Stroke::new(1.0_f32, theme::HAIRLINE),
                                );
                                ui.add_space(CELL_INSET);
                                let is_editing = self
                                    .editing_row
                                    .as_ref()
                                    .map(|(k, _)| *k == row_idx)
                                    .unwrap_or(false);

                                if is_editing {
                                    let (_, buf) = self.editing_row.as_mut().unwrap();
                                    editor_drawn = true;
                                    // In the part of a long line that is in sight.
                                    let mut y = r.center().y;
                                    if r.height() > 40.0 {
                                        let seen = r.y_range().intersection(ui.clip_rect().y_range());
                                        y = y.min(seen.max - 18.0).max(seen.min + 18.0).clamp(r.top() + 18.0, r.bottom() - 18.0);
                                    }
                                    let left = ui.cursor().left();
                                    let place = egui::Rect::from_min_size(egui::pos2(left, y - 16.0), Vec2::new(ui.available_width() - 8.0, 32.0));
                                    let edit_resp = crate::focus::follow(ui, |ui| line_editor(ui, place, line, buf, narrow));
                                    edit_resp.request_focus();
                                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                                        commit_edit = Some((row_idx, buf.clone()));
                                    } else if ui.input(|i| i.key_pressed(Key::Escape)) {
                                        cancel_edit = true;
                                    }
                                    if (commit_edit.is_some() || cancel_edit) && std::mem::take(&mut self.focus_after_edit) {
                                        self.focus_line = Some(row_idx);
                                    }
                                } else {
                                    let resp = ui.interact(
                                        r,
                                        Id::unique(("row_txt", line)),
                                        Sense::CLICK,
                                    );
                                    let label = ui.add(
                                        egui::Label::new(
                                            RichText::new(&text_str).size(13.5).color(INK),
                                        )
                                        .wrap(),
                                    );
                                    drawn.push((row_idx, label.rect.height()));
                                    let resp = resp | label;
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
                                        Id::unique(("row_chk", line)),
                                        Sense::CLICK,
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
                for (row_idx, height) in drawn {
                    let size = &mut self.line_sizes[row_idx];
                    if size.drawn != Some((text_w, height)) {
                        size.drawn = Some((text_w, height));
                        ui.ctx().request_repaint();
                    }
                }
            });
            components::round_corners(ui, table.response.rect, 10, PANEL);
            // Its line is scrolled out of sight or pushed out by something else. It keeps the
            // keyboard and gets every letter, and typing brings it back.
            if let Some((row, buf)) = self.editing_row.as_mut().filter(|(row, _)| !editor_drawn && filtered.contains(row)) {
                let row = *row;
                let line = self.ids.numbers().get(row).copied();
                let place = egui::Rect::from_center_size(table.response.rect.center(), Vec2::new(200.0, 32.0));
                let mut hidden = ui.new_child(egui::UiBuilder::new().max_rect(place));
                hidden.set_clip_rect(egui::Rect::NOTHING);
                let edit = line_editor(&mut hidden, place, line, buf, narrow);
                if edit.has_focus() || edit.lost_focus() {
                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                        commit_edit = Some((row, buf.clone()));
                    } else if ui.input(|i| i.key_pressed(Key::Escape)) {
                        cancel_edit = true;
                    }
                    if (commit_edit.is_some() || cancel_edit) && std::mem::take(&mut self.focus_after_edit) {
                        self.focus_line = Some(row);
                    }
                    if ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Key { pressed: true, .. }))) {
                        self.scroll_to_row = Some(row);
                        ui.ctx().request_repaint();
                    }
                }
            }
        });

        // Process table interactions
        if let Some((row_idx, shift, ctrl)) = clicked_row {
            self.ids.clicked = self.line_at(row_idx);
            let (msg, row) = self.commit_edit_before(row_idx);
            if let Some(msg) = msg {
                filtered = self.filtered_indices();
                out_action = Some(WorkbenchAction::StatusMessage(msg));
            }
            // Not when it was the cleared line itself.
            if let Some(row) = row {
                self.click_row(row, shift, ctrl, &filtered);
            }
        }

        // The first click of a double-click may have deleted a cleared line above.
        let same_line = |wb: &Self, row: usize| wb.ids.clicked.and_then(|line| wb.row_of(line)).unwrap_or(row);
        if let Some((row_idx, _)) = start_edit {
            let row_idx = same_line(self, row_idx);
            let (msg, row) = self.commit_edit_before(row_idx);
            if let Some(msg) = msg {
                out_action = Some(WorkbenchAction::StatusMessage(msg));
            }
            self.editing_row = row.and_then(|row| Some((row, self.project.as_ref()?.rows.get(row)?.text.clone())));
        }
        if let Some((row_idx, new_txt)) = commit_edit {
            self.editing_row = Some((row_idx, new_txt));
            if let Some(msg) = self.confirm_edit() {
                out_action = Some(WorkbenchAction::StatusMessage(msg));
            }
        }
        if cancel_edit {
            self.editing_row = None;
        }
        if let Some(r_idx) = play_row_idx {
            let r_idx = same_line(self, r_idx);
            self.select_row(r_idx);
            if let Some(msg) = self.play_row(r_idx, 0.0, 20.0, "Line".to_string(), player) {
                out_action = Some(WorkbenchAction::StatusMessage(msg));
            }
        }

        ui.add_space(8.0);

        // Bottom Action Bar (neutral grey when disabled so all disabled buttons match!)
        let has_sel = !self.selected_rows.is_empty();
        ui.horizontal(|ui| {
            // Leaves room for Merge also while it isn't there, so nothing moves when it comes.
            let tight = !narrow && ui.available_width() < 845.0;
            if tight {
                ui.spacing_mut().item_spacing.x = 8.0;
            }
            // What the list beside it needs to show its whole text.
            let play_size = Vec2::new(if tight { 88.0 } else { 102.0 }, 36.0);
            let play_btn = if has_sel {
                sample_button("Play Line").min_size(play_size)
            } else {
                secondary_button("Play Line").min_size(play_size)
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
            let assign_w = if narrow {
                (ui.available_width() - 94.0).max(80.0)
            } else if tight {
                115.5
            } else {
                128.0
            };
            ui.add_enabled_ui(has_sel, |ui| {
                egui::ComboBox::from_id_salt("workbench_reassign_combo").show_named(ui, "New Speaker", assign_w, cur_assign, |ui| {
                        let height = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
                        components::rows_in_sight(ui, speaker_labels.len(), |_| height, None, |ui, i| {
                            ui.selectable_value(
                                &mut self.assign_speaker,
                                i,
                                RichText::new(&speaker_labels[i]).color(speaker_color(i)),
                            );
                        });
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

            if !narrow {
                self.line_buttons(ui, has_sel, &mut out_action);
            }
        });
        if narrow {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.spacing_mut().button_padding.x = 7.0;
                self.line_buttons(ui, has_sel, &mut out_action);
            });
            return out_action;
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            crate::paint::keycap_hint(ui, "Space", "Play");
            crate::paint::keycap_hint(ui, "J/K", "Move");
            crate::paint::keycap_hint(ui, "N", "Next Review");
            crate::paint::keycap_hint(ui, "Ctrl+Z", "Undo");
            if !self.selected_rows.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(semibold(format!("{} selected", self.selected_rows.len())).color(accent()));
                });
            }
        });

        out_action
    }

    /// `shown` are the lines the filters leave.
    fn click_row(&mut self, row: usize, shift: bool, ctrl: bool, shown: &[usize]) {
        let position = |row: usize| shown.binary_search(&row).ok();
        match (self.anchor_row.and_then(position), position(row)) {
            (Some(from), Some(to)) if shift => {
                self.selected_rows = shown[from.min(to)..=from.max(to)].iter().copied().collect();
                self.assign_speaker = self.project.as_ref().map_or(0, |p| p.rows[row].speaker);
            }
            _ if ctrl => {
                if !self.selected_rows.remove(&row) {
                    self.selected_rows.insert(row);
                }
                self.anchor_row = Some(row);
                self.assign_voice_of_selection();
            }
            _ => self.select_row(row),
        }
        if let Some(line) = self.project.as_ref().and_then(|p| p.rows.get(row)) {
            self.active_speaker = line.speaker;
        }
    }

    /// The buttons after the search box.
    fn filter_buttons(&mut self, ui: &mut Ui, review_count: usize) {
        // Needs Review toggle chip
        let rev_text = if review_count > 0 {
            format!("Needs Review ({review_count})")
        } else {
            "Needs Review".to_string()
        };
        let rev_btn = egui::Button::new(
            RichText::new(&rev_text)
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
        let review = ui.add(rev_btn).on_hover_text("Filter to overlapping speech or uncertain speaker boundaries");
        crate::focus::chosen(&review, egui::Role::Button, self.only_needs_review, &rev_text);
        if review.clicked() {
            self.only_needs_review = !self.only_needs_review;
        }

        let replace = ui.add(secondary_button("Replace").min_size(Vec2::new(0.0, 34.0))).on_hover_text("Toggle Find & Replace");
        crate::focus::chosen(&replace, egui::Role::Button, self.show_replace, "Replace");
        if replace.clicked() {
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
    }

    /// What else can be done with the chosen lines, and undo.
    fn line_buttons(&mut self, ui: &mut Ui, has_sel: bool, out_action: &mut Option<WorkbenchAction>) {
        let small = ui.spacing().button_padding.x < 10.0;
        if ui
            .add_enabled(
                has_sel,
                secondary_button("Mark Reviewed").min_size(Vec2::new(if small { 0.0 } else { 112.0 }, 36.0)),
            )
            .clicked()
        {
            let ids: Vec<usize> = self.selected_rows.iter().copied().collect();
            if let Some(msg) = self.apply_row_changes(&ids, None, None, true) {
                *out_action = Some(WorkbenchAction::StatusMessage(msg));
            }
        }

        if self.selected_rows.len() >= 2
            && ui
                .add(secondary_button("Merge").min_size(Vec2::new(if small { 0.0 } else { 68.0 }, 36.0)))
                .on_hover_text("Combine selected lines into one segment")
                .clicked()
        {
            if let Some(msg) = self.merge_selected_rows() {
                *out_action = Some(WorkbenchAction::StatusMessage(msg));
            }
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let redo_enabled = !self.redo_stack.is_empty();
            if ui
                .add_enabled(
                    redo_enabled,
                    secondary_button("Redo").min_size(Vec2::new(if small { 0.0 } else { 64.0 }, 36.0)),
                )
                .clicked()
            {
                if let Some(msg) = self.redo() {
                    *out_action = Some(WorkbenchAction::StatusMessage(msg));
                }
            }
            let undo_enabled = !self.undo_stack.is_empty();
            if ui
                .add_enabled(
                    undo_enabled,
                    secondary_button("Undo").min_size(Vec2::new(if small { 0.0 } else { 66.0 }, 36.0)),
                )
                .clicked()
            {
                if let Some(msg) = self.undo() {
                    *out_action = Some(WorkbenchAction::StatusMessage(msg));
                }
            }
            let (label, hint) = if self.selected_rows.is_empty() {
                ("Copy All", "Copy every line shown to the clipboard")
            } else {
                ("Copy", "Copy the selected lines to the clipboard. Press Escape to select nothing and copy every line shown.")
            };
            if ui
                .add(secondary_button(label).min_size(Vec2::new(if small { 0.0 } else { 70.0 }, 36.0)))
                .on_hover_text(hint)
                .clicked()
            {
                let (text, count) = self.text_to_copy();
                if crate::this_pc::copy(text) {
                    *out_action = Some(WorkbenchAction::StatusMessage(format!("Copied {} to clipboard.", components::count(count, "line"))));
                }
            }
        });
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
            project.names = ["A", "B", "C", "D"].map(String::from).into();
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

/// The names after a change from `from` to `to`, keeping what else happened to `now` since.
fn carry_names(names: &Names, from: &Names, to: &Names) -> Names {
    if names.len() < from.len() {
        return to.clone();
    }
    let (now, from, to) = (names.voices(), from.voices(), to.voices());
    let (now, added) = now.split_at(from.len());
    let mut voices: Vec<Voice> = if from.len() == to.len() {
        (0..to.len()).map(|i| if now[i] == from[i] { &to[i] } else { &now[i] }.clone()).collect()
    } else {
        // Voices came or went: only the part of the list that differs changes.
        let shorter = from.len().min(to.len());
        let start = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
        let end = from.iter().rev().zip(to.iter().rev()).take(shorter - start).take_while(|(a, b)| a == b).count();
        [&now[..start], &to[start..to.len() - end], &now[now.len() - end..]].concat()
    };
    voices.extend_from_slice(added);
    names.with(voices)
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
    mod found;
    mod found3;
    mod pointing;
    mod saving;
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
        p.names = vec!["Ann".into(), "Bo".into(), String::new()].into();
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
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| { wb.show(ui, player, &|_| false); });
            });
            output.textures_delta.clear();
            output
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

    /// With nothing selected, Copy takes every line shown.
    #[test]
    fn copy_can_reach_the_whole_transcript() {
        let (ctx, mut player) = headless();
        let mut wb = bench();
        draw(&ctx, &mut wb, &mut player, None);
        assert!(wb.selected_rows.is_empty(), "always selects {:?}, so Copy takes one line", wb.selected_rows);
        assert_eq!(wb.text_to_copy(), ("[00:00:00] Ann: hello Bob\n[00:00:01] Bo: hello Bob\n[00:00:02] Voice 03: Hello Bob\n[00:00:03] Bo: bye".into(), 4));
        wb.filter_speaker = Some(1);
        assert_eq!(wb.text_to_copy().1, 2);
        draw(&ctx, &mut wb, &mut player, Some("bye"));
        assert_eq!(wb.text_to_copy(), ("[00:00:03] Bo: bye".into(), 1));
        // Escape selects nothing again.
        let key = egui::Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let _ = ctx.run_ui(egui::RawInput { events: vec![key], ..Default::default() }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| { wb.show(ui, &mut player, &|_| false); });
        });
        assert_eq!(wb.text_to_copy().1, 2);
    }

    #[test]
    fn copied_arabic_and_hebrew_lines_keep_every_character() {
        let mut wb = bench();
        let lines = ["قالت Nova إن الاجتماع الساعة 12:30، أليس كذلك؟", "Nova אמרה שהפגישה ב-12:30."];
        wb.project.as_mut().unwrap().rows = lines.iter().enumerate().map(|(i, line)| row(i as f64, 0, line)).collect();
        assert_eq!(wb.text_to_copy(), (format!("[00:00:00] Ann: {}\n[00:00:01] Ann: {}", lines[0], lines[1]), 2));
    }

    #[test]
    fn clearing_a_line_deletes_it_and_undo_brings_it_back() {
        let mut wb = bench();
        let before = texts(&wb);
        wb.selected_rows = [0, 1, 3].into();
        wb.anchor_row = Some(3);
        wb.editing_row = Some((1, " ".into()));
        assert!(wb.commit_edit().unwrap().contains("Deleted"));
        assert_eq!(texts(&wb), ["hello Bob", "Hello Bob", "bye"]);
        // The same lines stay selected.
        assert_eq!((&wb.selected_rows, wb.anchor_row), (&[0, 2].into(), Some(2)));
        wb.undo();
        assert_eq!(texts(&wb), before);
        wb.redo();
        assert_eq!(texts(&wb).len(), 3);
        wb.undo();
        // Quitting can't be undone, so a line that was only cleared stays.
        wb.editing_row = Some((1, String::new()));
        assert!(wb.save_before_leaving());
        assert_eq!(texts(&wb), before);
        assert!(wb.editing_row.is_none());
    }

    #[test]
    fn clicking_a_line_after_clearing_one_selects_the_clicked_line() {
        let (ctx, mut player) = headless();
        let mut wb = bench();
        wb.editing_row = Some((0, String::new()));
        draw(&ctx, &mut wb, &mut player, Some("bye"));
        assert_eq!(texts(&wb), ["hello Bob", "Hello Bob", "bye"]);
        assert_eq!(wb.selected_rows, [2].into());
    }

    fn drawn(ctx: &egui::Context, wb: &mut WorkbenchState, player: &mut AudioPlayer) -> egui::FullOutput {
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1500.0, 900.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| { egui::CentralPanel::default().show(ui, |ui| { wb.show(ui, player, &|_| false); }); });
        out.textures_delta.clear();
        out
    }

    #[test]
    fn a_long_line_is_shown_in_full() {
        let words = (0..220).map(|i| format!("word{i}")).collect::<Vec<_>>();
        for text in [words.join(" "), "東京".repeat(300), format!("{}\n\nend", "x".repeat(900)), words[..12].join("\n")] {
            let (ctx, mut player) = headless();
            let mut wb = bench();
            wb.project.as_mut().unwrap().rows[1].text = text.clone();
            let mut out = drawn(&ctx, &mut wb, &mut player);
            for _ in 0..4 {
                out = drawn(&ctx, &mut wb, &mut player);
            }
            let (clip, at) = out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some((s.clip_rect, egui::Rect::from_min_size(t.pos, t.galley.size()))),
                _ => None,
            }).expect("line not drawn");
            assert!(clip.top() <= at.top() + 1.0 && at.bottom() <= clip.bottom() + 1.0, "text {at:?} is cut to {clip:?}");
        }
    }

    /// The processor time of this thread. Unlike a clock, it doesn't run while other programs
    /// have the processor.
    fn worked() -> std::time::Duration {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
        let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
        let [made, ended, kernel, user] = &mut t;
        assert_ne!(unsafe { GetThreadTimes(GetCurrentThread(), made, ended, kernel, user) }, 0);
        let ticks = |t: &FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        std::time::Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
    }

    /// Only the first look measures every line. Scrolling must not: it takes about 10 ms per
    /// frame. The limit is what laying out all lines would pass.
    #[test]
    fn a_huge_transcript_scrolls_smoothly() {
        let (ctx, mut player) = headless();
        let mut wb = bench();
        let line = "and then we went over there because somebody said it was open ".repeat(3);
        wb.project.as_mut().unwrap().rows = (0..50_000).map(|i| row(i as f64, i % 3, &line[..20 + i % 160])).collect();
        for _ in 0..3 {
            drawn(&ctx, &mut wb, &mut player);
        }
        let before = worked();
        for i in 0..20 {
            wb.scroll_to_row = Some(i * 2_400);
            drawn(&ctx, &mut wb, &mut player);
        }
        let frame = (worked() - before) / 20;
        assert!(frame.as_millis() < 150, "{frame:?} per frame");
    }

    #[test]
    fn search_and_filters_show_the_matching_lines() {
        let mut wb = bench();
        wb.project.as_mut().unwrap().rows.extend([row(65.0, 0, "GRÜẞE an 東京 1.5"), row(3725.0, 0, "")]);
        wb.project.as_mut().unwrap().rows[1].needs_review = false;
        for (speaker, review, query, shown) in [
            (None, false, "", vec![0, 1, 2, 3, 4, 5]),
            (None, false, "  BOB ", vec![0, 1, 2]),
            (None, false, "hello bob", vec![0, 1, 2]),
            (None, false, "grüße", vec![4]),
            (None, false, "東", vec![4]),
            (None, false, "1.5", vec![4]),
            // A time finds the line that starts then.
            (None, false, "01:05", vec![4]),
            (None, false, "01:02:05", vec![5]),
            (Some(1), false, "", vec![1, 3]),
            (Some(1), true, "", vec![3]),
            (Some(1), true, "hello", vec![]),
            (Some(0), true, "hello", vec![0]),
            (None, false, ".*", vec![]),
        ] {
            wb.filter_speaker = speaker;
            wb.only_needs_review = review;
            wb.search_query = query.into();
            assert_eq!(wb.filtered_indices(), shown, "{speaker:?} {review} {query:?}");
        }
    }

    #[test]
    fn replacing_keeps_every_other_word_and_undoes_in_one_step() {
        let mut wb = bench();
        let before = texts(&wb);
        wb.search_query = " Bob ".into();
        for (with, first) in [("Bob Bob", "hello Bob Bob"), ("", "hello "), ("$1 \\n", "hello $1 \\n")] {
            wb.replace_with = with.into();
            assert_eq!(wb.replace_all_matches().unwrap(), "Replaced text in 3 lines.");
            assert_eq!(texts(&wb)[0], first);
            assert_eq!(texts(&wb)[3], "bye");
            wb.undo();
            assert_eq!(texts(&wb), before);
        }
        // Capitals must match, and a line hidden by the review filter stays.
        wb.search_query = "hello".into();
        wb.replace_with = "hi".into();
        wb.only_needs_review = true;
        wb.project.as_mut().unwrap().rows[0].needs_review = false;
        wb.replace_all_matches();
        assert_eq!(texts(&wb), ["hello Bob", "hi Bob", "Hello Bob", "bye"]);
        wb.search_query = "  ".into();
        assert_eq!(wb.replace_all_matches().unwrap(), "Enter search text first.");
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
    fn showing_a_moment_finds_the_line_and_clears_filters() {
        let mut wb = bench();
        let mut player = AudioPlayer::silent();
        wb.filter_speaker = Some(0);
        wb.search_query = "zzz".into();
        wb.editing_row = Some((0, "typed".into()));
        // Lines start at 0, 1, 2 and 3 seconds and last one second each.
        for (seconds, row) in [(2.5, 2), (2.0, 2), (99.0, 3), (-4.0, 0)] {
            wb.show_moment(seconds, false, &mut player);
            assert_eq!((&wb.selected_rows, wb.scroll_to_row), (&[row].into(), Some(row)), "{seconds}");
        }
        assert_eq!(wb.filtered_indices().len(), 4);
        assert_eq!(texts(&wb)[0], "typed", "the open edit is kept");
        wb.project = None;
        assert!(wb.show_moment(1.0, true, &mut player).is_none());
    }

    #[test]
    fn showing_a_line_finds_it_among_overlapping_ones_and_after_changes() {
        let said = |start: f64, end: f64, speaker: usize, text: &str| TranscriptRow { end, ..row(start, speaker, text) };
        let fresh = || {
            let mut wb = bench();
            wb.project.as_mut().unwrap().rows = vec![
                said(0.0, 2.0, 0, "are we ready"),
                said(5.0, 11.0, 0, "rotate to the point now please"),
                said(5.0, 9.0, 1, "wait for my ultimate"),
                said(6.0, 7.0, 2, "the healer is low"),
                said(12.0, 13.0, 1, "wait for my ultimate"),
            ];
            wb
        };
        let refer = |wb: &WorkbenchState, i: usize| {
            let r = &wb.project.as_ref().unwrap().rows[i];
            LineRef { index: i, start: r.start, end: r.end, text: r.text.clone(), speaker: r.speaker, source: r.source.clone() }
        };
        let mut player = AudioPlayer::silent();
        let mut shown = |wb: &mut WorkbenchState, line: &LineRef| {
            // Filters that hide every line, and an edit left open.
            wb.filter_speaker = Some(0);
            wb.only_needs_review = true;
            wb.search_query = "zzz".into();
            let message = wb.show_line(line, false, &mut player);
            let visible = wb.filtered_indices().len();
            assert_eq!(visible, wb.project.as_ref().unwrap().rows.len(), "filters are cleared");
            let row = *wb.selected_rows.iter().next().unwrap();
            assert_eq!((wb.selected_rows.len(), wb.scroll_to_row), (1, Some(row)));
            assert_eq!(wb.assign_speaker, wb.project.as_ref().unwrap().rows[row].speaker);
            (row, message)
        };

        // Unchanged: always itself, whoever else is talking.
        let mut wb = fresh();
        for i in 0..5 {
            let line = refer(&wb, i);
            assert_eq!(shown(&mut wb, &line), (i, None), "{i}");
        }
        let lines: Vec<LineRef> = (0..5).map(|i| refer(&fresh(), i)).collect();
        fn rows(wb: &mut WorkbenchState) -> &mut Vec<TranscriptRow> {
            &mut wb.project.as_mut().unwrap().rows
        }

        // Edited, given to another speaker, and moved down by a new line.
        let mut wb = fresh();
        rows(&mut wb)[1].text = "completely different".into();
        assert_eq!(shown(&mut wb, &lines[1]), (1, None));
        rows(&mut wb)[2].speaker = 0;
        assert_eq!(shown(&mut wb, &lines[2]), (2, None));
        let extra = said(3.0, 4.0, 0, "new");
        rows(&mut wb).insert(1, extra);
        assert_eq!(shown(&mut wb, &lines[2]), (3, None));
        assert_eq!(shown(&mut wb, &lines[1]), (2, None));
        // An edit still being typed counts too.
        let mut wb = fresh();
        wb.editing_row = Some((1, "rotate later".into()));
        assert_eq!(shown(&mut wb, &lines[1]), (1, None));

        // Split in two: its beginning. Merged into the line before: that line.
        let mut wb = fresh();
        rows(&mut wb)[1] = said(5.0, 8.0, 0, "rotate to the");
        let half = said(8.0, 11.0, 0, "point now please");
        rows(&mut wb).insert(4, half);
        assert_eq!(shown(&mut wb, &lines[1]), (1, None));
        let mut wb = fresh();
        rows(&mut wb).remove(1);
        rows(&mut wb)[0] = said(0.0, 11.0, 0, "are we ready rotate to the point now please");
        assert_eq!(shown(&mut wb, &lines[1]), (0, None));

        // Deleted: the nearest line, and it says so. The same words later aren't this line.
        let mut wb = fresh();
        rows(&mut wb).remove(2);
        let (row, message) = shown(&mut wb, &lines[2]);
        assert_eq!(row, 1);
        assert!(message.unwrap().contains("no longer"));
        let mut wb = fresh();
        rows(&mut wb).truncate(1);
        let (row, message) = shown(&mut wb, &lines[4]);
        assert!(row == 0 && message.is_some());
        rows(&mut wb).clear();
        assert!(wb.show_line(&lines[0], true, &mut player).is_none());
    }

    #[test]
    fn an_outside_change_keeps_the_text_being_typed() {
        let mut wb = bench();
        wb.selected_rows = [3].into();
        wb.apply_row_changes(&[1], None, Some("earlier".into()), false);
        wb.editing_row = Some((3, "bye now".into()));
        let outside = |wb: &mut WorkbenchState, edit: &dyn Fn(&mut Project)| {
            let open = wb.open_line();
            let p = wb.project.as_mut().unwrap();
            let before = (p.rows.clone(), p.names.clone());
            edit(p);
            wb.project_edited(before.0, before.1, open.as_ref());
        };
        outside(&mut wb, &|p| { p.rows.remove(0); });
        assert_eq!(wb.editing_row, Some((2, "bye now".into())), "follows its line");
        assert_eq!(wb.selected_rows, [2].into(), "still the same line");
        outside(&mut wb, &|p| p.rows.truncate(1));
        assert!(wb.editing_row.is_none());
    }

    #[test]
    fn an_outside_change_is_one_undo_step() {
        let mut wb = bench();
        let project = |wb: &WorkbenchState| { let p = wb.project.as_ref().unwrap(); (p.rows.clone(), p.names.clone()) };
        let start = project(&wb);
        wb.apply_row_changes(&[1], None, Some("earlier".into()), false);
        let edited = project(&wb);
        wb.selected_rows = [2].into();
        let p = wb.project.as_mut().unwrap();
        p.names = vec!["Cy".into(); p.names.len()].into();
        wb.project_edited(edited.0.clone(), edited.1.clone(), None);
        assert_eq!(wb.selected_rows, [2].into(), "a new name moves no lines");
        wb.project.as_mut().unwrap().rows.remove(0);
        let named = (edited.0.clone(), project(&wb).1);
        wb.project_edited(named.0.clone(), named.1.clone(), None);
        let done = project(&wb);
        // Nothing changed, so there is nothing to undo.
        wb.project_edited(done.0.clone(), done.1.clone(), None);
        for step in [&named, &edited, &start] {
            assert!(wb.undo().is_some());
            assert!(project(&wb) == *step);
        }
        assert!(wb.undo().is_none());
        for step in [&edited, &named, &done] {
            assert!(wb.redo().is_some());
            assert!(project(&wb) == *step);
        }
    }

    /// Names aren't undo steps, so undoing an extension's change must leave alone what was
    /// typed after it.
    #[test]
    fn undoing_an_outside_change_keeps_names_typed_since() {
        let names = |wb: &WorkbenchState| wb.project.as_ref().unwrap().names.clone();
        let outside = |wb: &mut WorkbenchState, edit: &dyn Fn(&mut Project)| {
            let p = wb.project.as_mut().unwrap();
            let before = (p.rows.clone(), p.names.clone());
            edit(p);
            wb.project_edited(before.0, before.1, None);
        };
        let mut wb = bench();
        wb.project.as_mut().unwrap().names = vec!["Ann".into(), String::new(), String::new()].into();
        outside(&mut wb, &|p| p.names[1] = "Bo".into());
        wb.project.as_mut().unwrap().names[2] = "Cy".into();
        wb.undo().unwrap();
        assert_eq!(names(&wb), ["Ann", "", "Cy"]);
        wb.redo().unwrap();
        assert_eq!(names(&wb), ["Ann", "Bo", "Cy"]);
        // The same voice: what the user typed wins.
        wb.project.as_mut().unwrap().names[1] = "Bob".into();
        wb.undo().unwrap();
        assert_eq!(names(&wb), ["Ann", "Bob", "Cy"]);

        // The change adds a voice, and removes one.
        let mut wb = bench();
        wb.project.as_mut().unwrap().names = vec!["Ann".into(), "Bo".into(), "Cy".into()].into();
        outside(&mut wb, &|p| p.names.push("Di".into()));
        wb.project.as_mut().unwrap().names[0] = "Anna".into();
        wb.undo().unwrap();
        assert_eq!(names(&wb), ["Anna", "Bo", "Cy"]);
        outside(&mut wb, &|p| { p.names.remove(1); });
        wb.project.as_mut().unwrap().names[1] = "Cyd".into();
        wb.undo().unwrap();
        assert_eq!(names(&wb), ["Anna", "Bo", "Cyd"]);
        wb.redo().unwrap();
        assert_eq!(names(&wb), ["Anna", "Cyd"]);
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
        assert_eq!(wb.replace_all_matches().unwrap(), "Replaced text in 1 line.");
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
