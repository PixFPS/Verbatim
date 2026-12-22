use crate::theme::{
    self, muted, panel_frame, section_title, semibold, ACCENT_TINT_BG, ACTIVE_STROKE, BORDER,
    HOVER, INK, MODAL_BORDER, MUTED, PANEL, PURPLE,
};
use egui::{
    Align, Color32, Context, CornerRadius, FontFamily, FontId, Key, Layout, Margin, RichText,
    Stroke, Ui, Vec2, Window,
};

/// Consistent page header across all top-level views: 24px title + optional muted subtitle
/// on the left, and a right-aligned action/control slot.
pub fn page_header(
    ui: &mut Ui,
    title: &str,
    subtitle: Option<&str>,
    right_slot: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        ui.label(theme::page_title(title));
        ui.with_layout(Layout::right_to_left(Align::Center), right_slot);
    });
    if let Some(sub) = subtitle {
        ui.add_space(4.0);
        ui.label(muted(sub));
    }
    ui.add_space(14.0);
}

/// Reusable rounded pill segmented control (e.g. Files | Record, Fast | Detailed).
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
                            .color(if active { PURPLE } else { MUTED }),
                    )
                    .fill(if active {
                        ACCENT_TINT_BG
                    } else {
                        Color32::TRANSPARENT
                    })
                    .stroke(if active {
                        Stroke::new(1.0_f32, ACTIVE_STROKE)
                    } else {
                        Stroke::NONE
                    })
                    .corner_radius(CornerRadius::same(7))
                    .min_size(Vec2::new(min_item_width, theme::COMPACT_H));
                    if ui.add(btn).clicked() && !active {
                        *current = value;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// Unified centered modal dialog with dimmed backdrop, Escape-to-close, and a purple `×` close button.
/// Returns `true` if the user requested to close the modal via Escape or the `×` button.
pub fn modal_shell(
    ctx: &Context,
    id: &str,
    title: &str,
    subtitle: Option<&str>,
    width: f32,
    content: impl FnOnce(&mut Ui),
) -> bool {
    let screen = ctx.screen_rect();
    ctx.layer_painter(egui::LayerId::new(
        egui::Order::Middle,
        egui::Id::new((id, "backdrop")),
    ))
    .rect_filled(screen, 0.0, theme::backdrop());

    let mut close_requested = ctx.input(|i| i.key_pressed(Key::Escape));

    Window::new(id)
        .order(egui::Order::Foreground)
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .fixed_size(Vec2::new(width, 0.0))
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
                ui.label(section_title(title));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let resp = crate::paint::vector_icon_button(
                        ui,
                        Vec2::splat(28.0),
                        Color32::TRANSPARENT,
                        HOVER,
                        Stroke::NONE,
                        |p, c, hov| {
                            crate::paint::paint_close_x(
                                p,
                                c,
                                12.0,
                                if hov { INK } else { PURPLE },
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

    close_requested
}

/// Right-aligned footer row for `modal_shell`.
pub fn modal_footer(ui: &mut Ui, buttons: impl FnOnce(&mut Ui)) {
    ui.add_space(16.0);
    ui.with_layout(Layout::right_to_left(Align::Center), buttons);
}

/// Calm centered empty state card used when a view has no items or project.
pub fn empty_state(
    ui: &mut Ui,
    title: &str,
    description: &str,
    action_slot: impl FnOnce(&mut Ui),
) {
    let avail = ui.available_size();
    ui.allocate_ui_with_layout(
        avail,
        Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            panel_frame().inner_margin(Margin::same(32)).show(ui, |ui| {
                ui.set_max_width(480.0);
                ui.vertical_centered(|ui| {
                    ui.label(semibold(title).size(16.0).color(INK));
                    ui.add_space(6.0);
                    ui.label(muted(description));
                    ui.add_space(16.0);
                    action_slot(ui);
                });
            });
        },
    );
}

/// Square borderless button with a painted icon; red on hover when `danger`.
pub fn icon_button(
    ui: &mut Ui,
    size: f32,
    danger: bool,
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
