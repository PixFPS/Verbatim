use crate::theme::{
    self, muted, panel_frame, section_title, semibold, accent_tint_bg, active_stroke, BORDER,
    HOVER, INK, MODAL_BORDER, MUTED, PANEL, accent,
};
use egui::{
    text::LayoutJob, Align, Color32, Context, CornerRadius, FontFamily, FontId, Id, Key, Layout, Margin, Rect,
    RichText, Stroke, TextEdit, TextStyle, Ui, Vec2, Window,
};

/// `1 line`, `2 lines`.
pub fn count(n: impl TryInto<u64>, thing: &str) -> String {
    let n = n.try_into().unwrap_or_default();
    format!("{n} {thing}{}", if n == 1 { "" } else { "s" })
}

/// Consistent page header across all top-level views: 24px title + optional muted subtitle
/// on the left, and a right-aligned action/control slot.
pub fn page_header(
    ui: &mut Ui,
    title: &str,
    subtitle: Option<&str>,
    right_slot: impl FnOnce(&mut Ui),
) {
    header(ui, title, subtitle.map(|s| egui::Label::new(muted(s))), right_slot);
}

/// A file name for the middle of a sentence. A long one loses its middle, as names
/// often differ only at the end.
pub fn short_name(name: &str) -> String {
    const START: usize = 35;
    const END: usize = 24;
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= START + 1 + END {
        return name.into();
    }
    chars[..START].iter().chain(&['…']).chain(&chars[chars.len() - END..]).collect()
}

/// The same with a name below the title, which is cut to one line instead of wrapped.
pub fn page_header_with_name(ui: &mut Ui, title: &str, name: &str) {
    header(ui, title, Some(egui::Label::new(muted(name)).truncate()), |_| {});
}

fn header(ui: &mut Ui, title: &str, subtitle: Option<egui::Label>, right_slot: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            right_slot(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(theme::page_title(title)).truncate()));
        });
    });
    if let Some(sub) = subtitle {
        ui.add_space(4.0);
        ui.add(sub);
    }
    ui.add_space(14.0);
}

/// Reusable rounded pill segmented control (e.g. Fast | Detailed).
pub fn segmented_control<T: PartialEq + Copy>(
    ui: &mut Ui,
    current: &mut T,
    items: &[(T, &str)],
    min_item_width: f32,
) -> bool {
    let mut changed = false;
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for &(value, label) in items {
                    let active = *current == value;
                    let btn = egui::Button::new(
                        RichText::new(label)
                            .font(FontId::new(
                                13.0,
                                FontFamily::Name(theme::SEMIBOLD_FONT.into()),
                            ))
                            .color(if active { accent() } else { MUTED }),
                    )
                    .fill(if active {
                        accent_tint_bg()
                    } else {
                        Color32::TRANSPARENT
                    })
                    // The line takes room, so every part has one and none grows when it is chosen.
                    .stroke(Stroke::new(1.0_f32, if active { active_stroke() } else { Color32::TRANSPARENT }))
                    .corner_radius(CornerRadius::same(7))
                    .min_size(Vec2::new(min_item_width, theme::COMPACT_H));
                    let resp = ui.add(btn);
                    crate::focus::chosen(&resp, egui::Role::RadioButton, active, label);
                    if resp.clicked() && !active {
                        *current = value;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// Without its last sentences or its details if it doesn't fit in `width`. Whoever uses it
/// shows the whole text when someone points at it.
pub fn shortened(ui: &egui::Ui, text: &str, font: &egui::FontId, width: f32) -> String {
    let fits = |t: &String| ui.painter().layout_no_wrap(t.clone(), font.clone(), INK).size().x <= width;
    let shorter = [". ", ": "].into_iter().flat_map(|end| text.rmatch_indices(end)).map(|(at, _)| format!("{}.", &text[..at]));
    std::iter::once(text.to_string()).chain(shorter).find(fits).unwrap_or_else(|| text.to_string())
}

/// Unified centered modal dialog with dimmed backdrop, Escape-to-close, and an accent `×` close button.
/// Returns `true` if the user requested to close the modal via Escape or the `×` button.
pub fn modal_shell(
    ctx: &Context,
    id: &str,
    title: &str,
    subtitle: Option<&str>,
    width: f32,
    content: impl FnOnce(&mut Ui),
) -> bool {
    let screen = ctx.content_rect();
    // It takes the clicks too. They used to go through to the page behind it.
    let backdrop = egui::Id::unique((id, "backdrop"));
    egui::Area::new(backdrop).order(egui::Order::Middle).fixed_pos(screen.min).constrain(false).fade_in(false).show(ctx, |ui| {
        ui.painter().rect_filled(screen, 0.0, theme::backdrop());
        ui.allocate_rect(screen, egui::Sense::CLICK | egui::Sense::DRAG);
    });
    // Also over a bar that came after the dialog.
    ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, backdrop));

    // Escape first closes a list that is open in the dialog.
    let mut close_requested = ctx.input(|i| i.key_pressed(Key::Escape)) && !egui::Popup::is_any_open(ctx);

    let shown = Window::new(id)
        .order(egui::Order::Foreground)
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        // The size includes the frame: a 22 px margin and a 1 px line on each side.
        .fixed_size(Vec2::new(width + 2.0 * (22.0 + 1.0), 0.0))
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .frame(
            egui::Frame::new()
                .fill(PANEL)
                .stroke(Stroke::new(1.0_f32, MODAL_BORDER))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(Margin::same(22)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                // The × keeps its place next to a long title.
                let room = ui.available_width() - 28.0 - ui.spacing().item_spacing.x;
                ui.scope(|ui| {
                    ui.set_max_width(room);
                    ui.add(egui::Label::new(section_title(title)).truncate());
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let resp = crate::paint::vector_icon_button(
                        ui,
                        "Close",
                        Vec2::splat(28.0),
                        Color32::TRANSPARENT,
                        HOVER,
                        Stroke::NONE,
                        |p, c, hov| {
                            crate::paint::paint_close_x(
                                p,
                                c,
                                12.0,
                                if hov { INK } else { accent() },
                            );
                        },
                    )
                    .on_hover_text("Close (Esc)");
                    if resp.clicked() {
                        close_requested = true;
                    }
                });
            });
            if let Some(sub) = subtitle {
                ui.add_space(4.0);
                ui.label(muted(sub));
            }
            ui.add_space(12.0);
            content(ui);
        });
    if let Some(shown) = shown {
        crate::focus::dialog(ctx, shown.response.layer_id);
        shown.response.accessible_name(title);
    }

    close_requested
}

