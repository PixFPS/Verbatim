use egui::style::ScrollStyle;
use egui::theme::{DefaultStyle, StyleProvider};
use egui::widget_style::{ButtonStyle, StyleArgs, TextEditStyle};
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

/// The colors that differ per app. Everything else here (surfaces, text, speaker and
/// status colors) is shared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub accent: Color32,
    pub accent_tint_bg: Color32,
    pub primary_bg: Color32,
    pub primary_border: Color32,
    pub row_selected: Color32,
    pub active_stroke: Color32,
    /// Behind selected text.
    pub selection_bg: Color32,
    /// A button while it is held down.
    pub pressed_bg: Color32,
    /// Brand mark, and a selected radio button.
    pub emblem_bg: Color32,
    pub emblem_border: Color32,
}

impl Palette {
    pub const VIOLET: Self = Self {
        accent: Color32::from_rgb(0xb9, 0x9a, 0xff),
        accent_tint_bg: Color32::from_rgb(0x28, 0x20, 0x3b),
        primary_bg: Color32::from_rgb(0x72, 0x42, 0xc9),
        primary_border: Color32::from_rgb(0x93, 0x64, 0xea),
        row_selected: Color32::from_rgb(0x26, 0x21, 0x38),
        active_stroke: Color32::from_rgb(0x3a, 0x35, 0x52),
        selection_bg: Color32::from_rgb(0x4b, 0x2e, 0x83),
        pressed_bg: Color32::from_rgb(0x2d, 0x2b, 0x3d),
        emblem_bg: Color32::from_rgb(0x28, 0x1e, 0x42),
        emblem_border: Color32::from_rgb(0x5d, 0x40, 0xa8),
    };
}

/// The running app's colors, from its [`AppSpec`](crate::AppSpec).
pub fn palette() -> &'static Palette {
    &crate::spec::spec().palette
}

pub fn accent() -> Color32 {
    palette().accent
}

pub fn accent_tint_bg() -> Color32 {
    palette().accent_tint_bg
}

pub fn primary_bg() -> Color32 {
    palette().primary_bg
}

pub fn primary_border() -> Color32 {
    palette().primary_border
}

pub fn row_selected() -> Color32 {
    palette().row_selected
}

pub fn active_stroke() -> Color32 {
    palette().active_stroke
}

pub const GREEN: Color32 = Color32::from_rgb(0x57, 0xdf, 0xad);
pub const GREEN_BG: Color32 = Color32::from_rgb(0x18, 0x35, 0x2f);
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

pub const COMPACT_H: f32 = 28.0;
pub const SECTION_GAP: f32 = 16.0;

pub const PANEL_RADIUS: u8 = 14;
pub const CONTROL_RADIUS: u8 = 9;
pub const TAG_RADIUS: u8 = 5;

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
    crate::focus::install(ctx);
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
    // Without the light Latin font of egui: Inter has those letters, and for Russian and Greek
    // `scripts` finds one that also has a bold weight.
    let default_prop_tail: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .map(|fonts| fonts.iter().filter(|f| *f != "Ubuntu-Light").cloned().collect())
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
    crate::scripts::install(ctx);

    let mut style = Style::default();
    let mut visuals = Visuals::dark();

    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = Color32::from_rgb(0x13, 0x14, 0x1a);
    visuals.faint_bg_color = PANEL_ALT;
    visuals.code.bg_color = CONTROL;
    visuals.override_text_color = Some(INK);
    visuals.hyperlink_color = accent();
    visuals.warn_fg_color = YELLOW;
    visuals.error_fg_color = RED;

    visuals.window_corner_radius = CornerRadius::same(16);
    visuals.window_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x39, 0x3a, 0x46));
    visuals.menu_corner_radius = CornerRadius::same(10);

    visuals.selection.bg_fill = palette().selection_bg;
    visuals.selection.stroke = Stroke::new(1.0_f32, accent());

    let r = CornerRadius::same(CONTROL_RADIUS);

    visuals.widgets.noninteractive.bg_fill = PANEL;
    visuals.widgets.noninteractive.weak_bg_fill = PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, INK);
    visuals.widgets.noninteractive.corner_radius = r;

    visuals.widgets.inactive.bg_fill = CONTROL;
    visuals.widgets.inactive.weak_bg_fill = CONTROL;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, CONTROL_BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, INK);
    visuals.widgets.inactive.corner_radius = r;

    visuals.widgets.hovered.bg_fill = HOVER;
    visuals.widgets.hovered.weak_bg_fill = HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, accent());
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, INK);
    visuals.widgets.hovered.corner_radius = r;
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = palette().pressed_bg;
    visuals.widgets.active.weak_bg_fill = palette().pressed_bg;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, accent());
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, INK);
    visuals.widgets.active.corner_radius = r;
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = HOVER;
    visuals.widgets.open.weak_bg_fill = HOVER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, accent());
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, INK);
    visuals.widgets.open.corner_radius = r;

    keep_settled_look(&mut style, &mut visuals);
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
    style.spacing.scroll = always_visible_bars();
    // Six rows, so a short list needs no scroll bar.
    style.spacing.combo_height = 260.0;

    // Windows may be in light or dark mode; Verbatim looks the same in both.
    let style = std::sync::Arc::new(style);
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
    // egui closes the app on Ctrl+Q unless told not to.
    ctx.options_mut(|o| o.quit_shortcuts.clear());
    ctx.replace_widget_theme::<ButtonStyle>(SettledLook);
    ctx.replace_widget_theme::<TextEditStyle>(SettledLook);
}

