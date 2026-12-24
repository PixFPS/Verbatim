use crate::storage::{AppSettings, JobStatus, TranscriptionJobRecord};
use crate::theme::{
    self, action_button, muted, panel_frame, secondary_button, section_title, semibold,
    status_badge, BORDER, CONTROL, GREEN, GREEN_BG, INK, MUTED, accent, SURFACE_SUNKEN,
};
use crate::ui::components;
use crate::ui::later::{arrived, Later};
use crate::ui::model_picker::engine_summary;
use egui::{Align, CornerRadius, Layout, Margin, RichText, Stroke, Ui, Vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub enum AddAudioAction {
    None,
    PickFiles,
    OpenUrlImport,
    OpenProjectFile,
    OpenPath(PathBuf),
    GoToModels,
}

/// How many projects the page shows.
const RECENT: usize = 4;

/// Which of the finished projects are still where they were saved. Another thread looks, as the
/// folder can be on a drive that doesn't answer.
#[derive(Default)]
pub struct Recent {
    there: HashMap<PathBuf, bool>,
    looking: Option<Later<Vec<(PathBuf, bool)>>>,
    looked: Option<Instant>,
    /// Those the page shows since it was opened. One that turns out to be gone keeps its place.
    shown: Vec<PathBuf>,
    /// When the page was drawn last.
    drawn: u64,
}

impl Recent {
    const AGAIN: Duration = Duration::from_secs(2);

    fn look(&mut self, ui: &Ui, jobs: &[TranscriptionJobRecord]) {
        let now = ui.ctx().cumulative_pass_nr();
        let opened = now > self.drawn + 2;
        self.drawn = now;
        if opened {
            self.shown.clear();
        }
        let again = self.looking.is_none() && self.looked.is_none_or(|t| t.elapsed() > Self::AGAIN);
        if opened || again {
            let mut paths: Vec<PathBuf> = Vec::new();
            for path in finished(jobs).map(|(_, path)| path) {
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
            let look = move || {
                let mut there = 0;
                let mut seen = Vec::new();
                for path in paths {
                    let exists = path.exists();
                    seen.push((path, exists));
                    there += usize::from(exists);
                    if there == RECENT {
                        break;
                    }
                }
                seen
            };
            self.looking = Some(if opened { Later::start(look) } else { Later::look(look) });
            self.looked = Some(Instant::now());
        }
        if let Some(Ok(seen)) = arrived(&mut self.looking, ui.ctx()) {
            self.there.extend(seen);
        }
        ui.ctx().request_repaint_after(Self::AGAIN);
    }

    fn is_there(&self, path: &Path) -> bool {
        self.there.get(path).copied().unwrap_or(true)
    }
}

fn finished(jobs: &[TranscriptionJobRecord]) -> impl Iterator<Item = (&TranscriptionJobRecord, PathBuf)> {
    jobs.iter().filter(|job| job.status == JobStatus::Completed).filter_map(|job| Some((job, PathBuf::from(job.project_path.as_ref()?))))
}

pub fn show_add_audio_view(
    ui: &mut Ui,
    settings: &AppSettings,
    last_project_title: Option<&str>,
    last_project_path: Option<&PathBuf>,
    jobs: &[TranscriptionJobRecord],
    watch_problem: Option<&str>,
    opening: Option<&Path>,
    known: &mut Recent,
) -> AddAudioAction {
    let mut action = AddAudioAction::None;

    components::page_header(ui, "New Project", None, |_| {});

    // Drop Zone with dashed border, upload icon, and drag-hover highlight
    let dragging_files = !ui.ctx().input(|i| i.raw.hovered_files.is_empty());
    let dz_resp = egui::Frame::new()
        .fill(SURFACE_SUNKEN)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::symmetric(28, 34))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                let (icon_rect, _) =
                    ui.allocate_exact_size(Vec2::splat(44.0), egui::Sense::hover());
                ui.painter().rect(
                    icon_rect,
                    12.0,
                    if dragging_files {
                        theme::accent_tint_bg()
                    } else {
                        CONTROL
                    },
                    Stroke::new(
                        1.0_f32,
                        if dragging_files { accent() } else { BORDER },
                    ),
                    egui::StrokeKind::Inside,
                );
                crate::paint::paint_upload_icon(
                    ui.painter(),
                    icon_rect.center(),
                    20.0,
                    if dragging_files { accent() } else { MUTED },
                );
                ui.add_space(12.0);
                ui.label(section_title("Drop Audio or Video Files Here"));
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Supports WAV, MP3, FLAC, M4A, OGG, MP4, MKV, and multi-track OBS recordings.",
                    )
                    .size(12.5)
                    .color(theme::INK_3),
                );
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    let group_w = 136.0 + 116.0 + 122.0 + 16.0;
                    let pad = ((ui.available_width() - group_w) * 0.5).max(0.0);
                    ui.add_space(pad);
                    if ui
                        .add(
                            action_button("Import Files", true)
                                .min_size(Vec2::new(136.0, 38.0)),
                        )
                        .clicked()
                    {
                        action = AddAudioAction::PickFiles;
                    }
                    if ui
                        .add(
                            secondary_button("Import URL")
                                .min_size(Vec2::new(116.0, 38.0)),
                        )
                        .clicked()
                    {
                        action = AddAudioAction::OpenUrlImport;
                    }
                    if ui
                        .add(
                            secondary_button("Open Project")
                                .min_size(Vec2::new(122.0, 38.0)),
                        )
                        .clicked()
                    {
                        action = AddAudioAction::OpenProjectFile;
                    }
                });
            });
        })
        .response;

    // Paint crisp dashed border around the drop zone
    let dz_rect = dz_resp.rect.shrink(1.0);
    let dash_stroke = Stroke::new(
        1.5_f32,
        if dragging_files { accent() } else { theme::CONTROL_BORDER },
    );
    let p = ui.painter();
    let corners = [
        (dz_rect.left_top(), dz_rect.right_top()),
        (dz_rect.right_top(), dz_rect.right_bottom()),
        (dz_rect.right_bottom(), dz_rect.left_bottom()),
        (dz_rect.left_bottom(), dz_rect.left_top()),
    ];
    for (a, b) in corners {
        p.add(egui::Shape::dashed_line(&[a, b], dash_stroke, 7.0, 5.0));
    }

    ui.add_space(theme::SECTION_GAP);

    // The open project, then finished ones that are still on the disk.
    known.look(ui, jobs);
    let mut recent: Vec<(String, String, PathBuf)> = Vec::new();
    let stem = |path: &Path| path.file_stem().and_then(|s| s.to_str()).unwrap_or("project").to_owned();
    if let Some(path) = opening {
        let title = finished(jobs).find(|(_, p)| p == path).map(|(job, _)| job.title.clone());
        recent.push((title.unwrap_or_else(|| stem(path)), format!("Opening… · {}", stem(path)), path.to_owned()));
    } else if let (Some(title), Some(path)) = (last_project_title, last_project_path) {
        recent.push((title.to_string(), format!("Open · {}", stem(path)), path.clone()));
    }
    for (job, path) in finished(jobs) {
        if recent.len() >= RECENT {
            break;
        }
        if recent.iter().any(|(.., p)| *p == path) || !(known.is_there(&path) || known.shown.contains(&path)) {
            continue;
        }
        let when = job.created_at.with_timezone(&chrono::Local).format("%d %b · %H:%M").to_string();
        recent.push((job.title.clone(), when, path));
    }
    known.shown = recent.iter().map(|(.., path)| path.clone()).collect();

    // Two cards of the same height on one grid: Recent Projects and Active Engine.
    let rows = recent.len().max(1) as f32;
    let body_h = rows * CARD_ROW_H + (rows - 1.0) * CARD_ROW_GAP;
    let col_w = ((ui.available_width() - 16.0) * 0.5).max(260.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        home_card(ui, col_w, body_h, "Recent Projects", |_| {}, |ui| {
            if recent.is_empty() {
                card_row(ui, |ui| { ui.label(muted("None yet. Import a file or start recording.")); }, |_| {});
            }
            for (idx, (title, meta, path)) in recent.iter().enumerate() {
                if idx > 0 {
                    let (gap, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), CARD_ROW_GAP), egui::Sense::hover());
                    ui.painter().hline(gap.x_range(), gap.center().y, Stroke::new(1.0_f32, theme::HAIRLINE));
                }
                let is_opening = opening == Some(path.as_path());
                let is_open = last_project_path == Some(path);
                let label = if idx == 0 && (is_opening || is_open) { "Open in Review" } else { "Open" };
                let gone = !is_open && !known.is_there(path);
                let meta = if gone { "Moved or deleted" } else { meta };
                card_row(
                    ui,
                    |ui| {
                        ui.add(egui::Label::new(semibold(title).size(14.0).color(INK)).truncate());
                        ui.add(egui::Label::new(RichText::new(meta).size(12.0).color(theme::INK_3)).truncate())
                            .on_hover_text(path.to_string_lossy());
                    },
                    |ui| components::own(ui, ("recent project", path), |ui| {
                        if ui.add_enabled(!is_opening && !gone, secondary_button(label).min_size(Vec2::new(0.0, 32.0))).clicked() {
                            action = AddAudioAction::OpenPath(path.clone());
                        }
                    }),
                );
            }
        });

        let (model_display, hw, on_gpu) = engine_summary(settings);
        let folder_watch = |ui: &mut Ui| {
            if let (true, Some(problem)) = (settings.folder_watch.enabled, watch_problem) {
                ui.scope(|ui| status_badge(ui, "Watched Folder Missing", theme::YELLOW, theme::YELLOW_BG)).response.on_hover_text(problem);
            } else if settings.folder_watch.enabled {
                status_badge(ui, "Folder Watch On", GREEN, GREEN_BG);
            }
        };
        home_card(ui, col_w, body_h, "Active Engine", folder_watch, |ui| {
            card_row(
                ui,
                |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let (dot, _) = ui.allocate_exact_size(Vec2::new(8.0, 17.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 3.5, if on_gpu { GREEN } else { accent() });
                        ui.add(egui::Label::new(semibold(&model_display).size(14.0).color(INK)).truncate());
                    });
                    ui.add(egui::Label::new(RichText::new(hw).size(12.0).color(theme::INK_3)).truncate());
                },
                |ui| {
                    if ui.add(secondary_button("Change Model").min_size(Vec2::new(0.0, 32.0))).clicked() {
                        action = AddAudioAction::GoToModels;
                    }
                },
            );
        });
    });

    action
}

