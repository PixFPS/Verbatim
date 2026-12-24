//! Using the app without a mouse: where Tab goes, the ring around what the keyboard is on,
//! scrolling to it, and going back to where one was after a dialog or a list.

use crate::theme;
use egui::{ComboBox, Context, Event, Id, IdMap, InnerResponse, Key, LayerId, RawInput, Rect, Response, ScrollArea, Stroke, Ui, WidgetText};

/// A part of a layer: from this widget to that one, in the order they were drawn.
#[derive(Clone, Copy, PartialEq)]
struct Part {
    layer: LayerId,
    from: usize,
    to: usize,
}

impl Part {
    fn has(&self, at: usize) -> bool {
        (self.from..self.to).contains(&at)
    }
}

/// What the page told about itself while it was drawn.
#[derive(Default)]
struct Notes {
    /// Drawn early because of the layout, but seen later.
    later: Vec<(Id, Part)>,
    /// Where those are seen. Without a place it is after everything else.
    places: Vec<(Id, usize)>,
    /// Long lists: one stop of the Tab key each, at this widget if it is there.
    lists: Vec<(Part, Option<Id>)>,
    /// Widgets that are only a part of what the ring goes around.
    rings: IdMap<Rect>,
    dialogs: Vec<LayerId>,
    /// From this height on something lies over the page.
    cover: Option<f32>,
}

#[derive(Default)]
struct Focus {
    /// Whether the keyboard moved the focus last. A mouse click takes the ring away.
    by_keyboard: bool,
    /// Presses of Tab, less those with Shift.
    steps: i32,
    focused: Option<Id>,
    /// Scroll to this widget once.
    reveal: Option<Id>,
    /// Dialogs that are open, and what had the focus before each.
    dialogs: Vec<(LayerId, Option<Id>)>,
    /// The open list of a combo box, and what had the focus before.
    popup: Option<Option<Id>>,
    /// It closed in this frame, after it was drawn once more.
    popup_closes: bool,
    /// A dialog or a list just opened with the keyboard: go in as soon as it is there,
    /// within this many frames.
    go_in: u8,
    now: Notes,
    before: Notes,
}

fn has(ctx: &Context, id: Id) -> bool {
    ctx.viewport(|v| v.this_pass.widgets.contains(id))
}

/// How many widgets this layer has so far.
fn drawn(ui: &Ui) -> usize {
    ui.ctx().viewport(|v| v.this_pass.widgets.get_layer(ui.layer_id()).count())
}

fn note(ctx: &Context, note: impl FnOnce(&mut Focus)) {
    ctx.with_plugin(note);
}

/// Every stop of the Tab key, in the order the eye goes: what the last pass drew, front layer only.
fn stops(ctx: &Context, notes: &Notes, focused: Option<Id>) -> Vec<Id> {
    let mut layers: Vec<LayerId> = ctx.viewport(|v| v.prev_pass.widgets.layers().filter(|(_, w)| w.iter().any(|w| w.enabled && w.sense.is_focusable())).map(|(l, _)| *l).collect());
    let above: Vec<LayerId> = ctx.memory(|m| {
        layers.retain(|l| m.allows_interaction(*l));
        m.layer_ids().collect()
    });
    layers.sort_by_key(|l| (l.order, above.iter().position(|a| a == l)));
    if egui::Popup::is_any_open(ctx) {
        layers.drain(..layers.len().saturating_sub(1));
    }
    let mut all: Vec<(bool, Id)> = layers.into_iter().flat_map(|layer| {
        let widgets: Vec<(usize, egui::WidgetRect)> = ctx.viewport(|v| {
            v.prev_pass.widgets.get_layer(layer).copied().enumerate().filter(|(_, w)| w.enabled && w.sense.is_focusable()).collect()
        });
        let lists: Vec<(Part, Option<Id>)> = notes.lists.iter().filter(|(p, _)| p.layer == layer).map(|&(part, wanted)| {
            let inside = || widgets.iter().filter(|(at, _)| part.has(*at)).map(|(_, w)| w);
            let one = inside().find(|w| Some(w.id) == focused)
                .or_else(|| inside().find(|w| Some(w.id) == wanted))
                .or_else(|| inside().find(|w| w.interact_rect.is_positive()));
            (part, one.map(|w| w.id))
        }).collect();
        let mut seen: Vec<_> = widgets.iter()
            .filter(|(at, w)| lists.iter().all(|(part, one)| !part.has(*at) || *one == Some(w.id)))
            .map(|(at, w)| {
                let turn = match notes.later.iter().find(|(_, p)| p.layer == layer && p.has(*at)) {
                    Some((key, _)) => (notes.places.iter().find(|(k, _)| k == key).map_or(usize::MAX, |(_, place)| *place), 0, *at),
                    None => (*at, 1, *at),
                };
                (turn, w.rect, w.id)
            })
            .collect();
        seen.sort_by_key(|s| s.0);
        // A row drawn from its right end is still read from the left.
        let beside = |a: Rect, b: Rect| a.y_range().contains(b.center().y) && b.y_range().contains(a.center().y);
        for row in seen.chunk_by_mut(|a, b| beside(a.1, b.1)) {
            row.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
        }
        seen.into_iter().map(|s| (s.0.0 == usize::MAX, s.2)).collect::<Vec<_>>()
    }).collect();
    // What comes at the end of the window comes after what lies over the page, too.
    all.sort_by_key(|(at_the_end, _)| *at_the_end);
    all.into_iter().map(|(_, id)| id).collect()
}

