use crate::focus::{Following, Named};
use super::later::{arrived, Later};
use crate::audio::recorder::{list_input_devices, AudioInputDevice, LiveRecorder};
use crate::models::AsrBackend;
use crate::project::format_timestamp;
use crate::storage::AppSettings;
use crate::theme::{
    self, danger_button, muted, panel_frame, primary_button, secondary_button, section_title,
    semibold, status_badge, BORDER, GREEN, GREEN_BG, INK, MUTED, accent, RED, RED_BG,
    SURFACE_SUNKEN, WAVEFORM_IDLE, YELLOW, YELLOW_BG,
};
use crate::ui::components;
use egui::{CornerRadius, Margin, Rect, RichText, ScrollArea, Stroke, Ui, Vec2};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub const DEVICE_LOST: &str = "The audio device was disconnected, so recording has stopped. Everything up to then is kept. Stop & Transcribe, then start a new recording.";

pub fn slept_note(slept: Duration) -> String {
    format!("The PC was asleep for {}.", format_timestamp(slept.as_secs_f64()))
}

pub struct RecorderViewState {
    pub devices: Vec<AudioInputDevice>,
    pub selected_device: usize,
    /// After Refresh, as a driver can take a while to answer.
    pub(super) looking: Option<Later<Vec<AudioInputDevice>>>,
    pub title: String,
    /// The user wrote the title. Otherwise it is the time the recording starts.
    pub title_typed: bool,
    /// For a recording whose title is empty when it stops.
    pub(super) started: String,
    pub live_transcribe: bool,
    pub diarize_on_finish: bool,
    pub speaker_count: usize,
    pub live_preview_text: String,
    pub last_live_trigger: Option<Instant>,
    pub last_transcribed_samples: usize,
}

impl Default for RecorderViewState {
    fn default() -> Self {
        let devices = list_input_devices();
        Self {
            devices,
            selected_device: 0,
            looking: None,
            title: title_now(),
            title_typed: false,
            started: String::new(),
            live_transcribe: true,
            diarize_on_finish: false,
            speaker_count: 0,
            live_preview_text: String::new(),
            last_live_trigger: None,
            last_transcribed_samples: 0,
        }
    }
}

fn title_now() -> String {
    format!("Recording · {}", chrono::Local::now().format("%d %b %Y %H-%M"))
}

pub enum RecorderAction {
    None,
    StartRecording,
    StopAndTranscribe {
        title: String,
        samples: Vec<f32>,
        diarize: bool,
        speaker_count: usize,
    },
    StatusMessage(String),
}

impl RecorderViewState {
    /// The next stretch of a running recording to transcribe for the live preview, every few
    /// seconds. Kept apart from drawing so the preview goes on while the window is minimized.
    pub fn next_live_chunk(&mut self, ctx: &egui::Context, recorder: &mut LiveRecorder) -> Option<Vec<f32>> {
        const EVERY: std::time::Duration = std::time::Duration::from_millis(3500);
        if !self.live_transcribe || !recorder.active || recorder.paused.load(Ordering::Relaxed) {
            return None;
        }
        // Nothing else wakes the app while its window is hidden.
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
        if self.last_live_trigger.is_some_and(|t| t.elapsed() < EVERY) {
            return None;
        }
        let (end, window) = recorder.preview_since(self.last_transcribed_samples)?;
        self.last_transcribed_samples = end;
        self.last_live_trigger = Some(Instant::now());
        Some(window)
    }

