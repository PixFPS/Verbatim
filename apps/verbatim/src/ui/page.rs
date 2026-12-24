//! What pages with cards, lists and background work are drawn with.
use crate::focus::Following;
use crate::theme::{self, INK, YELLOW, muted, panel_frame, semibold};
use crate::ui::components;
use egui::*;

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let r = panel_frame().inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui)
    });
    ui.add_space(8.);
    r.inner
}

pub fn right(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.with_layout(Layout::right_to_left(Align::Center), add);
}

/// One row: what stands on the right comes first, so a long name before it is cut
/// and never pushes it out.
pub fn row(ui: &mut Ui, on_right: impl FnOnce(&mut Ui), name: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        right(ui, |ui| {
            on_right(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), name);
        });
    });
}

/// A name that is cut where it would take the last `keep` points of the row.
pub fn name(ui: &mut Ui, text: RichText, keep: f32) {
    ui.scope(|ui| {
        ui.set_max_width((ui.available_width() - keep).max(40.));
        ui.add(Label::new(text).truncate());
    });
}

pub fn problem(ui: &mut Ui, text: &str) {
    ui.add(Label::new(RichText::new(text).size(12.5).color(YELLOW)).wrap());
    ui.add_space(8.);
}

/// Without its last sentences or its details if it doesn't fit. Pointing at it shows them.
pub fn one_line(ui: &mut Ui, text: &str, color: Color32) {
    let styled = |text: &str| muted(text).color(color);
    let font = FontId::proportional(12.5);
    let short = components::shortened(ui, text, &font, ui.available_width());
    let shown = ui.add(Label::new(styled(&short)).truncate());
    if short != text {
        shown.on_hover_text(text);
    }
}

pub fn scroll(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, add: impl FnOnce(&mut Ui)) {
    // The room for the scroll bar is kept free without one, so nothing moves when it comes.
    let width = ui.available_width() - ui.spacing().scroll.allocated_width();
    ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show_following(ui, |ui| {
        ui.set_max_width(width);
        add(ui);
    });
}

pub fn progress(ui: &mut Ui, (label, fraction): (String, Option<f32>)) {
    ui.label(semibold(label).color(INK));
    ui.add_space(6.);
    let bar = ProgressBar::new(fraction.unwrap_or(0.)).desired_height(6.).fill(theme::accent());
    ui.add(bar);
}