impl egui::Plugin for Focus {
    fn debug_name(&self) -> &'static str {
        "focus"
    }

    fn input_hook(&mut self, _ctx: &Context, input: &mut RawInput) {
        input.events.retain(|event| match event {
            Event::Key { key: Key::Tab, pressed, modifiers, .. } if !modifiers.any() || modifiers.shift_only() => {
                if *pressed {
                    self.by_keyboard = true;
                    self.steps += if modifiers.shift { -1 } else { 1 };
                }
                false
            }
            Event::Key { key: Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight | Key::Enter | Key::Space, pressed: true, .. } | Event::AccessKitActionRequest(_) => {
                self.by_keyboard = true;
                true
            }
            Event::PointerButton { pressed: true, .. } | Event::Touch { .. } => {
                self.by_keyboard = false;
                true
            }
            _ => true,
        });
    }

    fn on_begin_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        self.before = std::mem::take(&mut self.now);
        let mut focused = ctx.memory(|m| m.focused());
        let steps = std::mem::take(&mut self.steps);
        let moved = focused != self.focused;
        if steps != 0 || self.go_in > 0 || (moved && focused.is_some()) {
            let stops = stops(ctx, &self.before, focused);
            let at = focused.and_then(|f| stops.iter().position(|s| *s == f));
            // A list isn't drawn yet while its box can still be reached.
            let waits = egui::Popup::is_any_open(ctx) && self.popup.flatten().is_some_and(|opener| stops.contains(&opener));
            let goal = if steps != 0 {
                let from = at.map_or(if steps > 0 { -1 } else { 0 }, |at| at as i32);
                (!stops.is_empty()).then(|| stops[(from + steps).rem_euclid(stops.len() as i32) as usize])
            } else if self.go_in > 0 && at.is_none() && !waits {
                // Past the × of a dialog, which is only its first stop.
                stops.get(1).filter(|_| !egui::Popup::is_any_open(ctx)).or(stops.first()).copied()
            } else if at.is_none() && ctx.memory(|m| m.focused_via()).is_some_and(|via| via != egui::FocusDirection::None) {
                // An arrow key left the dialog or the list for something behind it.
                self.focused.filter(|f| stops.contains(f))
            } else {
                None
            };
            if let Some(goal) = goal {
                ctx.memory_mut(|m| m.request_focus(goal));
                focused = Some(goal);
            }
            self.go_in = if goal.is_none() && (at.is_none() || waits) { self.go_in.saturating_sub(1) } else { 0 };
        }
        if focused != self.focused {
            self.focused = focused;
            self.reveal = focused.filter(|_| self.by_keyboard);
            ctx.request_repaint();
        }
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        self.reveal = None;
        let focused = ctx.memory(|m| m.focused());
        let mut back = None;
        while let Some(&(layer, from)) = self.dialogs.last() {
            if self.now.dialogs.contains(&layer) {
                break;
            }
            self.dialogs.pop();
            back = from.or(back);
        }
        for layer in &self.now.dialogs {
            if !self.dialogs.iter().any(|(l, _)| l == layer) {
                self.dialogs.push((*layer, focused));
                self.go_in = if self.by_keyboard { 10 } else { 0 };
            }
        }
        match (egui::Popup::is_any_open(ctx), self.popup) {
            (true, None) => {
                self.popup = Some(focused);
                self.go_in = if self.by_keyboard { 10 } else { 0 };
            }
            (false, Some(_)) if !self.popup_closes => {
                self.popup_closes = true;
                ctx.request_repaint();
            }
            (false, Some(from)) => {
                self.popup_closes = false;
                self.popup = None;
                back = back.or(from);
            }
            _ => {}
        }
        if let Some(back) = back.filter(|b| has(ctx, *b) && !focused.is_some_and(|f| has(ctx, f))) {
            ctx.memory_mut(|m| m.request_focus(back));
        }
        if self.go_in > 0 {
            ctx.request_repaint();
        }

        let Some(id) = focused.filter(|_| self.by_keyboard) else { return };
        // A text box shows the focus itself, with the mouse too.
        if egui::TextEdit::load_state(ctx, id).is_some() {
            return;
        }
        let Some(widget) = ctx.viewport(|v| v.this_pass.widgets.get(id).copied()) else { return };
        let rect = self.now.rings.get(&id).copied().unwrap_or(widget.interact_rect);
        if rect.is_positive() {
            let screen = ctx.content_rect().shrink(1.0);
            let rect = rect.expand(3.0).intersect(screen);
            let radius = (rect.height() * 0.5).min(9.0);
            ctx.layer_painter(widget.layer_id).rect_stroke(rect, radius, Stroke::new(2.0_f32, theme::accent()), egui::StrokeKind::Inside);
        }
    }
}

