use crate::project::Project;
use crate::theme::{
    accent, palette,
    speaker_color, BORDER, CONTROL, INK_3, KBD_BG, KBD_BORDER, MUTED, SURFACE_SUNKEN,
};
use egui::{
    pos2, Color32, Painter, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, Ui,
    Vec2,
};

/// Geometric brand mark in the app's colors: 26x26 rounded emblem with 4 crisp audio-wave bars.
pub fn brand_mark(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(26.0, 26.0), Sense::hover());
    let p = ui.painter();
    p.rect(
        rect,
        7.0,
        palette().emblem_bg,
        Stroke::new(1.0_f32, palette().emblem_border),
        egui::StrokeKind::Inside,
    );
    let heights = [7.0_f32, 14.0, 10.0, 6.0];
    let bar_w = 2.4_f32;
    let gap = 2.2_f32;
    let total_w = heights.len() as f32 * bar_w + (heights.len() - 1) as f32 * gap;
    let start_x = rect.center().x - total_w * 0.5;
    let cy = rect.center().y;
    for (i, &h) in heights.iter().enumerate() {
        let x = start_x + i as f32 * (bar_w + gap);
        let r = Rect::from_min_max(pos2(x, cy - h * 0.5), pos2(x + bar_w, cy + h * 0.5));
        let col = if i == 1 { Color32::WHITE } else { accent() };
        p.rect_filled(r, 1.2, col);
    }
}

/// Crisp 2-segment vector checkmark (never uses the `√` font glyph!).
pub fn paint_check(p: &Painter, center: Pos2, size: f32, color: Color32) {
    let s = size * 0.5;
    let pts = vec![
        pos2(center.x - s * 0.72, center.y + s * 0.05),
        pos2(center.x - s * 0.16, center.y + s * 0.58),
        pos2(center.x + s * 0.75, center.y - s * 0.52),
    ];
    p.add(Shape::line(pts, Stroke::new(1.8_f32, color)));
}