/// Buttons, drop-downs and text boxes as designed, where egui's own differ.
struct SettledLook;

impl StyleProvider<ButtonStyle> for SettledLook {
    fn style(&mut self, args: &StyleArgs<'_>) -> ButtonStyle {
        let mut look: ButtonStyle = DefaultStyle.style(args);
        look.atom_layout.text_style.font_id = TextStyle::Button.resolve(args.style);
        look
    }
}

impl StyleProvider<TextEditStyle> for SettledLook {
    fn style(&mut self, args: &StyleArgs<'_>) -> TextEditStyle {
        let mut look: TextEditStyle = DefaultStyle.style(args);
        // As tall as the text and its margin, not as a button.
        look.atom_layout.min_size = Vec2::ZERO;
        look.hint_text_color = INK_3;
        look
    }
}

/// Scroll bars that keep their own room and never fade. They are floating ones made to look
/// solid, because in egui 0.38 a solid bar vanishes where its area runs past the window edge.
fn always_visible_bars() -> ScrollStyle {
    let (width, inner, outer) = (7.0, 4.0, 2.0);
    ScrollStyle {
        bar_width: width,
        floating_width: width,
        bar_inner_margin: inner,
        bar_outer_margin: outer,
        floating_allocated_width: inner + width + outer,
        foreground_color: false,
        dormant_background_opacity: 1.0,
        active_background_opacity: 1.0,
        interact_background_opacity: 1.0,
        dormant_handle_opacity: 1.0,
        active_handle_opacity: 1.0,
        interact_handle_opacity: 1.0,
        ..overlay_bars()
    }
}

/// Scroll bars that take no room and show while the pointer is over the list.
pub fn overlay_bars() -> ScrollStyle {
    let mut style = ScrollStyle::floating();
    // egui would also darken the ends of the list.
    style.fade.strength = 0.0;
    style
}

/// egui's own defaults change between releases. These are the ones the design was made with.
fn keep_settled_look(style: &mut Style, visuals: &mut Visuals) {
    style.animation_time = 1.0 / 12.0;
    style.interaction.resize_grab_radius_side = 5.0;

    visuals.text_options.color_transfer_function = egui::epaint::FontColorTransferFunction::Gamma(0.55);
    visuals.handle_shape = egui::style::HandleShape::Circle;
    visuals.table.striped = false;
    visuals.table.cell_margin = Margin::ZERO;
    for widget in [&mut visuals.widgets.noninteractive, &mut visuals.widgets.inactive, &mut visuals.widgets.open] {
        widget.expansion = 0.0;
    }
}

/// Fixed-width text with every letter a whole number of screen pixels wide, so letters look
/// alike and line up. egui 0.31 did this for all text; 0.38 puts letters between pixels.
pub fn mono(ui: &egui::Ui, text: impl Into<String>, size: f32) -> RichText {
    /// Of JetBrains Mono, relative to the font size.
    const HEIGHT: f32 = 1.32;
    const LETTER: f32 = 0.6;
    let scale = ui.ctx().pixels_per_point();
    let pixels = (size * scale * HEIGHT).round() / HEIGHT;
    let letter = pixels * LETTER;
    RichText::new(text.into())
        .monospace()
        .size(pixels / scale)
        .extra_letter_spacing((letter.round() - letter) / scale)
}

/// [`mono`] text on one line, for a painter.
pub fn mono_galley(ui: &egui::Ui, text: impl Into<String>, size: f32, color: Color32) -> std::sync::Arc<egui::Galley> {
    egui::WidgetText::from(mono(ui, text, size).color(color)).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Monospace,
    )
}

pub fn panel_frame() -> Frame {
    Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(PANEL_RADIUS))
        .inner_margin(Margin::same(16))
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

/// Crisp custom-drawn checkbox with a real rounded box, visible border, and accent checked fill.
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
            .truncate()
            .sense(egui::Sense::CLICK),
        );
        crate::focus::ring(&resp, rect.union(label_resp.rect));
        if (resp.clicked() || label_resp.clicked()) && ui.is_enabled() {
            *checked = !*checked;
            resp.mark_changed();
        }
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), *checked, label));
        let hovered = resp.hovered() || label_resp.hovered();
        let (fill, stroke) = if !ui.is_enabled() {
            (
                Color32::from_rgb(0x1a, 0x1b, 0x22),
                Stroke::new(1.0_f32, BORDER),
            )
        } else if *checked {
            (primary_bg(), Stroke::new(1.0_f32, primary_border()))
        } else if hovered {
            (HOVER, Stroke::new(1.0_f32, accent()))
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
    .fill(primary_bg())
    .stroke(Stroke::new(1.0_f32, primary_border()))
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
    .stroke(Stroke::new(1.0_f32, CONTROL_BORDER))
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
    .stroke(Stroke::new(1.0_f32, SAMPLE_BORDER))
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
    .stroke(Stroke::new(1.0_f32, DANGER_BORDER))
    .corner_radius(CornerRadius::same(CONTROL_RADIUS))
    .min_size(Vec2::new(0.0, 34.0))
}

/// A small label that is clearly no button, as high in a row of buttons as anywhere else.
pub fn status_badge(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    let font = FontId::new(11.5, FontFamily::Name(SEMIBOLD_FONT.into()));
    let galley = ui.painter().layout_no_wrap(text.into(), font, fg);
    let (rect, response) = ui.allocate_exact_size(galley.size() + Vec2::new(12.0, 4.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(TAG_RADIUS), bg);
    ui.painter().galley(rect.min + Vec2::new(6.0, 2.0), galley, fg);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}