/// Called once for the window.
pub fn install(ctx: &Context) {
    ctx.add_plugin(Focus::default());
}

/// A dialog in this layer is open: nothing behind it can be reached.
pub(crate) fn dialog(ctx: &Context, layer: LayerId) {
    ctx.memory_mut(|m| m.set_modal_layer(layer));
    note(ctx, |f| f.now.dialogs.push(layer));
}

/// Whether a dialog is open, so keys don't also work on the page behind it.
pub fn dialog_open(ctx: &Context) -> bool {
    ctx.with_plugin(|f: &mut Focus| !f.dialogs.is_empty()).unwrap_or(false)
}

/// For what has to be drawn before other things, but is read after them: at the [`place`]
/// with this key, or at the end of the page.
pub fn later<R>(ui: &mut Ui, key: &str, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let (layer, from) = (ui.layer_id(), drawn(ui));
    let result = contents(ui);
    let to = drawn(ui);
    note(ui.ctx(), |f| f.now.later.push((Id::unique(key), Part { layer, from, to })));
    result
}

/// From this height on something lies over the page, and [`follow`] scrolls until what the
/// keyboard is on is above it. Said before the page is drawn.
pub(crate) fn cover_from(ctx: &Context, y: f32) {
    note(ctx, |f| f.now.cover = Some(y));
}

/// Where the eye finds what was drawn [`later`].
pub fn place(ui: &Ui, key: &str) {
    let at = drawn(ui);
    note(ui.ctx(), |f| f.now.places.push((Id::unique(key), at)));
}

/// A long list is one stop of the Tab key: at `chosen`, or else at the first line in sight.
pub fn list<R>(ui: &mut Ui, chosen: Option<Id>, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let (layer, from) = (ui.layer_id(), drawn(ui));
    let result = contents(ui);
    let to = drawn(ui);
    note(ui.ctx(), |f| f.now.lists.push((Part { layer, from, to }, chosen)));
    result
}

/// The ring goes around all of `rect`, not only around the widget.
pub fn ring(response: &Response, rect: Rect) {
    note(&response.ctx, |f| {
        f.now.rings.insert(response.id, rect);
    });
}

