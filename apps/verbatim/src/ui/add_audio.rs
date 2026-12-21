use crate::audio::recorder::LiveRecorder;
use crate::models::AsrBackend;
use crate::storage::AppSettings;
use crate::theme::{
    self, action_button, muted, panel_frame, secondary_button, section_title, semibold,
    ACTIVE_STROKE, BORDER, CONTROL, GREEN, INK, MUTED, PANEL, PURPLE,
    SURFACE_SUNKEN,
};
use crate::ui::recorder_view::{RecorderAction, RecorderViewState};
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, RichText, Stroke, Ui, Vec2,
};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddAudioMode {
    ImportFiles,
    Record,
}

pub enum AddAudioAction {
    None,
    PickFiles,
    OpenUrlImport,
    OpenProjectFile,
    OpenPath(PathBuf),
    GoToModels,
    Recorder(RecorderAction),
}

#[allow(clippy::too_many_arguments)]
pub fn show_add_audio_view(
    ui: &mut Ui,
    mode: &mut AddAudioMode,
    settings: &AppSettings,
    last_project_title: Option<&str>,
    last_project_path: Option<&PathBuf>,
    recorder_view: &mut RecorderViewState,
    recorder: &mut LiveRecorder,
) -> AddAudioAction {
    let mut action = AddAudioAction::None;

    // Page header matching Export's rhythm: 24px Title left, Files | Record switch right
    ui.horizontal(|ui| {
        ui.label(theme::page_title("Add Audio"));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            egui::Frame::new()
                .fill(PANEL)
                .stroke(Stroke::new(1.0_f32, BORDER))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(3))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for (m, label) in [
                            (AddAudioMode::ImportFiles, "Files"),
                            (AddAudioMode::Record, "Record"),
                        ] {
                            let active = *mode == m;
                            let btn = egui::Button::new(
                                RichText::new(label)
                                    .font(FontId::new(
                                        13.0,
                                        FontFamily::Name(theme::SEMIBOLD_FONT.into()),
                                    ))
                                    .color(if active { PURPLE } else { MUTED }),
                            )
                            .fill(if active {
                                theme::ACCENT_TINT_BG
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(if active {
                                Stroke::new(1.0_f32, ACTIVE_STROKE)
                            } else {
                                Stroke::NONE
                            })
                            .corner_radius(CornerRadius::same(7))
                            .min_size(Vec2::new(88.0, 28.0));
                            if ui.add(btn).clicked() {
                                *mode = m;
                            }
                        }
                    });
                });
        });
    });

    ui.add_space(16.0);

    match *mode {
        AddAudioMode::ImportFiles => {
            // Commercial-grade Drop Zone with dashed border, upload icon, and drag-hover highlight
            let dragging_files = !ui.ctx().input(|i| i.raw.hovered_files.is_empty());
            let dz_resp = egui::Frame::new()
                .fill(SURFACE_SUNKEN)
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(14))
                .inner_margin(Margin::symmetric(28, 46))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        let (icon_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(44.0), egui::Sense::hover());
                        ui.painter().rect(
                            icon_rect,
                            12.0,
                            if dragging_files {
                                theme::ACCENT_TINT_BG
                            } else {
                                CONTROL
                            },
                            Stroke::new(
                                1.0_f32,
                                if dragging_files { PURPLE } else { BORDER },
                            ),
                            egui::StrokeKind::Inside,
                        );
                        crate::paint::paint_upload_icon(
                            ui.painter(),
                            icon_rect.center(),
                            20.0,
                            if dragging_files { PURPLE } else { MUTED },
                        );
                        ui.add_space(14.0);
                        ui.label(section_title("Drop Audio or Video Files Here"));
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Supports WAV, MP3, FLAC, M4A, OGG, MP4, MKV, and multi-track OBS recordings.",
                            )
                            .size(12.5)
                            .color(theme::INK_3),
                        );
                        ui.add_space(22.0);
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
                if dragging_files { PURPLE } else { theme::CONTROL_BORDER },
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

            ui.add_space(16.0);

            // Balanced 2-column bottom row: Recent Project (left) + Active Engine (right)
            // Identical vertical rhythm so titles and buttons align pixel-for-pixel!
            let avail_w = ui.available_width();
            let col_w = ((avail_w - 16.0) * 0.5).max(260.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;

                // Left: Recent Project
                ui.allocate_ui_with_layout(
                    Vec2::new(col_w, 114.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        panel_frame()
                            .inner_margin(Margin::symmetric(18, 16))
                            .show(ui, |ui| {
                                ui.set_width(col_w - 38.0);
                                ui.set_min_height(80.0);
                                ui.set_max_height(80.0);
                                ui.label(RichText::new("Recent Project").size(12.0).color(MUTED));
                                ui.add_space(8.0);
                                if let (Some(title), Some(path)) =
                                    (last_project_title, last_project_path)
                                {
                                    let stem = path
                                        .file_stem()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("project");
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(col_w - 38.0, 44.0),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.vertical(|ui| {
                                                ui.label(semibold(title).size(14.5).color(INK));
                                                ui.label(
                                                    RichText::new(format!("Local project · {stem}"))
                                                        .size(12.5)
                                                        .color(theme::INK_3),
                                                )
                                                .on_hover_text(path.to_string_lossy());
                                            });
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if ui
                                                        .add(
                                                            secondary_button("Open in Review")
                                                                .min_size(Vec2::new(124.0, 34.0)),
                                                        )
                                                        .clicked()
                                                    {
                                                        action =
                                                            AddAudioAction::OpenPath(path.clone());
                                                    }
                                                },
                                            );
                                        },
                                    );
                                } else {
                                    ui.label(muted(
                                        "No recent project yet. Import a file or start recording.",
                                    ));
                                }
                            });
                    },
                );

                // Right: Active Engine
                let (model_display, hw, on_gpu) = engine_summary(settings);
                ui.allocate_ui_with_layout(
                    Vec2::new(col_w, 114.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        panel_frame()
                            .inner_margin(Margin::symmetric(18, 16))
                            .show(ui, |ui| {
                                ui.set_width(col_w - 38.0);
                                ui.set_min_height(80.0);
                                ui.set_max_height(80.0);
                                ui.label(RichText::new("Active Engine").size(12.0).color(MUTED));
                                ui.add_space(8.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(col_w - 38.0, 44.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.vertical(|ui| {
                                            let dot_col = if on_gpu {
                                                GREEN
                                            } else {
                                                PURPLE
                                            };
                                            let mut job = egui::text::LayoutJob::default();
                                            job.append(
                                                "●  ",
                                                0.0,
                                                egui::TextFormat {
                                                    font_id: FontId::proportional(11.0),
                                                    color: dot_col,
                                                    valign: Align::Center,
                                                    ..Default::default()
                                                },
                                            );
                                            job.append(
                                                &model_display,
                                                0.0,
                                                egui::TextFormat {
                                                    font_id: FontId::new(
                                                        14.5,
                                                        FontFamily::Name(theme::SEMIBOLD_FONT.into()),
                                                    ),
                                                    color: INK,
                                                    ..Default::default()
                                                },
                                            );
                                            ui.label(job);
                                            ui.label(
                                                RichText::new(hw).size(12.5).color(theme::INK_3),
                                            );
                                        });
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if ui
                                                    .add(
                                                        secondary_button("Change Model")
                                                            .min_size(Vec2::new(116.0, 34.0)),
                                                    )
                                                    .clicked()
                                                {
                                                    action = AddAudioAction::GoToModels;
                                                }
                                            },
                                        );
                                    },
                                );
                            });
                    },
                );
            });
            ui.add_space(12.0);

        }
        AddAudioMode::Record => {
            if settings.default_backend == AsrBackend::OpenAiApi {
                ui.label(semibold("API mode sends live preview and recorded audio to the active API profile."));
            }
            panel_frame().show(ui, |ui| {
                let rec_act = recorder_view.show_embedded(ui, recorder);
                if !matches!(rec_act, RecorderAction::None) {
                    action = AddAudioAction::Recorder(rec_act);
                }
            });
        }
    }

    action
}

