use crate::audio::find_ffmpeg;
use crate::engines::{language_label, LANGUAGES};
use crate::models::{catalog, AsrBackend};
use crate::storage::{ApiProfile, AppSettings};
use crate::theme::{
    muted, panel_frame, primary_button, secondary_button, section_title, semibold, status_badge,
    BORDER, GREEN, GREEN_BG, PURPLE, YELLOW, YELLOW_BG,
};
use egui::{Color32, CornerRadius, Margin, ScrollArea, Stroke, TextEdit, Ui, Vec2};

pub fn show_settings_view(ui: &mut Ui, settings: &mut AppSettings) -> bool {
    let mut changed = false;

    ui.add_space(6.0);
    ui.label(section_title("Settings"));
    ui.add_space(4.0);
    ui.label(muted(
        "Configure default engines, hardware acceleration, OpenAI-compatible APIs, and automatic folder watching. Changes save automatically.",
    ));
    ui.add_space(12.0);

    ScrollArea::vertical()
        .id_salt("settings_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
                // 1. General & Compute Settings
                section_card(ui, "Compute", |ui| {
                    egui::Grid::new("settings_general_grid")
                        .num_columns(2)
                        .spacing([18.0, 10.0])
                        .show(ui, |ui| {
                            ui.label(semibold("Default Backend"));
                            egui::ComboBox::from_id_salt("set_backend")
                                .width(270.0)
                                .selected_text(settings.default_backend.label())
                                .show_ui(ui, |ui| {
                                    for &b in AsrBackend::ALL {
                                        if ui
                                            .selectable_value(
                                                &mut settings.default_backend,
                                                b,
                                                b.label(),
                                            )
                                            .changed()
                                        {
                                            // Switch default model_id to first matching model
                                            if let Some(first) = catalog()
                                                .into_iter()
                                                .find(|m| m.backend == Some(b))
                                            {
                                                settings.default_model_id = first.id.to_string();
                                            }
                                            changed = true;
                                        }
                                    }
                                });
                            ui.end_row();

                            if settings.default_backend != AsrBackend::OpenAiApi {
                                ui.label(semibold("Default Local Model"));
                                let matching: Vec<_> = catalog()
                                    .into_iter()
                                    .filter(|m| m.backend == Some(settings.default_backend))
                                    .collect();
                                let cur_name = matching
                                    .iter()
                                    .find(|m| m.id == settings.default_model_id)
                                    .map(|m| m.name)
                                    .unwrap_or(&settings.default_model_id);
                                egui::ComboBox::from_id_salt("set_model")
                                    .width(270.0)
                                    .selected_text(cur_name)
                                    .show_ui(ui, |ui| {
                                        for m in &matching {
                                            if ui
                                                .selectable_value(
                                                    &mut settings.default_model_id,
                                                    m.id.to_string(),
                                                    m.name,
                                                )
                                                .changed()
                                            {
                                                changed = true;
                                            }
                                        }
                                    });
                                ui.end_row();
                            }

                            ui.label(semibold("Default Language"));
                            egui::ComboBox::from_id_salt("set_lang")
                                .width(220.0)
                                .selected_text(language_label(&settings.default_language))
                                .show_ui(ui, |ui| {
                                    for &(code, lbl) in LANGUAGES {
                                        if ui
                                            .selectable_value(
                                                &mut settings.default_language,
                                                code.to_string(),
                                                lbl,
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label(semibold("Default Mic Speaker Name"));
                            if ui
                                .add_sized(
                                    [240.0, 32.0],
                                    TextEdit::singleline(&mut settings.default_mic_name)
                                        .hint_text("e.g. Me")
                                        .margin(Margin::symmetric(8, 6)),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label(semibold("Default Initial Prompt"));
                            if ui
                                .add_sized(
                                    [360.0, 32.0],
                                    TextEdit::singleline(&mut settings.default_initial_prompt)
                                        .hint_text("Optional glossary, names, or callouts...")
                                        .margin(Margin::symmetric(8, 6)),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label(semibold("GPU Acceleration"));
                            if ui
                                .checkbox(
                                    &mut settings.use_gpu,
                                    "Use Vulkan GPU for Whisper inference (recommended)",
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label(semibold("CPU Threads"));
                            if ui
                                .add(egui::Slider::new(&mut settings.cpu_threads, 1..=24))
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label(semibold("Processing Defaults"));
                            ui.horizontal(|ui| {
                                if ui
                                    .checkbox(&mut settings.use_vad_by_default, "Enable VAD")
                                    .changed()
                                {
                                    changed = true;
                                }
                                if ui
                                    .checkbox(
                                        &mut settings.diarize_by_default,
                                        "Identify Speakers by Default",
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                if ui
                                    .checkbox(&mut settings.word_timestamps, "Word Timestamps")
                                    .changed()
                                {
                                    changed = true;
                                }
                            });
                            ui.end_row();

                            ui.label(semibold("Updates"));
                            if ui
                                .checkbox(
                                    &mut settings.check_for_updates,
                                    "Check GitHub for a new version when Verbatim starts",
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();
                        });
                });

                ui.add_space(12.0);

                // 2. Cloud & Remote OpenAI-Compatible APIs
                section_card(ui, "Cloud API Profiles", |ui| {
                    ui.label("API keys last for this session only. Changing a base URL clears its key.");
                    ui.horizontal(|ui| {
                        ui.label(semibold("Active Profile"));
                        let active_name = settings
                            .api_profiles
                            .get(settings.active_api_profile)
                            .map(|p| p.name.as_str())
                            .unwrap_or("None");
                        egui::ComboBox::from_id_salt("set_api_profile")
                            .width(240.0)
                            .selected_text(active_name)
                            .show_ui(ui, |ui| {
                                for (i, p) in settings.api_profiles.iter().enumerate() {
                                    if ui
                                        .selectable_value(&mut settings.active_api_profile, i, &p.name)
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                }
                            });
                        if ui
                            .add(secondary_button("+ Add Profile").min_size(Vec2::new(0.0, 30.0)))
                            .clicked()
                        {
                            settings.api_profiles.push(ApiProfile {
                                name: format!("Custom API {}", settings.api_profiles.len() + 1),
                                base_url: "http://127.0.0.1:8000/v1".to_string(),
                                api_key: String::new(),
                                model: "whisper-1".to_string(),
                            });
                            settings.active_api_profile = settings.api_profiles.len() - 1;
                            changed = true;
                        }
                    });

                    ui.add_space(8.0);
                    if let Some(prof) = settings.api_profiles.get_mut(settings.active_api_profile) {
                        egui::Grid::new("settings_api_grid")
                            .num_columns(2)
                            .spacing([18.0, 8.0])
                            .show(ui, |ui| {
                                ui.label(semibold("Profile Name"));
                                if ui
                                    .add_sized(
                                        [320.0, 32.0],
                                        TextEdit::singleline(&mut prof.name)
                                            .margin(Margin::symmetric(8, 6)),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                ui.end_row();

                                ui.label(semibold("Base URL"));
                                if ui
                                    .add_sized(
                                        [380.0, 32.0],
                                        TextEdit::singleline(&mut prof.base_url)
                                            .hint_text("https://api.openai.com/v1")
                                            .margin(Margin::symmetric(8, 6)),
                                    )
                                    .changed()
                                {
                                    prof.api_key.clear();
                                    changed = true;
                                }
                                ui.end_row();

                                ui.label(semibold("Model Name"));
                                if ui
                                    .add_sized(
                                        [280.0, 32.0],
                                        TextEdit::singleline(&mut prof.model)
                                            .hint_text("gpt-4o-transcribe / whisper-large-v3-turbo")
                                            .margin(Margin::symmetric(8, 6)),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                ui.end_row();

                                ui.label(semibold("API Key"));
                                if ui
                                    .add_sized(
                                        [380.0, 32.0],
                                        TextEdit::singleline(&mut prof.api_key)
                                            .password(true)
                                            .hint_text("sk-...")
                                            .margin(Margin::symmetric(8, 6)),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                ui.end_row();
                            });
                    }
                });

                ui.add_space(12.0);

                // 3. Folder Watch (Buzz Feature Parity)
                section_card(ui, "Folder Watch", |ui| {
                    if ui
                        .checkbox(
                            &mut settings.folder_watch.enabled,
                            "Watch input folder for new audio/video files and transcribe automatically",
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    ui.add_space(8.0);
                    egui::Grid::new("settings_fw_grid")
                        .num_columns(2)
                        .spacing([18.0, 8.0])
                        .show(ui, |ui| {
                            ui.label(semibold("Input Folder"));
                            ui.horizontal(|ui| {
                                if ui
                                    .add_sized(
                                        [340.0, 32.0],
                                        TextEdit::singleline(&mut settings.folder_watch.input_dir)
                                            .hint_text("Select folder to watch...")
                                            .margin(Margin::symmetric(8, 6)),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                if ui.add(secondary_button("Browse")).clicked() {
                                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                        settings.folder_watch.input_dir =
                                            dir.to_string_lossy().to_string();
                                        changed = true;
                                    }
                                }
                            });
                            ui.end_row();

                            ui.label(semibold("Output Folder"));
                            ui.horizontal(|ui| {
                                if ui
                                    .add_sized(
                                        [340.0, 32.0],
                                        TextEdit::singleline(&mut settings.folder_watch.output_dir)
                                            .hint_text("Leave blank to export beside source file")
                                            .margin(Margin::symmetric(8, 6)),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                if ui.add(secondary_button("Browse")).clicked() {
                                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                        settings.folder_watch.output_dir =
                                            dir.to_string_lossy().to_string();
                                        changed = true;
                                    }
                                }
                            });
                            ui.end_row();

                            ui.label(semibold("Auto-Export Formats"));
                            ui.horizontal(|ui| {
                                changed |= ui
                                    .checkbox(&mut settings.folder_watch.export_txt, "TXT")
                                    .changed();
                                changed |= ui
                                    .checkbox(&mut settings.folder_watch.export_srt, "SRT")
                                    .changed();
                                changed |= ui
                                    .checkbox(&mut settings.folder_watch.export_vtt, "VTT")
                                    .changed();
                                changed |= ui
                                    .checkbox(&mut settings.folder_watch.export_json, "JSON")
                                    .changed();
                            });
                            ui.end_row();
                        });
                });

                ui.add_space(12.0);

                // 4. FFmpeg Media Bridge
                section_card(ui, "Media Decoder", |ui| {
                    ui.horizontal(|ui| {
                        // Detection spawns `where.exe`; cache it so the UI thread doesn't do so every frame.
                        let cache_id = egui::Id::new("ffmpeg_detection");
                        let cached = ui.data(|d| d.get_temp::<(String, Option<std::path::PathBuf>)>(cache_id));
                        // Re-check when the override changes or FFmpeg is installed from Models.
                        let cache_key = format!(
                            "{}|{}",
                            settings.ffmpeg_override,
                            crate::models::managed_ffmpeg().is_some()
                        );
                        let detected = match cached {
                            Some((key, path)) if key == cache_key => path,
                            _ => {
                                let path = find_ffmpeg(&settings.ffmpeg_override);
                                ui.data_mut(|d| d.insert_temp(cache_id, (cache_key, path.clone())));
                                path
                            }
                        };
                        if let Some(ref p) = detected {
                            status_badge(ui, "FFmpeg Detected", GREEN, GREEN_BG);
                            let full = p.to_string_lossy().to_string();
                            let shown = if crate::models::managed_ffmpeg().as_ref() == Some(p) {
                                "Downloaded from the Models tab".to_string()
                            } else {
                                full.clone()
                            };
                            ui.label(muted(shown)).on_hover_text(full);
                        } else {
                            status_badge(ui, "Built-in Decoder Only", YELLOW, YELLOW_BG);
                            ui.label(muted(
                                "Reads WAV, MP3, FLAC, OGG Vorbis and M4A, plus MP4, MKV and WebM with AAC, MP3, FLAC or Vorbis audio. Download FFmpeg from the Models tab for Opus, AC3, E-AC3 and DTS audio, or AVI and WMV files.",
                            ));
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                            ui.label(semibold("FFmpeg Path Override"));
                        if ui
                            .add_sized(
                                [380.0, 34.0],
                                TextEdit::singleline(&mut settings.ffmpeg_override)
                                    .hint_text("Auto-detect installed ffmpeg.exe")
                                    .margin(Margin::symmetric(8, 6)),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        if ui.add(secondary_button("Browse")).clicked() {
                            if let Some(f) = rfd::FileDialog::new()
                                .add_filter("Executable", &["exe"])
                                .pick_file()
                            {
                                settings.ffmpeg_override = f.to_string_lossy().to_string();
                                changed = true;
                            }
                        }
                    });
                });

                ui.add_space(8.0);
            });

    changed
}

fn section_card(ui: &mut Ui, title: &str, add_contents: impl FnOnce(&mut Ui)) {
    panel_frame()
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semibold(title).color(crate::theme::INK).size(15.0));
            ui.add_space(10.0);
            add_contents(ui);
        });
}
