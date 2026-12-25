//! What comes by itself while someone is working: an update, a running link import, recordings
//! that arrived meanwhile and a crash of the last run. It lies over the bottom of the page and
//! pushes nothing.

use super::*;
use crate::ext::KNOWN_VOICES;
use crate::theme::{primary_button, secondary_button};
use egui::Rect;

/// The most urgent first. Only one is shown at a time, and the next one after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Bar {
    /// The window is about to close for it.
    Installing,
    /// Runs now and can only be stopped here.
    LinkImport,
    /// Waits for an answer, and the recordings with it.
    Arrived,
    Update,
    /// The app crashed last time and wrote a report.
    Crashed,
    /// From the extension for the page that is open. The number tells one from another.
    Offer(u64),
}

#[derive(Default)]
pub(super) struct Bars {
    /// Which one is shown, and since when.
    shown: Option<(Bar, f64)>,
}

const HEIGHT: f32 = 58.0;
/// The page's own margins, so a bar ends where the cards do.
pub(super) const PAGE_MARGIN: Margin = Margin::symmetric(24, 20);
/// Between a bar and the end of a page scrolled all the way down.
const GAP: f32 = 12.0;
/// Whoever clicks right after a bar has appeared meant what was there before.
const DEAF: f64 = 0.3;

impl Bars {
    fn choose(&mut self, waiting: &[Bar], ctx: &Context) -> Option<Bar> {
        let (now, pressed) = ctx.input(|i| (i.time, i.pointer.any_down()));
        let wanted = waiting.first().copied();
        let old = self.shown.map(|(bar, _)| bar).filter(|bar| waiting.contains(bar));
        // Nothing appears under a button of the mouse that is held down.
        let bar = if pressed { old } else { wanted };
        if bar != self.shown.map(|(bar, _)| bar) {
            self.shown = bar.map(|bar| (bar, now));
        }
        bar
    }

    /// Whether clicks on it still belong to what was there before.
    fn is_deaf(&self, ctx: &Context) -> bool {
        self.shown.is_some_and(|(_, since)| ctx.input(|i| i.time) - since < DEAF)
    }
}

fn id() -> egui::Id {
    egui::Id::unique("bar")
}

/// Where a bar lies over the page now.
pub(crate) fn place(ctx: &Context) -> Option<Rect> {
    let layer = egui::LayerId::new(egui::Order::Middle, id());
    ctx.memory(|m| m.areas().visible_last_frame(&layer).then(|| m.area_rect(id())).flatten())
}

/// One line on a solid plate at the bottom of `page`: what is going on, and buttons from the
/// right end. Of a text too long for it the end is left out, and pointing at it shows it all.
fn plate<R>(ctx: &Context, page: Rect, deaf: bool, text: String, buttons: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let inside = page - PAGE_MARGIN;
    let rect = Rect::from_min_max(egui::pos2(inside.left(), inside.bottom() - HEIGHT), inside.max);
    let id = id();
    egui::Area::new(id).order(egui::Order::Middle).fixed_pos(rect.min).constrain(false).fade_in(false).show(ctx, |ui| {
        ui.painter().rect(rect, theme::PANEL_RADIUS, theme::accent_tint_bg(), Stroke::new(1.0_f32, theme::palette().emblem_border), egui::StrokeKind::Inside);
        ui.allocate_rect(rect, egui::Sense::hover());
        let row = egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(16.0, 12.0))).layout(Layout::right_to_left(Align::Center));
        let mut row = ui.new_child(row);
        let result = buttons(&mut row);
        row.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let font = egui::TextStyle::Body.resolve(ui.style());
            let short = components::shortened(ui, &text, &font, ui.available_width());
            let shown = ui.add(egui::Label::new(RichText::new(&short).color(INK)).truncate());
            if short != text {
                shown.on_hover_text(text);
            }
        });
        if deaf {
            // On top of the buttons, but no stop of the Tab key.
            ui.interact(rect, id.with("deaf"), egui::Sense::CLICK | egui::Sense::DRAG);
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(DEAF));
        }
        result
    }).inner
}

