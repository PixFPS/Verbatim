use super::components;
use crate::theme::{self, muted, panel_frame, primary_button, secondary_button, semibold, INK, MUTED, YELLOW};
use crate::wordpacks::{self, PackFile};
use egui::{Align, Layout, Margin, RichText, ScrollArea, Ui, Vec2};
use std::time::{Duration, Instant};

pub struct WordPacksView {
    packs: Vec<PackFile>,
    /// Packs are edited in other apps, so the folder is read again while the page is open.
    read_at: Option<Instant>,
    expanded: Option<String>,
}

#[derive(Default)]
pub struct Outcome {
    pub changed: bool,
    pub message: Option<String>,
}

impl WordPacksView {
    /// `open_last` shows the words of the last usable pack, for screenshots.
    pub fn new(open_last: bool) -> Self {
        let packs = wordpacks::list();
        let expanded = packs.iter().rev().find(|p| open_last && p.pack.is_ok()).map(|p| p.id.clone());
        Self { packs, read_at: Some(Instant::now()), expanded }
    }

    pub fn show(&mut self, ui: &mut Ui, active: &mut Vec<String>) -> Outcome {
        let mut out = Outcome::default();
        if self.read_at.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.packs = wordpacks::list();
            self.read_at = Some(Instant::now());
        }
        components::page_header(
            ui,
            "Word Packs",
            Some("Names and terms Verbatim should spell correctly. Checked packs are used for new transcriptions; you can change them for each one."),
            |ui| {
                if ui.add(primary_button("Import Pack")).clicked() {
                    self.import(active, &mut out);
                }
                if ui.add(secondary_button("Open Folder")).clicked() {
                    if let Err(e) = std::process::Command::new("explorer.exe").arg(wordpacks::packs_dir()).spawn() {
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
        let mut removed = None;
        ScrollArea::vertical().id_salt("word_packs_scroll").auto_shrink([false, false]).show(ui, |ui| {
            for file in &self.packs {
                panel_frame().inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let open = self.expanded.as_ref() == Some(&file.id);
                    ui.horizontal(|ui| {
                        let mut on = active.contains(&file.id);
                        let usable = file.pack.is_ok() || on;
                        let toggled = ui.add_enabled_ui(usable, |ui| theme::styled_checkbox(ui, &mut on, "").changed()).inner;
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
                            if components::icon_button(ui, 30.0, true, crate::paint::paint_trash)
                                .on_hover_text("Move to the Recycle Bin")
                                .clicked()
                            {
                                removed = Some(file.clone());
                            }
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.add(egui::Label::new(semibold(file.name()).color(INK)).truncate());
                                let detail = match &file.pack {
                                    Ok(p) => {
                                        let count = format!("{} {}", p.words.len(), if p.words.len() == 1 { "word" } else { "words" });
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
                        egui::Grid::new(("word_pack", &file.id)).num_columns(5).spacing([24.0, 8.0]).show(ui, |ui| {
                            ui.spacing_mut().interact_size.y = 18.0;
                            for title in ["Word", "Sounds Like", "Heard As", "Maybe", "Context"] {
                                ui.label(semibold(title).color(MUTED));
                            }
                            ui.end_row();
                            for w in &pack.words {
                                ui.label(RichText::new(&w.word).color(INK));
                                for text in [w.sounds_like.join(", "), w.heard_as.join(", "), w.maybe.join(", "), w.context.clone()] {
                                    ui.scope(|ui| {
                                        ui.set_max_width(210.0);
                                        ui.add(egui::Label::new(muted(text)).wrap());
                                    });
                                }
                                ui.end_row();
                            }
                        });
                    }
                });
                ui.add_space(8.0);
            }
        });
        if let Some(file) = removed {
            match crate::project::move_to_recycle_bin(&file.path) {
                Ok(()) => {
                    set_active(active, &file.id, false);
                    out.changed = true;
                    out.message = Some(format!("Moved '{}' to the Recycle Bin.", file.name()));
                }
                Err(e) => out.message = Some(format!("{e:#}")),
            }
            self.read_at = None;
        }
        out
    }

    fn import(&mut self, active: &mut Vec<String>, out: &mut Outcome) {
        let Some(files) = rfd::FileDialog::new()
            .set_title("Import Word Packs")
            .add_filter("Word Pack", &["json"])
            .pick_files()
        else {
            return;
        };
        let mut notes = Vec::new();
        for src in files {
            match wordpacks::import(&src) {
                Ok((id, name)) => {
                    set_active(active, &id, true);
                    out.changed = true;
                    notes.push(format!("Imported '{name}'."));
                }
                Err(e) => notes.push(format!("{}: {e:#}", src.file_name().unwrap_or_default().to_string_lossy())),
            }
        }
        out.message = Some(notes.join(" "));
        self.read_at = None;
    }
}

fn set_active(active: &mut Vec<String>, id: &str, on: bool) {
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
        ui.spacing_mut().interact_size.y = 20.0;
        for file in packs.iter().filter(|p| p.pack.is_ok()) {
            let mut on = chosen.contains(&file.id);
            if theme::styled_checkbox(ui, &mut on, file.name()).changed() {
                set_active(chosen, &file.id, on);
            }
        }
    });
}
