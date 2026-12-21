use crate::models::download::DownloadProgress;
use crate::models::{
    catalog, delete_model, is_model_installed, list_custom_ggml_models, models_dir,
    AsrBackend, ModelCategory, RECOMMENDED_ASR_ID,
};
use crate::storage::AppSettings;
use crate::theme::{
    action_button, danger_button, muted, panel_frame, secondary_button, section_title, semibold,
    status_badge, ACCENT_TINT_BG, BORDER, CONTROL, CYAN, CYAN_BG, GREEN, GREEN_BG, INK, MUTED,
    PURPLE, SURFACE_SUNKEN, WARN_BORDER, YELLOW, YELLOW_BG,
};
use egui::{Align, CornerRadius, Layout, Margin, RichText, ScrollArea, Stroke, Ui, Vec2};
use std::collections::HashMap;

pub enum ModelsAction {
    None,
    ChooseModel(&'static str),
    Download(String),
    CancelDownload(String),
    ImportCustomGgml,
    SetDefaultModel { backend: AsrBackend, model_id: String },
    StatusMessage(String),
}

pub fn show_models_view(
    ui: &mut Ui,
    settings: &AppSettings,
    active_downloads: &HashMap<String, DownloadProgress>,
    setting_up: bool,
) -> ModelsAction {
    let mut action = ModelsAction::None;

    let all_models = catalog();
    let any_local_asr_installed = !crate::models::installed_models().is_empty();

    // Page header matching Add Audio & Export: 24px Title + calm GPU dot + utility buttons (no outer card!)
    ui.horizontal(|ui| {
        ui.label(crate::theme::page_title("Models"));
        ui.add_space(12.0);
        let gpu_active = settings.use_gpu && cfg!(feature = "vulkan");
        let gpu_label = if cfg!(feature = "vulkan") {
            if settings.use_gpu {
                "GPU enabled"
            } else {
                "CPU Mode"
            }
        } else {
            "CPU Mode"
        };
        let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
        ui.painter().circle_filled(
            dot_r.center(),
            3.5,
            if gpu_active { GREEN } else { MUTED },
        );
        ui.label(
            RichText::new(gpu_label)
                .size(12.5)
                .color(if gpu_active { GREEN } else { MUTED }),
        );

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.add(secondary_button("Import Custom GGML (.bin)")).clicked() {
                action = ModelsAction::ImportCustomGgml;
            }
            if ui
                .add(secondary_button("Open Models Folder"))
                .on_hover_text(models_dir().to_string_lossy())
                .clicked()
            {
                let _ = std::process::Command::new("explorer")
                    .arg(models_dir())
                    .spawn();
            }
        });
    });

    ui.add_space(4.0);
    let first_setup = !any_local_asr_installed && settings.default_backend != AsrBackend::OpenAiApi;
    if first_setup {
        ui.label(muted(
            "Choose a transcription model to start setup. Speaker identification and Silero VAD are included. FFmpeg is optional.",
        ));
    } else {
        ui.label(muted(
            "Whisper uses Vulkan. ONNX models use DirectML on Windows when enabled, with CPU fallback. FFmpeg reads audio formats the built-in decoder can't.",
        ));
    }
    ui.add_space(14.0);

    let categories = [
        (ModelCategory::MediaTools, "Video Support"),
        (ModelCategory::WhisperGgml, "Whisper · 99 Languages"),
        (ModelCategory::OnnxAsr, "ONNX ASR · English"),
        (ModelCategory::Diarization, "Speaker Identification"),
        (ModelCategory::Vad, "Voice Activity Detection"),
    ];

    ScrollArea::vertical()
        .id_salt("models_catalog_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (cat, cat_title) in categories {
                let mut group: Vec<_> = all_models.iter().filter(|m| m.category == cat).collect();
                // Always surface installed & active models FIRST, then Recommended, then catalog order!
                group.sort_by_key(|m| {
                    let is_def = settings.default_model_id == m.id;
                    let inst = is_model_installed(m);
                    let rec = m.id == RECOMMENDED_ASR_ID;
                    (
                        if is_def && inst {
                            0u8
                        } else if inst {
                            1u8
                        } else if rec {
                            2u8
                        } else {
                            3u8
                        },
                    )
                });
                let installed_cnt = group.iter().filter(|m| is_model_installed(m)).count();

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(semibold(cat_title).color(INK).size(15.0));
                    ui.label(muted(format!(
                        "· {} of {} installed",
                        installed_cnt,
                        group.len()
                    )));
                });
                ui.add_space(6.0);

                for spec in group {
                    let installed = is_model_installed(spec);
                    let is_default = settings.default_model_id == spec.id;
                    let is_recommended = spec.id == RECOMMENDED_ASR_ID;
                    let dl_prog = active_downloads.get(spec.id);

                    let border_col = if is_default && installed {
                        PURPLE
                    } else if is_default && !installed {
                        WARN_BORDER
                    } else {
                        BORDER
                    };

                    egui::Frame::new()
                        .fill(crate::theme::PANEL)
                            .stroke(Stroke::new(1.0_f32, border_col))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(semibold(spec.name).color(INK));
                                            ui.label(
                                                RichText::new(format_size(spec.size_mb))
                                                    .monospace()
                                                    .size(12.5)
                                                    .color(MUTED),
                                            );
                                            if is_recommended {
                                                status_badge(
                                                    ui,
                                                    "Recommended",
                                                    PURPLE,
                                                    ACCENT_TINT_BG,
                                                );
                                            }
                                            if spec.category == ModelCategory::WhisperGgml
                                                && spec.languages == "English"
                                            {
                                                status_badge(ui, "English Only", CYAN, CYAN_BG);
                                            }
                                            if is_default && installed {
                                                status_badge(ui, "Default", GREEN, GREEN_BG);
                                            } else if is_default && !installed {
                                                status_badge(
                                                    ui,
                                                    "Selected · Not Installed",
                                                    YELLOW,
                                                    YELLOW_BG,
                                                );
                                            }
                                        });
                                        ui.add_space(2.0);
                                        ui.label(muted(spec.description));
                                    });

                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if let Some(prog) = dl_prog {
                                            if ui
                                                .add(
                                                    danger_button("Cancel")
                                                        .min_size(Vec2::new(76.0, 32.0)),
                                                )
                                                .clicked()
                                            {
                                                action =
                                                    ModelsAction::CancelDownload(spec.id.to_string());
                                            }
                                            let frac = prog
                                                .bytes_total
                                                .map(|t| prog.bytes_done as f32 / t.max(1) as f32)
                                                .unwrap_or(0.0);
                                            ui.vertical(|ui| {
                                                ui.add(
                                                    egui::ProgressBar::new(frac)
                                                        .desired_width(140.0)
                                                        .desired_height(6.0)
                                                        .fill(PURPLE),
                                                );
                                                ui.label(muted(format!(
                                                    "{:.0}% · {:.1} MB/s ({}/{})",
                                                    frac * 100.0,
                                                    prog.speed_mb_s,
                                                    prog.file_index,
                                                    prog.file_count
                                                )));
                                            });
                                        } else if installed && spec.is_required() {
                                            status_badge(ui, "Installed", GREEN, GREEN_BG);
                                        } else if setting_up && (spec.backend.is_some() || spec.is_required()) {
                                            ui.label(muted("Setup in progress"));
                                        } else if installed {
                                            // Models are large downloads; deleting takes a second click.
                                            let confirm_id = egui::Id::new(("confirm_model_delete", spec.id));
                                            let confirming = ui.data(|d| d.get_temp::<bool>(confirm_id).unwrap_or(false));
                                            if confirming {
                                                if ui
                                                    .add(danger_button("Confirm Delete").min_size(Vec2::new(0.0, 32.0)))
                                                    .on_hover_text(format!("Delete {} ({}) from this PC", spec.name, format_size(spec.size_mb)))
                                                    .clicked()
                                                {
                                                    ui.data_mut(|d| d.remove::<bool>(confirm_id));
                                                    action = ModelsAction::StatusMessage(match delete_model(spec) {
                                                        Ok(()) => format!("Removed local files for {}", spec.name),
                                                        Err(e) => format!("{e}"),
                                                    });
                                                }
                                                if ui.add(secondary_button("Keep").min_size(Vec2::new(0.0, 32.0))).clicked() {
                                                    ui.data_mut(|d| d.remove::<bool>(confirm_id));
                                                }
                                            } else {
                                                let del_btn = egui::Button::new(
                                                    RichText::new("Delete").size(13.0).color(MUTED),
                                                )
                                                .fill(egui::Color32::TRANSPARENT)
                                                .stroke(Stroke::NONE)
                                                .min_size(Vec2::new(62.0, 32.0));
                                                if ui
                                                    .add(del_btn)
                                                    .on_hover_text("Delete local model files")
                                                    .clicked()
                                                {
                                                    ui.data_mut(|d| d.insert_temp(confirm_id, true));
                                                }
                                            }
                                            if let Some(backend) = spec.backend {
                                                if !is_default
                                                    && ui
                                                        .add(
                                                            secondary_button("Set Default")
                                                                .min_size(Vec2::new(98.0, 32.0)),
                                                        )
                                                        .clicked()
                                                {
                                                    action = ModelsAction::SetDefaultModel {
                                                        backend,
                                                        model_id: spec.id.to_string(),
                                                    };
                                                }
                                            }
                                            if !is_default {
                                                status_badge(ui, "Installed", GREEN, GREEN_BG);
                                            }
                                        } else {
                                            // ONLY one purple button on the entire Models page: Recommended when no ASR model is installed!
                                            let use_primary =
                                                is_recommended && !any_local_asr_installed;
                                            let choose = spec.backend.is_some() && first_setup;
                                            if ui
                                                .add(
                                                    action_button(if choose { "Choose" } else { "Download" }, use_primary)
                                                        .min_size(Vec2::new(98.0, 32.0)),
                                                )
                                                .clicked()
                                            {
                                                action = if choose {
                                                    ModelsAction::ChooseModel(spec.id)
                                                } else {
                                                    ModelsAction::Download(spec.id.to_string())
                                                };
                                            }
                                        }
                                    });
                                });
                            });
                        ui.add_space(6.0);
                    }
                }

                let customs = list_custom_ggml_models();
                if !customs.is_empty() {
                    ui.add_space(8.0);
                    ui.label(semibold("Custom GGML Models").color(INK).size(15.0));
                    ui.add_space(6.0);
                    for (name, path) in customs {
                        let model_id = format!("custom:{name}");
                        let is_def = settings.default_model_id == model_id;
                        egui::Frame::new()
                            .fill(SURFACE_SUNKEN)
                            .stroke(Stroke::new(1.0_f32, if is_def { PURPLE } else { BORDER }))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(semibold(&name).color(INK));
                                    ui.label(muted(path.to_string_lossy().to_string()));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if !is_def
                                            && ui.add(secondary_button("Set Default")).clicked()
                                        {
                                            action = ModelsAction::SetDefaultModel {
                                                backend: AsrBackend::WhisperCpp,
                                                model_id,
                                            };
                                        }
                                    });
                                });
                            });
                        ui.add_space(6.0);
                    }
                }
            });

    action
}

fn format_size(mb: u64) -> String {
    if mb >= 1024 {
        format!("{:.1} GB", mb as f64 / 1024.0)
    } else {
        format!("{mb} MB")
    }
}
