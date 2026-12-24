use crate::focus::Named;
use crate::audio::find_ffmpeg;
use crate::models::download::{setup_downloads, DownloadProgress};
use crate::models::{
    catalog, find_spec, is_model_installed, AsrBackend, ModelSpec, FFMPEG_ID, RECOMMENDED_ASR_ID,
};
use crate::storage::AppSettings;
use crate::theme::{self, muted, primary_button, secondary_button, semibold, accent};
use crate::ui::later::{arrived, Later};
use crate::ui::models_view::{detail_line, display_name, format_size, NvidiaStatus};
use egui::{Align, Layout, Ui};
use std::collections::{HashMap, VecDeque};

pub enum SetupAction {
    None,
    Start { include_ffmpeg: bool },
    Cancel(String),
    OpenProject,
}

pub struct Setup {
    selected: &'static str,
    /// None on the model picker. Looked for only when advancing to the video step.
    ffmpeg_available: Option<bool>,
    /// Going there as soon as that is known.
    looking: Option<Later<bool>>,
    pub queue: VecDeque<ModelSpec>,
    total: usize,
    pub error: Option<String>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            selected: RECOMMENDED_ASR_ID,
            ffmpeg_available: None,
            looking: None,
            queue: VecDeque::new(),
            total: 0,
            error: None,
        }
    }
}

impl Setup {
    pub fn visible(&self, settings: &AppSettings) -> bool {
        !self.queue.is_empty()
            || (settings.default_backend != AsrBackend::OpenAiApi
                && crate::models::installed_models().is_empty())
    }

    pub fn choose_model(&mut self, id: &'static str, settings: &AppSettings) {
        self.selected = id;
        let path = settings.ffmpeg_override.clone();
        let mut looking = Later::start(move || find_ffmpeg(&path).is_some());
        self.ffmpeg_available = looking.poll().map(|found| found.unwrap_or(false));
        self.looking = self.ffmpeg_available.is_none().then_some(looking);
        self.error = None;
    }

    pub fn start(&mut self, include_ffmpeg: bool) {
        self.queue = setup_downloads(self.selected, include_ffmpeg, is_model_installed);
        self.total = self.queue.len();
        self.error = None;
    }

    pub fn stop(&mut self, settings: &AppSettings) {
        self.queue.clear();
        self.choose_model(self.selected, settings);
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        settings: &AppSettings,
        downloads: &HashMap<String, DownloadProgress>,
    ) -> SetupAction {
        let mut action = SetupAction::None;
        if let Some(found) = arrived(&mut self.looking, ui.ctx()) {
            self.ffmpeg_available = Some(found.unwrap_or(false));
        }
        ui.add_space(((ui.available_height() - 390.0) * 0.35).max(0.0));
        theme::centered(ui, 740.0, |ui| {
            theme::panel_frame().inner_margin(26).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if let Some(current) = self.queue.front() {
                    let step = self.total - self.queue.len() + 1;
                    ui.label(semibold(format!("Installing {step} of {}", self.total)).color(accent()));
                    ui.label(theme::section_title(display_name(current)));
                    ui.add_space(10.0);
                    // Also in the moment before it starts, so that nothing jumps.
                    {
                        let p = downloads.get(current.id);
                        let fraction = p.and_then(|p| Some(p.bytes_done as f32 / p.bytes_total?.max(1) as f32));
                        ui.add(egui::ProgressBar::new(fraction.unwrap_or(0.0))
                            .desired_width(ui.available_width()).desired_height(8.0).fill(accent()));
                        let status = match (p, fraction) {
                            (Some(_), Some(f)) if f >= 1.0 && current.id == FFMPEG_ID => "Verifying and unpacking FFmpeg…".into(),
                            (Some(p), Some(f)) => format!("File {} of {}  ·  {:.0}%  ·  {:.1} MB/s", p.file_index, p.file_count, f * 100.0, p.speed_mb_s),
                            (Some(p), None) if p.bytes_done > 0 => format!("{:.1} MB downloaded", p.bytes_done as f64 / 1e6),
                            _ => "Connecting…".into(),
                        };
                        ui.horizontal(|ui| {
                            ui.label(muted(status));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add_enabled(p.is_some(), secondary_button("Cancel")).clicked() {
                                    action = SetupAction::Cancel(current.id.to_string());
                                }
                            });
                        });
                    }
                    return;
                }

                let selected = find_spec(self.selected).expect("setup selection is a catalog model");
                if let Some(available) = self.ffmpeg_available {
                    ui.label(semibold("2 of 2  /  Video support").color(accent()));
                    ui.label(theme::page_title(if available { "FFmpeg is already available" } else { "Include FFmpeg?" }));
                    let ffmpeg = find_spec(FFMPEG_ID).unwrap();
                    if available {
                        ui.label(format!("{} can use your existing copy for additional video and audio formats.", crate::spec::app_name()));
                    } else {
                        ui.label(format!("FFmpeg adds support for Opus, AC3, DTS, AVI, WMV and TS ({}).", format_size(ffmpeg.size_mb)));
                        ui.label(muted("Most MP4 and MKV files work without it. You can add it later in Models."));
                    }
                    ui.add_space(8.0);
                    ui.label(semibold(display_name(&selected)));
                    ui.label(muted("Includes Speaker Identification and Voice Activity Detection."));
                    if let Some(error) = &self.error {
                        ui.colored_label(theme::RED, error);
                    }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(secondary_button("Back")).clicked() {
                            self.ffmpeg_available = None;
                            self.error = None;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let label = if available {
                                let base: u64 = setup_downloads(self.selected, false, is_model_installed)
                                    .iter().map(|m| m.size_mb).sum();
                                format!("Download · {}", format_size(base))
                            } else {
                                format!("Include FFmpeg · +{}", format_size(ffmpeg.size_mb))
                            };
                            if ui.add(primary_button(&label)).clicked() {
                                action = SetupAction::Start { include_ffmpeg: !available };
                            }
                            if !available && ui.add(secondary_button("Skip FFmpeg")).clicked() {
                                action = SetupAction::Start { include_ffmpeg: false };
                            }
                        });
                    });
                } else {
                    ui.label(semibold("1 of 2  /  Local setup").color(accent()));
                    ui.label(theme::page_title("Choose a transcription model"));
                    ui.add_space(6.0);
                    let label = |m: &ModelSpec| {
                        let hint = if m.id == RECOMMENDED_ASR_ID { "  ·  Recommended" } else { "" };
                        format!("{}  ·  {}{hint}", display_name(m), format_size(m.size_mb))
                    };
                    egui::ComboBox::from_id_salt("setup_model").show_named(ui, "Model", ui.available_width(), label(&selected), |ui| {
                            for m in catalog().iter().filter(|m| m.backend.is_some() && m.is_offered()) {
                                ui.selectable_value(&mut self.selected, m.id, label(m));
                            }
                        });
                    // One line for each, the same as on the Models page.
                    ui.add(egui::Label::new(muted(detail_line(&selected, NvidiaStatus::None))).truncate());
                    ui.add_space(6.0);
                    ui.separator();
                    ui.label(semibold("Included automatically"));
                    ui.label(muted("Speaker Identification finds out who speaks. Voice Activity Detection finds speech and skips silence."));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(secondary_button("Open Existing Project")).clicked() {
                            action = SetupAction::OpenProject;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add_enabled(self.looking.is_none(), primary_button("Continue")).clicked() {
                                self.choose_model(self.selected, settings);
                            }
                        });
                    });
                }
            });
        });
        action
    }
}
