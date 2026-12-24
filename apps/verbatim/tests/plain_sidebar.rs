//! The sidebar of an app without an extension, whose rows must not move when the
//! layout for longer sidebars changes.

mod common;

use common::Window;
use verbatim::egui::{self, vec2};
use verbatim::ui::VerbatimApp;
use verbatim::VERBATIM;

const ROWS: [&str; 13] = [
    "WORKFLOW", "Record", "New Project", "Projects", "Review", "Export", "LIBRARY", "Search", "Known Voices", "SYSTEM", "Word Packs", "Models", "Settings",
];
/// Centers of `ROWS`, 44 from row to row and 49.5 from the last one to the next heading.
const CENTERS: [f32; 13] = [82.5, 120.0, 164.0, 208.0, 252.0, 296.0, 345.5, 383.0, 427.0, 476.5, 514.0, 558.0, 602.0];
/// In the smallest window, where all of them come closer together to fit.
const CLOSER: [f32; 13] = [82.5, 113.5, 150.5, 187.5, 224.5, 261.5, 301.5, 332.5, 369.5, 409.5, 440.5, 477.5, 514.5];

#[test]
fn rows_stay_where_they_were_without_an_extension() {
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var(VERBATIM.data_dir_env, dir.path());
    verbatim::spec::install(VERBATIM);
    let ctx = egui::Context::default();
    let app = VerbatimApp::headless(&ctx);
    let mut w = Window { ctx, app, size: vec2(0.0, 0.0) };
    for size in [vec2(960.0, 620.0), vec2(1380.0, 840.0), vec2(1920.0, 1080.0)] {
        w.size = size;
        // The sidebar is drawn first, so its rows are found before page titles.
        let centers = ROWS.map(|row| w.find(row).unwrap_or_else(|| panic!("{row} is not shown at {size}")).y);
        let (expected, height) = if size.y < 700.0 { (CLOSER, 31.0) } else { (CENTERS, 34.0) };
        assert_eq!(centers, expected, "at {size}");
        // The selected row: 192 wide, in the sidebar's 14 px margin.
        let row = w.settle().iter().find_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.fill == VERBATIM.palette.accent_tint_bg => Some(r.rect),
            _ => None,
        });
        assert_eq!(row.unwrap(), egui::Rect::from_center_size(egui::pos2(110.0, centers[2]), vec2(192.0, height)), "at {size}");
    }
}