/// Model name, hardware line and whether it runs on the GPU, for the engine card.
fn engine_summary(settings: &AppSettings) -> (String, String, bool) {
    if settings.default_backend == AsrBackend::OpenAiApi {
        let profile = settings.api_profiles.get(settings.active_api_profile);
        let model = profile
            .map(|p| p.model.trim())
            .filter(|m| !m.is_empty())
            .unwrap_or("API model")
            .to_string();
        let name = profile.map(|p| p.name.trim()).filter(|n| !n.is_empty());
        let hw = match name {
            Some(n) => format!("Cloud transcription · {n}"),
            None => "Cloud transcription".to_string(),
        };
        return (model, hw, false);
    }
    let model = crate::models::find_spec(&settings.default_model_id)
        .map(|s| s.name.to_string())
        .unwrap_or_else(|| settings.default_model_id.clone());
    let gpu = match settings.default_backend {
        AsrBackend::WhisperCpp => cfg!(feature = "vulkan").then_some("Whisper.cpp · Vulkan enabled"),
        _ => Some("ONNX · DirectML enabled"),
    }
    .filter(|_| settings.use_gpu);
    match gpu {
        Some(label) => (model, label.to_string(), true),
        None => (model, format!("{} CPU Threads", settings.cpu_threads), false),
    }
}

#[test]
fn engine_card_describes_cloud_and_local_engines() {
    let mut s = AppSettings::default();
    s.default_backend = AsrBackend::OpenAiApi;
    s.use_gpu = false;
    s.api_profiles.clear();
    assert_eq!(engine_summary(&s), ("API model".into(), "Cloud transcription".into(), false));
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

fn short_parent_and_file(path: &std::path::Path) -> String {
    let file = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("project");
    let parent = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str());
    match parent {
        Some(dir) => format!("{dir}\\{file}"),
        None => file.to_string(),
    }
}