const CARD_ROW_H: f32 = 40.0;
const CARD_ROW_GAP: f32 = 17.0;

/// A titled panel whose header and body heights don't depend on what is in them,
/// so cards side by side line up.
fn home_card(ui: &mut Ui, width: f32, body_h: f32, title: &str, badge: impl FnOnce(&mut Ui), body: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
        panel_frame().inner_margin(Margin::symmetric(18, 13)).show(ui, |ui| {
            let w = width - 38.0;
            ui.set_width(w);
            ui.spacing_mut().item_spacing.y = 0.0;
            // Tall enough for a status badge.
            ui.allocate_ui_with_layout(Vec2::new(w, 24.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_min_size(Vec2::new(w, 24.0));
                ui.label(RichText::new(title).size(12.0).color(MUTED));
                ui.with_layout(Layout::right_to_left(Align::Center), badge);
            });
            ui.add_space(9.0);
            ui.allocate_ui_with_layout(Vec2::new(w, body_h), Layout::top_down(Align::Min), |ui| {
                ui.set_min_height(body_h);
                body(ui);
            });
        });
    });
}

/// Two lines of text at the left and a button centered on them at the right.
fn card_row(ui: &mut Ui, text: impl FnOnce(&mut Ui), control: impl FnOnce(&mut Ui)) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), CARD_ROW_H), egui::Sense::hover());
    let mut right = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(Layout::right_to_left(Align::Center)));
    control(&mut right);
    let used = right.min_rect().width();
    let left = egui::Rect::from_min_max(rect.min, egui::pos2(rect.right() - used - 16.0, rect.bottom()));
    let mut left = ui.new_child(egui::UiBuilder::new().max_rect(left).layout(Layout::top_down(Align::Min)));
    left.spacing_mut().item_spacing.y = 3.0;
    // `horizontal` would otherwise make a line as tall as a button.
    left.spacing_mut().interact_size.y = 0.0;
    left.add_space(2.0);
    text(&mut left);
}