    fn show_panel(&mut self, ui: &mut Ui, recorder: &mut LiveRecorder, offering: bool) -> RecorderAction {
        let mut action = RecorderAction::None;

        ui.horizontal(|ui| {
            ui.label(section_title("Live Audio Recording"));
            ui.add_space(8.0);
            if recorder.active {
                let paused = recorder.paused.load(Ordering::Relaxed);
                if recorder.device_lost() {
                    status_badge(ui, "Stopped", YELLOW, YELLOW_BG);
                } else if paused {
                    status_badge(ui, "Paused", YELLOW, YELLOW_BG);
                } else {
                    status_badge(ui, "● Recording", RED, RED_BG);
                }
                // Beside the badge, where it moves nothing when it comes and goes.
                if let Some(slept) = recorder.slept().filter(|_| !recorder.device_lost()) {
                    ui.add_space(4.0);
                    ui.add(egui::Label::new(semibold(slept_note(slept)).color(YELLOW)).truncate());
                }
            } else {
                status_badge(ui, "Ready", GREEN, GREEN_BG);
            }
        });
        ui.add_space(4.0);
        ui.label(muted(
            "Capture from any microphone or Windows desktop audio loopback. Live preview transcribes as you speak; stopping saves it to Projects.",
        ));
        ui.add_space(12.0);

        if !recorder.active && !self.title_typed {
            let now = title_now();
            if self.title != now {
                self.title = now;
            }
        }

        // Controls Row (no trailing colons, consistent 38px controls)
        ui.horizontal_wrapped(|ui| {
            // As high as the boxes, so the first label is level with the ones after it.
            ui.set_row_height(36.0);
            ui.label(semibold("Title"));
            let id = egui::Id::unique("recording_title");
            let title = super::components::text_box(ui, id, [220.0, 36.0], Margin::symmetric(10, 9), &mut self.title, |edit| edit).accessible_name("Title");
            self.title_typed |= title.changed();

            ui.add_space(8.0);
            ui.label(semibold("Input Device"));
            let current_dev = self
                .devices
                .get(self.selected_device)
                .map(|d| d.name.as_str())
                .unwrap_or("Default Microphone");
            // Refresh stays beside it in a small window.
            let device_w = (ui.max_rect().right() - ui.cursor().left() - 90.0).clamp(160.0, 280.0);
            egui::ComboBox::from_id_salt("live_rec_device").show_named(ui, "Input Device", device_w, current_dev, |ui| {
                    for (i, d) in self.devices.iter().enumerate() {
                        ui.selectable_value(&mut self.selected_device, i, &d.name);
                    }
                });

            if let Some(devices) = arrived(&mut self.looking, ui.ctx()) {
                self.devices = devices.unwrap_or_default();
                self.selected_device = 0;
            }
            if ui
                .add_enabled(!recorder.active && self.looking.is_none(), secondary_button("Refresh").min_size(Vec2::new(0.0, 36.0)))
                .clicked()
            {
                self.looking = Some(Later::start(list_input_devices));
            }
        });

        ui.add_space(10.0);

        ui.horizontal_wrapped(|ui| {
            theme::styled_checkbox(ui, &mut self.live_transcribe, "Live Streaming Preview");
            ui.add_space(14.0);
            theme::styled_checkbox(ui, &mut self.diarize_on_finish, "Identify Speakers on Finish");
            if self.diarize_on_finish {
                ui.add_space(6.0);
                ui.label(muted("Speakers (0 = Auto)"));
                ui.add(egui::DragValue::new(&mut self.speaker_count).range(0..=16)).accessible_name("Number of Speakers, 0 for Automatic");
            }
        });

        ui.add_space(14.0);

        // Live Waveform Visualizer Card
        egui::Frame::new()
            .fill(SURFACE_SUNKEN)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let dur = recorder.recorded_duration_secs();
                    ui.label(
                        theme::mono(ui, format_timestamp(dur), 28.0)
                            .color(if recorder.active { INK } else { MUTED }),
                    );
                    ui.add_space(16.0);

                    let (rect, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width().max(200.0), 64.0),
                        egui::Sense::hover(),
                    );
                    let painter = ui.painter_at(rect);
                    let peaks = recorder.level_peaks.lock();
                    let count = peaks.len().max(1);
                    let bar_w = (rect.width() / count as f32).max(2.0);
                    let mid_y = rect.center().y;
                    for (i, &p) in peaks.iter().enumerate() {
                        let h = (p * rect.height() * 0.9).max(3.0);
                        let x = rect.left() + i as f32 * bar_w;
                        let bar = Rect::from_min_max(
                            egui::pos2(x + 1.0, mid_y - h * 0.5),
                            egui::pos2((x + bar_w - 1.5).max(x + 1.5), mid_y + h * 0.5),
                        );
                        let color = if p > 0.75 {
                            RED
                        } else if p > 0.2 {
                            accent()
                        } else {
                            WAVEFORM_IDLE
                        };
                        painter.rect_filled(bar, 2.0, color);
                    }
                });

                ui.add_space(12.0);

                ui.horizontal(|ui| {
                    if !recorder.active {
                        if ui
                            .add(primary_button("● Start Recording").min_size(Vec2::new(160.0, 38.0)))
                            .clicked()
                        {
                            self.live_preview_text.clear();
                            self.last_transcribed_samples = 0;
                            self.last_live_trigger = Some(Instant::now());
                            self.started = title_now();
                            if !self.title_typed || self.title.trim().is_empty() {
                                self.title.clone_from(&self.started);
                                self.title_typed = false;
                            }
                            recorder.set_title(&self.title);
                            action = RecorderAction::StartRecording;
                        }
                    } else {
                        let is_paused = recorder.paused.load(Ordering::Relaxed);
                        if ui
                            .add_enabled(
                                !recorder.device_lost() && !recorder.is_reopening(),
                                secondary_button(if is_paused { "Resume" } else { "Pause" })
                                    .min_size(Vec2::new(100.0, 38.0)),
                            )
                            .clicked()
                        {
                            recorder.set_paused(!is_paused);
                        }

                        if ui
                            .add(
                                primary_button("■ Stop & Transcribe")
                                    .min_size(Vec2::new(170.0, 38.0)),
                            )
                            .clicked()
                        {
                            let samples = recorder.finish();
                            if samples.len() < 8000 {
                                action = RecorderAction::StatusMessage(
                                    "Recording was too short to transcribe.".to_string(),
                                );
                            } else {
                                let title = if self.title.trim().is_empty() {
                                    self.started.clone()
                                } else {
                                    self.title.trim().to_string()
                                };
                                action = RecorderAction::StopAndTranscribe {
                                    title,
                                    samples,
                                    diarize: self.diarize_on_finish,
                                    speaker_count: self.speaker_count,
                                };
                            }
                        }

                        if ui
                            .add(danger_button("Discard").min_size(Vec2::new(96.0, 38.0)))
                            .clicked()
                        {
                            if let Err(e) = recorder.discard() {
                                action = RecorderAction::StatusMessage(format!(
                                    "Could not discard the recording, so it is under Unfinished Recordings: {e:#}"
                                ));
                            }
                            self.live_preview_text.clear();
                        }
                    }
                });
            });

        if recorder.active && !recorder.paused.load(Ordering::Relaxed) {
            ui.ctx().request_repaint();
        }

        if recorder.active {
            recorder.set_title(&self.title);
        }
        if recorder.device_lost() {
            ui.add_space(10.0);
            ui.label(semibold(DEVICE_LOST).color(YELLOW));
        }
        if let Some(warning) = recorder.disk_warning() {
            ui.add_space(10.0);
            ui.label(semibold(format!("{warning} Recording continues in memory. Keep the app open until you stop.")).color(YELLOW));
        }

        // In a small window, unfinished recordings need the room of the idle preview.
        if offering && ui.available_height() < 150.0 {
            return action;
        }

        ui.add_space(14.0);
        ui.label(semibold("Live Transcript Preview"));
        ui.add_space(6.0);
        egui::Frame::new()
            .fill(SURFACE_SUNKEN)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                let h = (ui.available_height() - 12.0).max(140.0);
                ScrollArea::vertical()
                    .max_height(h)
                    .auto_shrink([false, false])
                    .show_following(ui, |ui| {
                        if self.live_preview_text.trim().is_empty() {
                            ui.label(muted(
                                "Live transcript appears here as you speak. Whisper Tiny/Base or Moonshine gives the lowest latency.",
                            ));
                        } else {
                            ui.label(
                                RichText::new(&self.live_preview_text)
                                    .size(15.0)
                                    .color(INK),
                            );
                        }
                    });
            });

        action
    }

    /// `offering` is whether unfinished recordings are listed below.
    pub fn show(&mut self, ui: &mut Ui, settings: &AppSettings, recorder: &mut LiveRecorder, offering: bool) -> RecorderAction {
        components::page_header(ui, "Record", None, |_| {});
        if settings.default_backend == AsrBackend::OpenAiApi {
            ui.label(semibold("API mode sends live preview and recorded audio to the active API profile."));
            ui.add_space(8.0);
        }
        panel_frame().show(ui, |ui| self.show_panel(ui, recorder, offering)).inner
    }
}
