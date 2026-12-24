use crate::focus::Following;
use super::components;
use super::later::{arrived, Later};
use crate::theme::{self, muted, panel_frame, primary_button, secondary_button, semibold, INK, MUTED, YELLOW};
use crate::wordpacks::{self, PackFile};
use speech_core::wordpacks::PackWord;
use egui::{Align, Layout, Margin, RichText, ScrollArea, Ui, Vec2};
use std::time::{Duration, Instant};

pub struct WordPacksView {
    pub(super) packs: Vec<PackFile>,
    /// Packs are edited in other apps, so the folder is read again while the page is open.
    pub(super) read_at: Option<Instant>,
    expanded: Option<String>,
    table: Option<Table>,
    reading: Option<Later<Vec<PackFile>>>,
}

const COLUMNS: [&str; 5] = ["Word", "Sounds Like", "Heard As", "Maybe", "Context"];
const GAP: Vec2 = Vec2::new(24.0, 8.0);
/// Of a row with one line.
const HEIGHT: f32 = 34.0;
/// Longer texts take more than one line.
const WIDEST: f32 = 210.0;

/// How the open pack's words are laid out: measured once, as a pack can have thousands.
struct Table {
    words: Vec<PackWord>,
    room: f32,
    columns: [f32; 5],
    rows: Vec<f32>,
}

fn cells(w: &PackWord) -> [String; 5] {
    [w.word.clone(), w.sounds_like.join(", "), w.heard_as.join(", "), w.maybe.join(", "), w.context.clone()]
}

fn cell_text(column: usize, text: String) -> RichText {
    if column == 0 { RichText::new(text).color(INK) } else { muted(text) }
}

impl Table {
    fn new(ui: &Ui, words: &[PackWord], room: f32) -> Self {
        let size = |text: RichText, width: f32| {
            egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Wrap), width, egui::TextStyle::Body).size()
        };
        let mut columns: [f32; 5] = std::array::from_fn(|c| size(semibold(COLUMNS[c]), f32::INFINITY).x);
        // The words after these rarely are longer, and if they are, they wrap.
        for w in words.iter().take(300) {
            for (c, text) in cells(w).into_iter().enumerate() {
                columns[c] = columns[c].max(size(cell_text(c, text), WIDEST).x);
            }
        }
        // Without room for all, the widest give way.
        let share = (room - 4.0 * GAP.x).max(5.0 * 40.0);
        let mut most = WIDEST;
        while columns.iter().map(|c| c.min(most)).sum::<f32>() > share && most > 40.0 {
            most -= 1.0;
        }
        let columns = columns.map(|c| c.min(most));
        let rows = words.iter().map(|w| {
            cells(w).into_iter().enumerate().fold(HEIGHT, |height, (c, text)| {
                // No letter is wider than this, so there is nothing to measure.
                if text.chars().all(|c| c.is_ascii() && c != '\n') && text.len() as f32 * 13.0 < columns[c] {
                    return height;
                }
                height.max(size(cell_text(c, text), columns[c]).y)
            })
        }).collect();
        Self { words: words.to_vec(), room, columns, rows }
    }

    /// One row, each text in the middle of its height.
    fn row(&self, ui: &mut Ui, height: f32, texts: [RichText; 5]) {
        let (row, _) = ui.allocate_exact_size(Vec2::new(self.columns.iter().sum::<f32>() + 4.0 * GAP.x, height), egui::Sense::hover());
        let mut left = row.left();
        for (text, width) in texts.into_iter().zip(self.columns) {
            let cell = egui::Rect::from_min_size(egui::pos2(left, row.top()), Vec2::new(width, height));
            // A little wider, so a text that just fits isn't broken by rounding.
            let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(cell.with_max_x(cell.right() + 1.0)).layout(Layout::left_to_right(Align::Center)));
            cell.add(egui::Label::new(text).wrap());
            left += width + GAP.x;
        }
    }

    fn show(&self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = GAP.y;
        self.row(ui, HEIGHT, COLUMNS.map(|title| semibold(title).color(MUTED)));
        components::rows_in_sight(ui, self.words.len(), |i| self.rows[i] + GAP.y, None, |ui, i| {
            let mut column = 0;
            self.row(ui, self.rows[i], cells(&self.words[i]).map(|text| {
                column += 1;
                cell_text(column - 1, text)
            }));
        });
    }
}

#[derive(Default)]
pub struct Outcome {
    pub changed: bool,
    pub message: Option<String>,
    /// Files to add.
    pub import: Option<Vec<std::path::PathBuf>>,
    /// A pack the user wants gone.
    pub delete: Option<PackFile>,
}

impl WordPacksView {
    /// `open_last` shows the words of the last usable pack, for screenshots.
    pub fn new(open_last: bool) -> Self {
        let packs = wordpacks::list();
        let expanded = packs.iter().rev().find(|p| open_last && p.pack.is_ok()).map(|p| p.id.clone());
        Self { packs, read_at: Some(Instant::now()), expanded, table: None, reading: None }
    }

    pub fn read_again(&mut self) {
        self.read_at = None;
        self.reading = None;
    }

