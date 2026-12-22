use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin,
    RichText, Stroke, Style, TextStyle, Vec2, Visuals,
};

// Application palette
pub const BG: Color32 = Color32::from_rgb(0x0e, 0x0f, 0x14);
pub const SURFACE_SUNKEN: Color32 = Color32::from_rgb(0x13, 0x14, 0x1a);
pub const PANEL: Color32 = Color32::from_rgb(0x18, 0x19, 0x1f);
pub const PANEL_ALT: Color32 = Color32::from_rgb(0x1c, 0x1d, 0x25);
pub const TABLE_HEADER: Color32 = Color32::from_rgb(0x1d, 0x1e, 0x26);
pub const TABLE_HEADER_TEXT: Color32 = Color32::from_rgb(0xc1, 0xc2, 0xcf);
pub const BORDER: Color32 = Color32::from_rgb(0x2a, 0x2b, 0x35);
pub const ACTIVE_STROKE: Color32 = Color32::from_rgb(0x3a, 0x35, 0x52);
pub const CONTROL: Color32 = Color32::from_rgb(0x21, 0x22, 0x2b);
pub const CONTROL_BORDER: Color32 = Color32::from_rgb(0x38, 0x39, 0x46);
pub const HOVER: Color32 = Color32::from_rgb(0x24, 0x25, 0x2f);

pub const INK: Color32 = Color32::from_rgb(0xf6, 0xf6, 0xfb);
pub const MUTED: Color32 = Color32::from_rgb(0xa1, 0xa2, 0xb2);
pub const INK_3: Color32 = Color32::from_rgb(0x6b, 0x6c, 0x7e);
pub const INK_4: Color32 = Color32::from_rgb(0x4a, 0x4b, 0x5a);
pub const HAIRLINE: Color32 = Color32::from_rgb(0x22, 0x23, 0x2c);
pub const ROW_HOVER: Color32 = Color32::from_rgb(0x1d, 0x1e, 0x26);
pub const ROW_PLAYING: Color32 = Color32::from_rgb(0x16, 0x26, 0x22);
pub const KBD_BG: Color32 = Color32::from_rgb(0x20, 0x21, 0x2a);
pub const KBD_BORDER: Color32 = Color32::from_rgb(0x30, 0x31, 0x3d);

pub const PURPLE: Color32 = Color32::from_rgb(0xb9, 0x9a, 0xff);
pub const ACCENT_TINT_BG: Color32 = Color32::from_rgb(0x28, 0x20, 0x3b);
pub const PRIMARY_BG: Color32 = Color32::from_rgb(0x72, 0x42, 0xc9);
pub const PRIMARY_BORDER: Color32 = Color32::from_rgb(0x93, 0x64, 0xea);
pub const ROW_SELECTED: Color32 = Color32::from_rgb(0x26, 0x21, 0x38);

pub const GREEN: Color32 = Color32::from_rgb(0x57, 0xdf, 0xad);
pub const GREEN_BG: Color32 = Color32::from_rgb(0x18, 0x35, 0x2f);
pub const CYAN: Color32 = Color32::from_rgb(0x87, 0xdf, 0xe8);
pub const CYAN_BG: Color32 = Color32::from_rgb(0x1a, 0x35, 0x3e);
pub const YELLOW: Color32 = Color32::from_rgb(0xff, 0xda, 0x54);
pub const YELLOW_BG: Color32 = Color32::from_rgb(0x40, 0x36, 0x16);
pub const WARN_BORDER: Color32 = Color32::from_rgb(0x6e, 0x56, 0x22);
pub const RED: Color32 = Color32::from_rgb(0xff, 0x7f, 0x8e);
pub const RED_BG: Color32 = Color32::from_rgb(0x3e, 0x22, 0x2d);
pub const SAMPLE_BG: Color32 = Color32::from_rgb(0x18, 0x33, 0x30);
pub const SAMPLE_BORDER: Color32 = Color32::from_rgb(0x25, 0x4d, 0x48);
pub const DANGER_BORDER: Color32 = Color32::from_rgb(0x6b, 0x33, 0x44);
pub fn backdrop() -> Color32 {
    Color32::from_rgba_unmultiplied(5, 6, 11, 189)
}
pub const MODAL_BORDER: Color32 = Color32::from_rgb(0x39, 0x3a, 0x46);
pub const CHECKBOX_BORDER: Color32 = Color32::from_rgb(0x4b, 0x4d, 0x5f);
pub const WAVEFORM_IDLE: Color32 = Color32::from_rgb(0x3a, 0x3b, 0x4c);