impl VerbatimApp {
    /// Draws the page in the rest of the window and, if there is something to tell, a bar over
    /// its end. The page can be scrolled that much further then, so all of it stays in reach.
    pub(super) fn show_page_and_bar(&mut self, ui: &mut egui::Ui, show_setup: bool) {
        let ctx = ui.ctx().clone();
        let mut waiting = Vec::new();
        if self.update_available.is_some() && matches!(self.update_state, UpdateState::Installing) {
            waiting.push(Bar::Installing);
        }
        if self.url_import_rx.is_some() {
            waiting.push(Bar::LinkImport);
        }
        if self.arrived > 0 && matches!(self.tab, ActiveTab::AddAudio | ActiveTab::Transcribe) {
            waiting.push(Bar::Arrived);
        }
        if self.update_available.is_some() && !waiting.contains(&Bar::Installing) {
            waiting.push(Bar::Update);
        }
        if self.crash_report.is_some() {
            waiting.push(Bar::Crashed);
        }
        let page = match self.tab {
            ActiveTab::Extension(id) => id,
            ActiveTab::KnownVoices => KNOWN_VOICES,
            _ => "",
        };
        let offer = self.extension.as_ref().and_then(|ext| ext.offer(page));
        if let Some(offer) = &offer {
            waiting.push(Bar::Offer(egui::Id::unique(offer).value()));
        }
        let before = self.bars.shown.is_some();
        let bar = self.bars.choose(&waiting, &ctx);

        let rect = CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ui, |ui| {
            let rect = ui.max_rect();
            let mut contents = |ui: &mut egui::Ui, rect: Rect| {
                // Its own name, so the page is the same one with a bar and without.
                let inside = egui::UiBuilder::new().scope_id(egui::Id::unique("page")).max_rect(rect - PAGE_MARGIN).layout(Layout::top_down(Align::Min));
                self.show_page(&mut ui.new_child(inside), show_setup);
            };
            if bar.is_none() {
                contents(ui, rect);
                return rect;
            }
            crate::focus::cover_from(ui.ctx(), rect.bottom() - f32::from(PAGE_MARGIN.bottom) - HEIGHT);
            let mut area = egui::ScrollArea::vertical().id_salt("page with a bar").auto_shrink([false, false]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
            if !before {
                area = area.vertical_scroll_offset(0.0);
            }
            area.show_following(ui, |ui| {
                let (whole, _) = ui.allocate_exact_size(rect.size() + Vec2::new(0.0, HEIGHT + GAP), egui::Sense::hover());
                contents(ui, Rect::from_min_size(whole.min, rect.size()));
            });
            rect
        }).inner;
        match bar {
            Some(Bar::LinkImport) => self.link_import_bar(&ctx, rect),
            Some(Bar::Arrived) => self.arrived_bar(&ctx, rect),
            Some(Bar::Update | Bar::Installing) => self.update_bar(&ctx, rect),
            Some(Bar::Crashed) => self.crash_bar(&ctx, rect),
            Some(Bar::Offer(_)) => if let Some(offer) = offer {
                self.offer_bar(&ctx, rect, page, offer);
            },
            None => {}
        }
    }

    fn offer_bar(&mut self, ctx: &Context, page: Rect, id: &str, offer: crate::ext::Offer) {
        let answer = plate(ctx, page, self.bars.is_deaf(ctx), offer.text, |ui| {
            let no = components::icon_button(ui, 30.0, false, "Don't offer this again", crate::paint::paint_close_x).on_hover_text(offer.no).clicked();
            let yes = ui.add(secondary_button(&offer.button).min_size(Vec2::new(124.0, 34.0))).clicked();
            (yes || no).then_some(yes)
        });
        if let Some(yes) = answer {
            self.with_extension(|ext, host| ext.answer_offer(id, yes, host));
        }
    }

    /// For tests: as if a new version was found, or none.
    #[doc(hidden)]
    pub fn headless_update(&mut self, version: Option<&str>) {
        self.update_state = UpdateState::Offered;
        self.update_available = version.map(|v| crate::update::UpdateInfo { version: v.into(), url: "https://example.com".into() });
    }