/// Right-aligned footer row for `modal_shell`.
pub fn modal_footer(ui: &mut Ui, buttons: impl FnOnce(&mut Ui)) {
    ui.add_space(16.0);
    ui.with_layout(Layout::right_to_left(Align::Center), buttons);
}

/// What a dialog has to say, at the left of its buttons. So it moves nothing when it comes. What
/// doesn't fit in two lines is shown whole under the pointer.
pub fn footer_note(ui: &mut Ui, text: &str, color: Color32) {
    ui.add_space(8.0);
    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
        let mut job = LayoutJob::simple(text.to_owned(), FontId::proportional(12.5), color, ui.available_width());
        job.wrap.max_rows = 2;
        let lines = ui.fonts_mut(|f| f.layout_job(job));
        ui.add(egui::Label::new(lines));
    });
}

/// One of these texts, in the room that the tallest of them takes. So nothing below it moves when
/// another one is shown.
pub fn one_of(ui: &mut Ui, texts: &[&str], shown: usize) {
    let width = ui.available_width();
    let height = texts.iter().map(|text| {
        egui::WidgetText::from(muted(*text)).into_galley(ui, Some(egui::TextWrapMode::Wrap), width, TextStyle::Body).size().y
    }).fold(0.0, f32::max);
    ui.allocate_ui_with_layout(Vec2::new(width, height), Layout::top_down(Align::Min), |ui| {
        ui.set_min_size(Vec2::new(width, height));
        ui.label(muted(texts[shown]));
    });
}

/// Calm centered empty state card used when a view has no items or project.
pub fn empty_state(
    ui: &mut Ui,
    title: &str,
    description: &str,
    action_slot: impl FnOnce(&mut Ui),
) {
    ui.vertical_centered(|ui| {
        panel_frame().inner_margin(Margin::same(32)).show(ui, |ui| {
            ui.set_width(ui.available_width().min(480.0));
            ui.vertical_centered(|ui| {
                ui.label(semibold(title).size(16.0).color(INK));
                ui.add_space(6.0);
                ui.label(muted(description));
                let mut below = ui.available_rect_before_wrap();
                below.min.y += 16.0;
                let mut below = ui.new_child(egui::UiBuilder::new().max_rect(below));
                action_slot(&mut below);
                if below.min_rect().height() > 0.0 {
                    ui.advance_cursor_after_rect(below.min_rect());
                }
            });
        });
    });
}