pub const FOCUSED_MAX_W: f32 = 1180.0;
pub const WORKSPACE_MAX_W: f32 = 1680.0;
pub const CONTROL_H: f32 = 34.0;
pub const COMPACT_H: f32 = 28.0;
pub const SECTION_GAP: f32 = 16.0;

pub const PANEL_RADIUS: u8 = 14;
pub const CONTROL_RADIUS: u8 = 9;
pub const TAG_RADIUS: u8 = 6;

/// Accessible, high-contrast speaker colors tuned for #18191f dark panels
pub const SPEAKER_COLORS: &[Color32] = &[
    Color32::from_rgb(0x57, 0xdf, 0xad), // 01 Mint
    Color32::from_rgb(0x83, 0xba, 0xff), // 02 Sky Blue
    Color32::from_rgb(0xff, 0xbe, 0x6b), // 03 Warm Amber
    Color32::from_rgb(0xc8, 0xa8, 0xff), // 04 Soft Lavender
    Color32::from_rgb(0xff, 0x8f, 0xa3), // 05 Rose Pink
    Color32::from_rgb(0xff, 0x8c, 0x66), // 06 Warm Coral (distinct from Mint!)
    Color32::from_rgb(0xa8, 0xe0, 0x63), // 07 Lime
    Color32::from_rgb(0xf4, 0xbd, 0xff), // 08 Orchid
    Color32::from_rgb(0xff, 0x9e, 0x64), // 09 Tangerine
    Color32::from_rgb(0x98, 0xb4, 0xff), // 10 Periwinkle
];

pub fn speaker_color(index: usize) -> Color32 {
    SPEAKER_COLORS[index % SPEAKER_COLORS.len()]
}

pub fn speaker_hex(index: usize) -> &'static str {
    const HEX: &[&str] = &[
        "1E8E68", "2E6CC4", "B86A14", "7E50C8", "C23A5B",
        "1D7E8A", "4E8822", "9E46B2", "C45B20", "455EC2",
    ];
    HEX[index % HEX.len()]
}

pub const BRAND_FONT: &str = "SpaceGrotesk";
pub const SEMIBOLD_FONT: &str = "InterSemiBold";
pub const BOLD_FONT: &str = "InterBold";