    fn link_import_bar(&mut self, ctx: &Context, page: Rect) {
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
        let text = match self.url_import.progress() {
            Some(progress) => format!("Downloading from the link… {progress}"),
            None => "Downloading from the link…".to_string(),
        };
        if plate(ctx, page, self.bars.is_deaf(ctx), text, |ui| ui.add(secondary_button("Cancel")).clicked()) {
            self.url_import.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            self.url_import_rx = None;
            self.status_line = "Canceled the import.".into();
        }
    }

    /// Asks about the recordings that came into the watched folder while the app was closed.
    /// They don't start by themselves, because an online provider may charge for them.
    fn arrived_bar(&mut self, ctx: &Context, page: Rect) {
        let text = format!("{} arrived while {} was closed", components::count(self.arrived, "new recording"), app_name());
        let answer = plate(ctx, page, self.bars.is_deaf(ctx), text, |ui| {
            let dismiss = ui.add(secondary_button("Dismiss")).on_hover_text("Leave them in the folder without a transcript").clicked();
            let transcribe = ui.add(secondary_button("Transcribe")).clicked();
            (transcribe || dismiss).then_some(transcribe)
        });
        if let Some(transcribe) = answer {
            self.worker.answer_arrived(transcribe);
            self.arrived = 0;
        }
    }

    fn crash_bar(&mut self, ctx: &Context, page: Rect) {
        let text = format!("Something in {} crashed last time. A short report about it is on this PC.", app_name());
        let answer = plate(ctx, page, self.bars.is_deaf(ctx), text, |ui| {
            let dismiss = ui.add(secondary_button("Dismiss")).on_hover_text("Keep the report, but don't ask again").clicked();
            let show = ui.add(secondary_button("Show Report")).on_hover_text("It says what stopped and where. It is never sent anywhere.").clicked();
            (show || dismiss).then_some(show)
        });
        if let Some(show) = answer {
            self.crash_report.take().into_iter().for_each(|report| crate::crash::answer(report, show));
        }
    }

    fn update_bar(&mut self, ctx: &Context, page: Rect) {
        let Some(info) = self.update_available.clone() else { return };
        let (app, version) = (app_name(), &info.version);
        let text = match &self.update_state {
            UpdateState::Offered => format!("{app} {version} is available. You have {}.", spec().version),
            UpdateState::Downloading(Some(f)) => format!("Downloading {app} {version}… {:.0}%", f * 100.0),
            UpdateState::Downloading(None) => format!("Downloading {app} {version}…"),
            UpdateState::Ready(_) => match &self.update_waits {
                Some((why, _)) => format!("Update waits: {why}"),
                None => format!("{app} {version} is ready. It installs when the current work finishes."),
            },
            UpdateState::Failed(e) => format!("Update failed: {e}"),
            UpdateState::Installing => format!("Installing {app} {version}…"),
        };
        let busy = self.busy_for_update();
        plate(ctx, page, self.bars.is_deaf(ctx), text, |ui| {
            if !matches!(self.update_state, UpdateState::Offered | UpdateState::Failed(_)) {
                return;
            }
            if ui.add(secondary_button("Not Now")).clicked() {
                self.update_available = None;
                self.update_state = UpdateState::Offered;
            }
            if let Some(feed) = spec().update_feed.filter(|_| crate::update::can_self_update()) {
                let label = if matches!(self.update_state, UpdateState::Failed(_)) { "Try Again" } else { "Update Now" };
                let what = if busy {
                    format!("Downloads now and installs when the current work finishes. {app} restarts on the new version.")
                } else {
                    format!("Downloads, installs and restarts {app} on the new version.")
                };
                if ui.add(primary_button(label).min_size(Vec2::new(108.0, 34.0))).on_hover_text(what).clicked() {
                    self.update_state = UpdateState::Downloading(None);
                    self.update_download_rx = Some(crate::update::spawn_download(feed, info.version.clone(), ctx.clone()));
                }
            } else if ui
                .add(primary_button("Open Release Page"))
                .on_hover_text(format!("This copy wasn't installed with the {app} installer, so it can't update itself."))
                .clicked()
            {
                ctx.open_url(egui::OpenUrl::new_tab(&info.url));
                self.update_available = None;
            }
        });
    }
}