/// Square borderless button with a painted icon; red on hover when `danger`.
/// Screen readers say `name`.
pub fn icon_button(
    ui: &mut Ui,
    size: f32,
    danger: bool,
    name: &str,
    paint: impl FnOnce(&egui::Painter, egui::Pos2, f32, Color32),
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::click());
    let hovered = response.hovered();
    if hovered {
        let fill = if danger { theme::RED_BG } else { HOVER };
        ui.painter().rect_filled(rect, CornerRadius::same(7), fill);
    }
    let color = match (hovered, danger) {
        (true, true) => theme::RED,
        (true, false) => INK,
        _ => MUTED,
    };
    paint(ui.painter(), rect.center(), size * 0.5, color);
    crate::focus::button(&response, name);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Subtle borderless ghost button for secondary inline actions.
pub fn ghost_button(text: &str, color: Color32) -> egui::Button<'_> {
    egui::Button::new(
        RichText::new(text)
            .font(FontId::new(
                13.0,
                FontFamily::Name(theme::SEMIBOLD_FONT.into()),
            ))
            .color(color),
    )
    .fill(Color32::TRANSPARENT)
    .stroke(Stroke::NONE)
    .corner_radius(CornerRadius::same(7))
    .min_size(Vec2::new(0.0, theme::COMPACT_H))
}

/// A box for one line of text. A text that is too long for it ends in "…" and is shown
/// whole under the pointer; as soon as the box has the keyboard, the text itself is in it.
pub fn text_box(
    ui: &mut Ui,
    id: Id,
    size: [f32; 2],
    margin: Margin,
    text: &mut String,
    build: impl for<'t> FnOnce(TextEdit<'t>) -> TextEdit<'t>,
) -> egui::Response {
    let font = TextStyle::Body.resolve(ui.style());
    let room = size[0] - margin.sum().x;
    let whole = |ui: &Ui| ui.fonts_mut(|f| f.layout_no_wrap(text.clone(), font.clone(), Color32::WHITE)).size().x;
    let cut = !text.is_empty() && !ui.memory(|m| m.has_focus(id)) && whole(ui) > room;
    let full = cut.then(|| text.clone());
    let mut shortened = |ui: &Ui, text: &dyn egui::TextBuffer, room: f32| {
        let mut job = LayoutJob::simple_singleline(text.as_str().to_owned(), font.clone(), INK);
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        let line = ui.fonts_mut(|f| f.row_height(&font)) + ui.spacing().extra_text_line_spacing;
        job.sections.iter_mut().for_each(|s| s.format.line_height = Some(line));
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let mut edit = build(TextEdit::singleline(text).id(id).margin(margin));
    if cut {
        edit = edit.layouter(&mut shortened);
    }
    let response = ui.add_sized(size, edit);
    match full {
        Some(full) => response.on_hover_text(full),
        None => response,
    }
}

/// The controls in `contents` are the same ones as long as `key` is the same, whatever comes or
/// goes before them. So the keyboard stays on the control it is on. For each row of a list:
/// `key` is what the row is about, never its position.
pub fn own<R>(ui: &mut Ui, key: impl std::hash::Hash + std::fmt::Debug, contents: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope_builder(egui::UiBuilder::new().scope_id(Id::unique(key)), contents).inner
}

/// Draws the border of a table again over its rows, which are square and would stick out of
/// its round corners. `behind` is the colour around the table.
pub fn round_corners(ui: &Ui, table: Rect, radius: u8, behind: Color32) {
    let radius = CornerRadius::same(radius);
    ui.painter().rect_stroke(table, radius, Stroke::new(5.0_f32, behind), egui::StrokeKind::Outside);
    ui.painter().rect_stroke(table, radius, Stroke::new(1.0_f32, BORDER), egui::StrokeKind::Inside);
}

/// Draws only the rows in sight, for lists that other people's files can make very long.
/// `height` is what a row takes with the gap below it. A row that is `kept` is always drawn.
pub fn rows_in_sight(
    ui: &mut Ui,
    count: usize,
    height: impl Fn(usize) -> f32,
    kept: Option<usize>,
    mut row: impl FnMut(&mut Ui, usize),
) {
    // Short lists are there as a whole, so Tab and screen readers reach every row.
    const SHORT: usize = 60;
    // Some more above and below: what Tab goes to next.
    let sight = ui.clip_rect().y_range().expand(120.0);
    let mut skipped = 0.0;
    let mut y = ui.cursor().top();
    for i in 0..count {
        let h = height(i);
        if count <= SHORT || kept == Some(i) || (y + h >= sight.min && y <= sight.max) {
            if skipped > 0.0 {
                ui.add_space(skipped);
                skipped = 0.0;
            }
            row(ui, i);
        } else {
            skipped += h;
        }
        y += h;
    }
    if skipped > 0.0 {
        ui.add_space(skipped);
    }
}