#[test]
fn engine_card_describes_cloud_and_local_engines() {
    use crate::models::AsrBackend;
    let mut s = AppSettings::default();
    s.default_backend = AsrBackend::OpenAiApi;
    s.use_gpu = false;
    s.api_profiles.clear();
    assert_eq!(
        engine_summary(&s),
        ("API model".into(), "Cloud transcription".into(), false)
    );
    s.api_profiles.push(crate::storage::ApiProfile {
        name: "Work".into(),
        base_url: "https://example.invalid/v1".into(),
        api_key: String::new(),
        model: "whisper-1".into(),
    });
    s.active_api_profile = 0;
    assert_eq!(engine_summary(&s).0, "whisper-1");
    assert_eq!(engine_summary(&s).1, "Cloud transcription · Work");
    s.default_backend = AsrBackend::WhisperCpp;
    s.cpu_threads = 6;
    assert_eq!(engine_summary(&s).1, "6 CPU Threads");
    s.use_gpu = true;
    assert_eq!(engine_summary(&s).2, cfg!(feature = "vulkan"));
}

#[test]
fn a_badge_does_not_make_a_home_card_taller() {
    let ctx = egui::Context::default();
    theme::install_fonts_and_theme(&ctx);
    let mut heights = Vec::new();
    // Fonts load on the first pass.
    for _ in 0..2 {
        heights.clear();
        let output = ctx.run_ui(Default::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                for on in [false, true] {
                    let card = ui.scope(|ui| {
                        let badge = |ui: &mut Ui| if on { status_badge(ui, "Folder Watch On", GREEN, GREEN_BG) };
                        home_card(ui, 400.0, CARD_ROW_H, "Active Engine", badge, |_| {});
                    });
                    heights.push(card.response.rect.height());
                }
            });
        });
        output.drop_without_applying_deltas();
    }
    assert_eq!(heights[0], heights[1]);
}