pub fn install_fonts_and_theme(ctx: &Context) {
    let mut fonts = FontDefinitions::default();

    fonts.font_data.insert(
        "Inter-Regular".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/Inter-Regular.ttf")).into(),
    );
    fonts.font_data.insert(
        "Inter-Medium".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/Inter-Medium.ttf")).into(),
    );
    fonts.font_data.insert(
        "Inter-SemiBold".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/Inter-SemiBold.ttf")).into(),
    );
    fonts.font_data.insert(
        "Inter-Bold".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/Inter-Bold.ttf")).into(),
    );
    fonts.font_data.insert(
        "SpaceGrotesk-Bold".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/SpaceGrotesk-Bold.ttf")).into(),
    );
    fonts.font_data.insert(
        "JetBrainsMono-Regular".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf")).into(),
    );

    // Include Windows Segoe UI Symbol (if available) + egui's built-in icon fallbacks so ▶ ◀ ■ ● render crisply everywhere
    let mut extra_fallbacks: Vec<String> = Vec::new();
    if let Ok(sym_bytes) = std::fs::read(r"C:\Windows\Fonts\seguisym.ttf") {
        fonts
            .font_data
            .insert("SegoeUISymbol".to_owned(), FontData::from_owned(sym_bytes).into());
        extra_fallbacks.push("SegoeUISymbol".to_owned());
    }
    let default_prop_tail: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    let mut prop_list = vec!["Inter-Regular".to_owned()];
    prop_list.extend(extra_fallbacks.iter().cloned());
    prop_list.extend(default_prop_tail.iter().cloned());
    fonts.families.insert(FontFamily::Proportional, prop_list);

    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "JetBrainsMono-Regular".to_owned());

    let mut brand_list = vec!["SpaceGrotesk-Bold".to_owned(), "Inter-Bold".to_owned()];
    brand_list.extend(extra_fallbacks.iter().cloned());
    brand_list.extend(default_prop_tail.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name(BRAND_FONT.into()), brand_list);

    let mut semibold_list = vec!["Inter-SemiBold".to_owned(), "Inter-Regular".to_owned()];
    semibold_list.extend(extra_fallbacks.iter().cloned());
    semibold_list.extend(default_prop_tail.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name(SEMIBOLD_FONT.into()), semibold_list);

    let mut bold_list = vec!["Inter-Bold".to_owned(), "Inter-Regular".to_owned()];
    bold_list.extend(extra_fallbacks.iter().cloned());
    bold_list.extend(default_prop_tail.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name(BOLD_FONT.into()), bold_list);

    ctx.set_fonts(fonts);

    let mut style = Style::default();
    let mut visuals = Visuals::dark();

    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = Color32::from_rgb(0x13, 0x14, 0x1a);
    visuals.faint_bg_color = PANEL_ALT;
    visuals.code_bg_color = CONTROL;
    visuals.override_text_color = Some(INK);
    visuals.hyperlink_color = PURPLE;
    visuals.warn_fg_color = YELLOW;
    visuals.error_fg_color = RED;

    visuals.window_corner_radius = CornerRadius::same(16);
    visuals.window_stroke = Stroke::new(1.0, Color32::from_rgb(0x39, 0x3a, 0x46));
    visuals.menu_corner_radius = CornerRadius::same(10);

    visuals.selection.bg_fill = Color32::from_rgb(0x4b, 0x2e, 0x83);
    visuals.selection.stroke = Stroke::new(1.0, PURPLE);

    let r = CornerRadius::same(CONTROL_RADIUS);

    visuals.widgets.noninteractive.bg_fill = PANEL;
    visuals.widgets.noninteractive.weak_bg_fill = PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.noninteractive.corner_radius = r;

    visuals.widgets.inactive.bg_fill = CONTROL;
    visuals.widgets.inactive.weak_bg_fill = CONTROL;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, CONTROL_BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.inactive.corner_radius = r;

    visuals.widgets.hovered.bg_fill = HOVER;
    visuals.widgets.hovered.weak_bg_fill = HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, PURPLE);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.hovered.corner_radius = r;
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = Color32::from_rgb(0x2d, 0x2b, 0x3d);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(0x2d, 0x2b, 0x3d);
    visuals.widgets.active.bg_stroke = Stroke::new(1.5, PURPLE);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.active.corner_radius = r;
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = HOVER;
    visuals.widgets.open.weak_bg_fill = HOVER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, PURPLE);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.open.corner_radius = r;

    style.visuals = visuals;

    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(18.0, FontFamily::Name(BOLD_FONT.into())),
    );
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(14.0));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(13.5, FontFamily::Name(SEMIBOLD_FONT.into())),
    );
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(12.5));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(13.0));

    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(13.0, 7.0);
    style.spacing.interact_size = Vec2::new(40.0, 34.0);
    style.spacing.scroll.bar_width = 7.0;
    style.spacing.scroll.bar_inner_margin = 4.0;
    style.spacing.scroll.bar_outer_margin = 2.0;
    style.spacing.scroll.floating = false;
    style.spacing.scroll.foreground_color = false;

    ctx.set_style(style);
}

pub fn panel_frame() -> Frame {
    Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(PANEL_RADIUS))
        .inner_margin(Margin::same(16))
}

pub fn brand_text(text: &str) -> RichText {
    RichText::new(text)
        .font(FontId::new(25.0, FontFamily::Name(BRAND_FONT.into())))
        .color(INK)
}

pub fn page_title(text: &str) -> RichText {
    RichText::new(text)
        .font(FontId::new(24.0, FontFamily::Name(SEMIBOLD_FONT.into())))
        .color(INK)
}

pub fn action_button(text: &str, primary: bool) -> egui::Button<'_> {
    if primary {
        primary_button(text)
    } else {
        secondary_button(text)
    }
}

