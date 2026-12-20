use crate::audio::recorder::LiveRecorder;
use crate::models::download::DownloadProgress;
use crate::models::{catalog, is_model_installed, AsrBackend};
use crate::storage::AppSettings;
use crate::theme::{
    self, action_button, muted, panel_frame, secondary_button, section_title, semibold,
    status_badge, ACTIVE_STROKE, BORDER, CONTROL, GREEN, GREEN_BG, INK, MUTED, PANEL, PURPLE,
    SURFACE_SUNKEN, WARN_BORDER, YELLOW, YELLOW_BG,
};
use crate::ui::recorder_view::{RecorderAction, RecorderViewState};
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, RichText, Stroke, Ui, Vec2,
};
use std::collections::HashMap;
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
    QuickDownloadModel(String),
    GoToModels,
    Recorder(RecorderAction),
}

#[allow(clippy::too_many_arguments)]
pub fn show_add_audio_view(
    ui: &mut Ui,
    mode: &mut AddAudioMode,
    settings: &AppSettings,
    active_downloads: &HashMap<String, DownloadProgress>,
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

    // First-run model readiness banner: only purple button on screen while shown!
    let has_any_local_asr = catalog()
        .iter()
        .filter(|m| m.backend.is_some())
        .any(is_model_installed);
    let show_setup_banner = settings.default_backend != AsrBackend::OpenAiApi && !has_any_local_asr;

    if show_setup_banner {
        let q5_dl = active_downloads.get("whisper-large-v3-turbo-q5");
        egui::Frame::new()
            .fill(Color32::from_rgb(0x23, 0x1d, 0x12))
            .stroke(Stroke::new(1.0_f32, WARN_BORDER))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    status_badge(ui, "Setup", YELLOW, YELLOW_BG);
                    ui.add_space(4.0);
                    if let Some(prog) = q5_dl {
                        let frac = prog
                            .bytes_total
                            .map(|t| prog.bytes_done as f32 / t.max(1) as f32)
                            .unwrap_or(0.0);
                        ui.label(
                            RichText::new(format!(
                                "Downloading Whisper Large v3 Turbo (Q5_0) · {:.0}% · {:.1} MB/s",
                                frac * 100.0,
                                prog.speed_mb_s
                            ))
                            .size(13.0)
                            .color(INK),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add(
                                egui::ProgressBar::new(frac)
                                    .desired_width(180.0)
                                    .desired_height(6.0)
                                    .fill(PURPLE),
                            );
                        });
                    } else {
                        ui.label(
                            RichText::new(
                                "No local transcription model is installed yet. Download the recommended Whisper Large v3 Turbo (Q5_0, 574 MB) to start.",
                            )
                            .size(13.0)
                            .color(INK),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(secondary_button("All Models").min_size(Vec2::new(0.0, 34.0)))
                                .clicked()
                            {
                                action = AddAudioAction::GoToModels;
                            }
                            if ui
                                .add(
                                    action_button("Download Turbo Q5", true)
                                        .min_size(Vec2::new(0.0, 34.0)),
                                )
                                .clicked()
                            {
                                action = AddAudioAction::QuickDownloadModel(
                                    "whisper-large-v3-turbo-q5".to_string(),
                                );
                            }
                        });
                    }
                });
            });
        ui.add_space(14.0);
    }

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
                                    action_button("Import Files", !show_setup_banner)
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
                let model_display = crate::models::find_spec(&settings.default_model_id)
                    .map(|s| s.name.to_string())
                    .unwrap_or_else(|| settings.default_model_id.clone());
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
                                            let dot_col = if cfg!(feature = "vulkan") && settings.use_gpu {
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
                                            let hw = if cfg!(feature = "vulkan") && settings.use_gpu
                                            {
                                                "Whisper.cpp · Vulkan GPU Active".to_string()
                                            } else {
                                                format!(
                                                    "Whisper.cpp · {} CPU Threads",
                                                    settings.cpu_threads
                                                )
                                            };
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