/// Scrolls to the widget in `contents` that the keyboard has just reached.
/// For the contents of a scroll area.
pub fn follow<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let (reveal, cover) = ui.ctx().with_plugin(|f: &mut Focus| (f.reveal, f.now.cover)).unwrap_or_default();
    let from = drawn(ui);
    let result = contents(ui);
    if let Some(id) = reveal {
        let layer = ui.layer_id();
        let found = ui.ctx().viewport(|v| v.this_pass.widgets.order(id).filter(|&(l, at)| l == layer && at >= from).and_then(|_| v.this_pass.widgets.get(id)).map(|w| w.rect));
        if let Some(rect) = found {
            let clip = ui.clip_rect();
            // How much of the end of it lies under something else.
            let under = cover.filter(|_| layer.order == egui::Order::Background).map_or(0.0, |y| (clip.bottom() - y).max(0.0));
            // With some of what comes next, so there is always something to go on to.
            let wanted = Rect::from_x_y_ranges(clip.x_range(), egui::Rangef::new(rect.top() - 28.0, rect.bottom() + 28.0 + under));
            if rect.top() - 6.0 < clip.top() || rect.bottom() + 6.0 > clip.bottom() - under {
                ui.scroll_to_rect(wanted, None);
            }
        }
    }
    result
}

/// A scroll area that keeps what the keyboard is on in sight.
pub trait Following {
    fn show_following<R>(self, ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> egui::scroll_area::ScrollAreaOutput<R>;
}

impl Following for ScrollArea {
    fn show_following<R>(self, ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> egui::scroll_area::ScrollAreaOutput<R> {
        self.show(ui, |ui| follow(ui, contents))
    }
}

/// A combo box with a name for screen readers. Texts too long for it or for its list are cut
/// off at the end, and pointing at the box shows all of what is chosen.
pub trait Named {
    fn show_named<R>(self, ui: &mut Ui, name: &str, width: f32, chosen: impl Into<WidgetText>, contents: impl FnOnce(&mut Ui) -> R) -> InnerResponse<Option<R>>;
}

impl Named for ComboBox<'_> {
    fn show_named<R>(self, ui: &mut Ui, name: &str, width: f32, chosen: impl Into<WidgetText>, contents: impl FnOnce(&mut Ui) -> R) -> InnerResponse<Option<R>> {
        const WIDEST: f32 = 520.0;
        let chosen = chosen.into();
        let whole = chosen.text().to_owned();
        let too_wide = ui.scope_id().with((name, "too wide"));
        let mut shown = ui.scope(|ui| {
            ui.set_max_width(width.min(ui.available_width()));
            self.width(ui.max_rect().width()).truncate().selected_text(chosen).show_ui(ui, |ui| {
            let widest = WIDEST.min(ui.ctx().content_rect().width() - 48.0);
            if ui.data(|d| d.get_temp(too_wide)).unwrap_or(false) {
                ui.set_max_width(widest);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            }
            // Apart, because a list never gets narrower again once it was drawn wide.
            let mut list = ui.new_child(egui::UiBuilder::new().max_rect(ui.available_rect_before_wrap()).layout(*ui.layout()));
            let result = follow(&mut list, contents);
            let mut drawn = list.min_rect();
            let is_wide = drawn.width() > widest;
            drawn.set_width(drawn.width().min(widest));
            ui.advance_cursor_after_rect(drawn);
            // A click closes the list, and so does choosing with the keyboard.
            let inside = ui.memory(|m| m.focused()).and_then(|f| ui.ctx().read_response(f)).is_some_and(|r| r.layer_id == ui.layer_id());
            if inside && !ui.ctx().text_edit_focused() && ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space)) {
                ui.close();
            }
            if is_wide {
                ui.data_mut(|d| d.insert_temp(too_wide, true));
                ui.ctx().request_repaint();
            }
            result
        })
        }).inner;
        let font = egui::TextStyle::Button.resolve(ui.style());
        let room = shown.response.rect.width() - 2.0 * ui.spacing().button_padding.x - ui.spacing().icon_width - ui.spacing().icon_spacing;
        if ui.painter().layout_no_wrap(whole.clone(), font, egui::Color32::WHITE).size().x > room + 0.5 {
            shown.response = shown.response.on_hover_text(whole);
        }
        shown.response = shown.response.accessible_name(name);
        shown
    }
}

/// Tells screen readers what a control drawn by hand is: its kind, whether it is chosen, its name.
pub fn chosen(response: &Response, role: egui::Role, chosen: bool, name: &str) {
    response.widget_info(|| egui::WidgetInfo::selected(role, response.enabled(), chosen, name));
    if matches!(role, egui::Role::Tab | egui::Role::ListBoxOption) {
        response.ctx.accesskit_node_builder(response.id, |node| {
            node.clear_toggled();
            node.set_selected(chosen);
        });
    }
}

/// The same for a button that only has a picture.
pub fn button(response: &Response, name: &str) {
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), name));
}