    pub fn show(&mut self, ui: &mut Ui, active: &mut Vec<String>) -> Outcome {
        let mut out = Outcome::default();
        if self.reading.is_none() && self.read_at.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.reading = Some(if self.read_at.is_none() { Later::start(wordpacks::list) } else { Later::look(wordpacks::list) });
            self.read_at = Some(Instant::now());
        }
        if let Some(Ok(packs)) = arrived(&mut self.reading, ui.ctx()) {
            self.packs = packs;
        }
        components::page_header(
            ui,
            "Word Packs",
            Some(&format!("Names and terms {} should spell correctly. Checked packs are used for new transcriptions; you can change them for each one.", crate::spec::app_name())),
            |ui| {
                if ui.add(primary_button("Import Pack")).clicked() {
                    out.import = crate::file_dialog()
                        .set_title("Import Word Packs")
                        .add_filter("Word Pack", &["json"])
                        .pick_files();
                }
                if ui.add(secondary_button("Open Folder")).clicked() {
                    if let Err(e) = crate::open_folder(&wordpacks::packs_dir()) {
                        out.message = Some(format!("Could not open the folder: {e}"));
                    }
                }
                if ui.add(secondary_button("Copy Example")).on_hover_text("Copies a sample pack file to the clipboard").clicked() {
                    ui.ctx().copy_text(wordpacks::EXAMPLE.to_string());
                    out.message = Some("Copied an example word pack.".into());
                }
            },
        );
        if self.packs.is_empty() {
            components::empty_state(
                ui,
                "No Word Packs Yet",
                "A word pack is a JSON file listing words, how they sound and what they are often mistaken for. Copy the example to start one, then import it here.",
                |_| {},
            );
            return out;
        }
        ScrollArea::vertical().id_salt("word_packs_scroll").auto_shrink([false, false]).show_following(ui, |ui| {
            for file in &self.packs {
                panel_frame().inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| components::own(ui, ("pack", &file.id), |ui| {
                    ui.set_width(ui.available_width());
                    let open = self.expanded.as_ref() == Some(&file.id);
                    ui.horizontal(|ui| {
                        let mut on = active.contains(&file.id);
                        let usable = file.pack.is_ok() || on;
                        let toggled = ui.add_enabled_ui(usable, |ui| theme::styled_checkbox(ui, &mut on, "").accessible_name(file.name()).changed()).inner;
                        if toggled {
                            set_active(active, &file.id, on);
                            out.changed = true;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let label = if open { "Hide Words" } else { "Show Words" };
                            let button = secondary_button(label).min_size(Vec2::new(112.0, 34.0));
                            if ui.add_enabled(file.pack.is_ok(), button).clicked() {
                                self.expanded = (!open).then(|| file.id.clone());
                            }
                            if components::icon_button(ui, 30.0, true, &format!("Delete {}", file.name()), crate::paint::paint_trash)
                                .on_hover_text("Move to the Recycle Bin")
                                .clicked()
                            {
                                out.delete = Some(file.clone());
                            }
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.add(egui::Label::new(semibold(file.name()).color(INK)).truncate());
                                let detail = match &file.pack {
                                    Ok(p) => {
                                        let count = components::count(p.words.len(), "word");
                                        muted(if p.description.is_empty() { count } else { format!("{count}  ·  {}", p.description) })
                                    }
                                    Err(e) => muted(e).color(YELLOW),
                                };
                                ui.add(egui::Label::new(detail).truncate());
                            });
                        });
                    });
                    if let (true, Ok(pack)) = (open, &file.pack) {
                        ui.add_space(10.0);
                        let room = ui.available_width();
                        let table = match self.table.take() {
                            Some(t) if t.room == room && t.words == pack.words => t,
                            _ => Table::new(ui, &pack.words, room),
                        };
                        ui.scope(|ui| table.show(ui));
                        self.table = Some(table);
                    }
                }));
                ui.add_space(8.0);
            }
        });
        out
    }
}

pub(super) fn set_active(active: &mut Vec<String>, id: &str, on: bool) {
    active.retain(|a| a != id);
    if on {
        active.push(id.to_string());
    }
}

/// Checkboxes for choosing any number of packs for one transcription.
pub fn picker(ui: &mut Ui, packs: &[PackFile], chosen: &mut Vec<String>) {
    if !packs.iter().any(|p| p.pack.is_ok()) {
        ui.label(muted("None yet. Import them in Word Packs."));
        return;
    }
    ui.vertical(|ui| {
        ui.set_max_width(340.0);
        // A single one is level with its label.
        if packs.iter().filter(|p| p.pack.is_ok()).count() > 1 {
            ui.spacing_mut().interact_size.y = 20.0;
        }
        for file in packs.iter().filter(|p| p.pack.is_ok()) {
            let mut on = chosen.contains(&file.id);
            if components::own(ui, ("choose pack", &file.id), |ui| theme::styled_checkbox(ui, &mut on, file.name()).changed()) {
                set_active(chosen, &file.id, on);
            }
        }
    });
}