/// Crisp custom-drawn checkbox with a real rounded box, visible border, and purple checked fill.
pub fn styled_checkbox(ui: &mut egui::Ui, checked: &mut bool, label: &str) -> egui::Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), egui::Sense::click());
        let label_resp = ui.add(
            egui::Label::new(RichText::new(label).size(13.5).color(if ui.is_enabled() {
                INK
            } else {
                MUTED
            }))
            .sense(egui::Sense::click()),
        );
        if (resp.clicked() || label_resp.clicked()) && ui.is_enabled() {
            *checked = !*checked;
            resp.mark_changed();
        }
        let hovered = resp.hovered() || label_resp.hovered();
        let (fill, stroke) = if !ui.is_enabled() {
            (
                Color32::from_rgb(0x1a, 0x1b, 0x22),
                Stroke::new(1.0_f32, BORDER),
            )
        } else if *checked {
            (PRIMARY_BG, Stroke::new(1.0_f32, PRIMARY_BORDER))
        } else if hovered {
            (HOVER, Stroke::new(1.0_f32, PURPLE))
        } else {
            (CONTROL, Stroke::new(1.0_f32, CHECKBOX_BORDER))
        };
        ui.painter().rect(rect, 5.0, fill, stroke, egui::StrokeKind::Inside);
        if *checked {
            crate::paint::paint_check(
                ui.painter(),
                rect.center(),
                10.0,
                if ui.is_enabled() {
                    Color32::WHITE
                } else {
                    MUTED
                },
            );
        }
        resp
    })
    .inner
}

/// Centers content horizontally up to `max_width` (1296px per Web App Styling.md, 1680px for Review)
/// while preserving 100% of the vertical height (critical for SidePanel/Table layouts in Review & Export).
pub fn centered<R>(
    ui: &mut egui::Ui,
    max_width: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let full = ui.available_rect_before_wrap();
    let pad = ((full.width() - max_width) * 0.5).max(0.0);
    let inner_rect = egui::Rect::from_min_max(
        egui::pos2(full.left() + pad, full.top()),
        egui::pos2(full.right() - pad, full.bottom()),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    let ret = add_contents(&mut child);
    let used = child.min_rect();
    ui.advance_cursor_after_rect(egui::Rect::from_min_max(
        full.min,
        egui::pos2(full.right(), used.bottom()),
    ));
    ret
}

pub fn section_title(text: &str) -> RichText {
    RichText::new(text)
        .font(FontId::new(17.5, FontFamily::Name(BOLD_FONT.into())))
        .color(INK)
}

pub fn semibold(text: impl Into<String>) -> RichText {
    RichText::new(text.into()).font(FontId::new(14.0, FontFamily::Name(SEMIBOLD_FONT.into())))
}

pub fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text.into()).size(12.5).color(MUTED)
}

pub fn primary_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(
        RichText::new(text)
            .font(FontId::new(13.5, FontFamily::Name(SEMIBOLD_FONT.into())))
            .color(Color32::WHITE),
    )
    .fill(PRIMARY_BG)
    .stroke(Stroke::new(1.0, PRIMARY_BORDER))
    .corner_radius(CornerRadius::same(CONTROL_RADIUS))
    .min_size(Vec2::new(0.0, 34.0))
}

pub fn secondary_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(
        RichText::new(text)
            .font(FontId::new(13.5, FontFamily::Name(SEMIBOLD_FONT.into())))
            .color(INK),
    )
    .fill(CONTROL)
    .stroke(Stroke::new(1.0, CONTROL_BORDER))
    .corner_radius(CornerRadius::same(CONTROL_RADIUS))
    .min_size(Vec2::new(0.0, 34.0))
}

pub fn sample_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(
        RichText::new(text)
            .font(FontId::new(13.0, FontFamily::Name(SEMIBOLD_FONT.into())))
            .color(GREEN),
    )
    .fill(SAMPLE_BG)
    .stroke(Stroke::new(1.0, SAMPLE_BORDER))
    .corner_radius(CornerRadius::same(CONTROL_RADIUS))
    .min_size(Vec2::new(0.0, 32.0))
}

pub fn danger_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(
        RichText::new(text)
            .font(FontId::new(13.5, FontFamily::Name(SEMIBOLD_FONT.into())))
            .color(RED),
    )
    .fill(RED_BG)
    .stroke(Stroke::new(1.0, DANGER_BORDER))
    .corner_radius(CornerRadius::same(CONTROL_RADIUS))
    .min_size(Vec2::new(0.0, 34.0))
}

pub fn status_badge(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(TAG_RADIUS))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .font(FontId::new(12.0, FontFamily::Name(SEMIBOLD_FONT.into())))
                    .color(fg),
            );
        });
}
