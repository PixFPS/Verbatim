//! Draws a headless app and clicks what it shows.
#![allow(dead_code)]

use verbatim::egui;
use verbatim::ui::VerbatimApp;

pub struct Window {
    pub ctx: egui::Context,
    pub app: VerbatimApp,
    pub size: egui::Vec2,
}

impl Window {
    pub fn frame(&mut self, events: Vec<egui::Event>) -> Vec<egui::epaint::ClippedShape> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        self.app.headless_frame(&self.ctx, input).shapes
    }

    pub fn settle(&mut self) -> Vec<egui::epaint::ClippedShape> {
        for _ in 0..3 {
            self.frame(vec![]);
        }
        self.frame(vec![])
    }

    pub fn texts(&mut self) -> Vec<String> {
        self.settle().iter().filter_map(|s| text(&s.shape)).map(|(t, _)| t).collect()
    }

    pub fn shows(&mut self, wanted: &str) -> bool {
        self.texts().iter().any(|t| t == wanted)
    }

    /// The center of a text, if it is inside the window and not clipped away.
    pub fn find(&mut self, wanted: &str) -> Option<egui::Pos2> {
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, self.size);
        self.settle().iter().find_map(|s| {
            let (t, pos) = text(&s.shape)?;
            (t == wanted && s.clip_rect.intersect(window).contains(pos)).then_some(pos)
        })
    }

    pub fn click(&mut self, wanted: &str) {
        assert!(self.click_if_shown(wanted), "{wanted} is not shown");
    }

    pub fn click_if_shown(&mut self, wanted: &str) -> bool {
        let Some(pos) = self.find(wanted) else { return false };
        let button = |pressed| egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default(),
        };
        self.frame(vec![egui::Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
        true
    }
}

fn text(shape: &egui::Shape) -> Option<(String, egui::Pos2)> {
    match shape {
        egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.size() / 2.0)),
        _ => None,
    }
}