/// Crisp vector play triangle.
pub fn paint_play(p: &Painter, center: Pos2, size: f32, color: Color32) {
    let s = size * 0.5;
    let pts = vec![
        pos2(center.x - s * 0.45, center.y - s * 0.78),
        pos2(center.x + s * 0.80, center.y),
        pos2(center.x - s * 0.45, center.y + s * 0.78),
    ];
    p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Crisp vector previous-track / back triangle.
pub fn paint_prev(p: &Painter, center: Pos2, size: f32, color: Color32) {
    let s = size * 0.5;
    let pts = vec![
        pos2(center.x + s * 0.45, center.y - s * 0.72),
        pos2(center.x - s * 0.72, center.y),
        pos2(center.x + s * 0.45, center.y + s * 0.72),
    ];
    p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Crisp vector stop square.
pub fn paint_stop(p: &Painter, center: Pos2, size: f32, color: Color32) {
    let s = size * 0.44;
    let r = Rect::from_center_size(center, Vec2::splat(s * 2.0));
    p.rect_filled(r, 1.8, color);
}

/// Crisp vector close `×` icon (two diagonal strokes).
pub fn paint_close_x(p: &Painter, center: Pos2, size: f32, color: Color32) {
    let s = size * 0.42;
    let stroke = Stroke::new(1.75_f32, color);
    p.line_segment(
        [pos2(center.x - s, center.y - s), pos2(center.x + s, center.y + s)],
        stroke,
    );
    p.line_segment(
        [pos2(center.x + s, center.y - s), pos2(center.x - s, center.y + s)],
        stroke,
    );
}

/// Vector download arrow over a tray.
pub fn paint_download(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let s = size * 0.5;
    let stroke = Stroke::new(1.7_f32, color);
    let tip = pos2(c.x, c.y + s * 0.38);
    p.line_segment([pos2(c.x, c.y - s * 0.9), tip], stroke);
    p.add(Shape::line(vec![pos2(c.x - s * 0.48, c.y - s * 0.1), tip, pos2(c.x + s * 0.48, c.y - s * 0.1)], stroke));
    p.add(Shape::line(
        vec![
            pos2(c.x - s * 0.85, c.y + s * 0.45),
            pos2(c.x - s * 0.85, c.y + s * 0.9),
            pos2(c.x + s * 0.85, c.y + s * 0.9),
            pos2(c.x + s * 0.85, c.y + s * 0.45),
        ],
        stroke,
    ));
}

/// Vector trash can: lid, handle and a tapered body with two ribs.
pub fn paint_trash(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let s = size * 0.5;
    let stroke = Stroke::new(1.5_f32, color);
    let lid_y = c.y - s * 0.62;
    p.line_segment([pos2(c.x - s * 0.82, lid_y), pos2(c.x + s * 0.82, lid_y)], stroke);
    p.add(Shape::line(
        vec![
            pos2(c.x - s * 0.3, lid_y),
            pos2(c.x - s * 0.3, lid_y - s * 0.3),
            pos2(c.x + s * 0.3, lid_y - s * 0.3),
            pos2(c.x + s * 0.3, lid_y),
        ],
        stroke,
    ));
    p.add(Shape::line(
        vec![
            pos2(c.x - s * 0.62, lid_y + s * 0.2),
            pos2(c.x - s * 0.5, c.y + s * 0.9),
            pos2(c.x + s * 0.5, c.y + s * 0.9),
            pos2(c.x + s * 0.62, lid_y + s * 0.2),
        ],
        stroke,
    ));
    for dx in [-0.2, 0.2] {
        p.line_segment(
            [pos2(c.x + s * dx, c.y - s * 0.12), pos2(c.x + s * dx, c.y + s * 0.6)],
            Stroke::new(1.2_f32, color),
        );
    }
}

/// Sidebar nav icons (16x16 crisp minimal vector strokes).
pub fn paint_nav_plus(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let r = s * 0.44;
    let st = Stroke::new(1.6_f32, col);
    p.line_segment([pos2(c.x - r, c.y), pos2(c.x + r, c.y)], st);
    p.line_segment([pos2(c.x, c.y - r), pos2(c.x, c.y + r)], st);
}

pub fn paint_nav_record(p: &Painter, c: Pos2, s: f32, col: Color32) {
    p.circle_stroke(c, s * 0.44, Stroke::new(1.5_f32, col));
    p.circle_filled(c, s * 0.2, col);
}

pub fn paint_nav_queue(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let r = s * 0.44;
    let st = Stroke::new(1.5_f32, col);
    for dy in [-r * 0.72, 0.0, r * 0.72] {
        p.line_segment([pos2(c.x - r, c.y + dy), pos2(c.x + r, c.y + dy)], st);
    }
}

pub fn paint_nav_review(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let r = s * 0.44;
    let st = Stroke::new(1.5_f32, col);
    p.rect_stroke(
        Rect::from_center_size(c, Vec2::splat(r * 2.0)),
        2.5,
        st,
        egui::StrokeKind::Inside,
    );
    p.line_segment(
        [pos2(c.x - r * 0.5, c.y - r * 0.25), pos2(c.x + r * 0.5, c.y - r * 0.25)],
        st,
    );
    p.line_segment(
        [pos2(c.x - r * 0.5, c.y + r * 0.25), pos2(c.x + r * 0.2, c.y + r * 0.25)],
        st,
    );
}

pub fn paint_nav_export(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let r = s * 0.44;
    let st = Stroke::new(1.5_f32, col);
    p.line_segment([pos2(c.x, c.y + r * 0.5), pos2(c.x, c.y - r * 0.7)], st);
    p.add(Shape::line(
        vec![
            pos2(c.x - r * 0.5, c.y - r * 0.2),
            pos2(c.x, c.y - r * 0.7),
            pos2(c.x + r * 0.5, c.y - r * 0.2),
        ],
        st,
    ));
    p.line_segment([pos2(c.x - r * 0.7, c.y + r * 0.8), pos2(c.x + r * 0.7, c.y + r * 0.8)], st);
}

pub fn paint_nav_models(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let r = s * 0.44;
    let st = Stroke::new(1.5_f32, col);
    p.add(Shape::line(
        vec![
            pos2(c.x, c.y - r),
            pos2(c.x + r, c.y - r * 0.35),
            pos2(c.x, c.y + r * 0.3),
            pos2(c.x - r, c.y - r * 0.35),
            pos2(c.x, c.y - r),
        ],
        st,
    ));
    p.add(Shape::line(
        vec![
            pos2(c.x - r, c.y + r * 0.25),
            pos2(c.x, c.y + r * 0.9),
            pos2(c.x + r, c.y + r * 0.25),
        ],
        st,
    ));
}

/// Lines of text with one word marked.
pub fn paint_nav_words(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let r = s * 0.44;
    let st = Stroke::new(1.5_f32, col);
    p.line_segment([pos2(c.x - r, c.y - r * 0.8), pos2(c.x + r, c.y - r * 0.8)], st);
    p.line_segment([pos2(c.x - r, c.y), pos2(c.x - r * 0.2, c.y)], st);
    p.circle_filled(pos2(c.x + r * 0.55, c.y), r * 0.35, col);
    p.line_segment([pos2(c.x - r, c.y + r * 0.8), pos2(c.x + r * 0.5, c.y + r * 0.8)], st);
}

/// Two sliders: the default icon of an extension page.
pub fn paint_nav_voice(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let (r, st) = (s * 0.44, Stroke::new(1.5_f32, col));
    p.circle_stroke(c - Vec2::new(0.0, r * 0.45), r * 0.45, st);
    let body = [(-0.9, 0.9), (-0.6, 0.35), (0.6, 0.35), (0.9, 0.9)].map(|(x, y)| c + r * Vec2::new(x, y));
    p.add(egui::Shape::line(body.to_vec(), st));
}

pub fn paint_nav_tool(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let r = s * 0.44;
    let st = Stroke::new(1.5_f32, col);
    for (y, x) in [(-0.45, 0.35), (0.45, -0.35)] {
        let (y, knob) = (c.y + r * y, c.x + r * x);
        p.line_segment([pos2(c.x - r, y), pos2(c.x + r, y)], st);
        p.circle_filled(pos2(knob, y), r * 0.34, col);
    }
}

pub fn paint_nav_settings(p: &Painter, c: Pos2, s: f32, col: Color32) {
    let r = s * 0.42;
    let st = Stroke::new(1.5_f32, col);
    p.circle_stroke(c, r * 0.55, st);
    for i in 0..6 {
        let ang = (i as f32) * std::f32::consts::TAU / 6.0;
        let (sin, cos) = ang.sin_cos();
        p.line_segment(
            [
                pos2(c.x + cos * r * 0.65, c.y + sin * r * 0.65),
                pos2(c.x + cos * r * 1.05, c.y + sin * r * 1.05),
            ],
            st,
        );
    }
}

/// Crisp vector upload/waveform icon for the Add Audio drop zone.
pub fn paint_upload_icon(p: &Painter, center: Pos2, size: f32, color: Color32) {
    let s = size * 0.5;
    let stroke = Stroke::new(1.75_f32, color);
    // Upward arrow shaft
    p.line_segment(
        [pos2(center.x, center.y + s * 0.35), pos2(center.x, center.y - s * 0.68)],
        stroke,
    );
    // Arrowhead
    p.add(Shape::line(
        vec![
            pos2(center.x - s * 0.42, center.y - s * 0.25),
            pos2(center.x, center.y - s * 0.68),
            pos2(center.x + s * 0.42, center.y - s * 0.25),
        ],
        stroke,
    ));
    // Tray base
    p.add(Shape::line(
        vec![
            pos2(center.x - s * 0.78, center.y + s * 0.32),
            pos2(center.x - s * 0.78, center.y + s * 0.72),
            pos2(center.x + s * 0.78, center.y + s * 0.72),
            pos2(center.x + s * 0.78, center.y + s * 0.32),
        ],
        stroke,
    ));
}

/// Crisp vector alert/review badge (circle with `!`) so Review status never relies on color alone.
pub fn paint_review_badge(p: &Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.5;
    p.circle_stroke(center, r, Stroke::new(1.3_f32, color));
    p.line_segment(
        [pos2(center.x, center.y - r * 0.45), pos2(center.x, center.y + r * 0.08)],
        Stroke::new(1.5_f32, color),
    );
    p.circle_filled(pos2(center.x, center.y + r * 0.42), 1.0, color);
}

/// Crisp vector icon button (28x28 or custom size) with hover fill.
pub fn vector_icon_button(
    ui: &mut Ui,
    name: &str,
    size: Vec2,
    fill: Color32,
    hover_fill: Color32,
    stroke: Stroke,
    draw_icon: impl FnOnce(&Painter, Pos2, bool),
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.hovered();
    let bg = if hovered { hover_fill } else { fill };
    ui.painter()
        .rect(rect, 7.0, bg, stroke, egui::StrokeKind::Inside);
    draw_icon(ui.painter(), rect.center(), hovered);
    crate::focus::button(&resp, name);
    resp
}

/// Crisp custom-painted radio circle matching `styled_checkbox`.
pub fn paint_radio(p: &Painter, center: Pos2, selected: bool, hovered: bool) {
    let r = 8.0_f32;
    let (fill, stroke) = if selected {
        (palette().emblem_bg, Stroke::new(1.5_f32, accent()))
    } else if hovered {
        (CONTROL, Stroke::new(1.2_f32, accent()))
    } else {
        (CONTROL, Stroke::new(1.2_f32, Color32::from_rgb(0x4b, 0x4d, 0x5f)))
    };
    p.circle(center, r, fill, stroke);
    if selected {
        p.circle_filled(center, 3.8, accent());
    }
}

/// Compact Linear / Raycast-style keyboard keycap hint (`Space` `Play`) — 20px tall.
pub fn keycap_hint(ui: &mut Ui, key: &str, desc: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let galley = crate::theme::mono_galley(ui, key, 10.5, MUTED);
        let w = (galley.size().x + 10.0).max(20.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::hover());
        ui.painter().rect(
            rect,
            4.0,
            KBD_BG,
            Stroke::new(1.0_f32, KBD_BORDER),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(
            pos2(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            MUTED,
        );
        ui.label(RichText::new(desc).size(11.5).color(INK_3));
    });
}

/// Descript / Riverside-style interactive speaker activity timeline (8px pill with playhead).
/// Returns `Some(timestamp_secs)` if the user clicks on the timeline to jump. The list of
/// lines does the same for the keyboard, so Tab passes this by.
pub fn speaker_timeline(ui: &mut Ui, project: &Project, active_time: Option<f64>) -> Option<f64> {
    let w = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 10.0), Sense::CLICK);
    crate::focus::button(&resp, "Jump to a time");
    let p = ui.painter();
    let track = Rect::from_center_size(rect.center(), Vec2::new(w, 8.0));
    p.rect(
        track,
        4.0,
        SURFACE_SUNKEN,
        Stroke::new(1.0_f32, BORDER),
        egui::StrokeKind::Inside,
    );
    let total_dur = project
        .duration_secs
        .unwrap_or_else(|| project.rows.iter().map(|r| r.end).fold(0.0_f64, f64::max))
        .max(1.0);
    let inner = track.shrink2(Vec2::new(1.5, 1.5));
    for row in &project.rows {
        let x0 = inner.left() + ((row.start / total_dur) as f32).clamp(0.0, 1.0) * inner.width();
        let x1 = inner.left() + ((row.end / total_dur) as f32).clamp(0.0, 1.0) * inner.width();
        let seg = Rect::from_min_max(pos2(x0, inner.top()), pos2(x1.max(x0 + 1.5), inner.bottom()));
        p.rect_filled(seg, 2.0, speaker_color(row.speaker).gamma_multiply(0.82));
    }
    if let Some(t) = active_time {
        let frac = (t / total_dur).clamp(0.0, 1.0) as f32;
        let px = inner.left() + frac * inner.width();
        p.rect_filled(
            Rect::from_center_size(pos2(px, rect.center().y), Vec2::new(2.5, 12.0)),
            1.0,
            Color32::WHITE,
        );
    }
    if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let frac = ((pos.x - inner.left()) / inner.width().max(1.0)).clamp(0.0, 1.0) as f64;
            return Some(frac * total_dur);
        }
    }
    None
}
