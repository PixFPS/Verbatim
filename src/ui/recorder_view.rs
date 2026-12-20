use crate::audio::recorder::{list_input_devices, AudioInputDevice, LiveRecorder};
use crate::project::format_timestamp;
use crate::theme::{
    danger_button, muted, panel_frame, primary_button, secondary_button, section_title, semibold,
    status_badge, BORDER, GREEN, GREEN_BG, INK, MUTED, PURPLE, RED, RED_BG,
};
use egui::{Color32, CornerRadius, Margin, Rect, RichText, ScrollArea, Stroke, TextEdit, Ui, Vec2};
use std::sync::atomic::Ordering;
use std::time::Instant;

pub struct RecorderViewState {
    pub devices: Vec<AudioInputDevice>,
    pub selected_device: usize,
    pub title: String,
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
            title: format!(
                "Recording · {}",
                chrono::Local::now().format("%d %b %Y %H-%M")
            ),
            live_transcribe: true,
            diarize_on_finish: false,
            speaker_count: 0,
            live_preview_text: String::new(),
            last_live_trigger: None,
            last_transcribed_samples: 0,
        }
    }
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
    TriggerLiveChunk(Vec<f32>),
    StatusMessage(String),
}

impl RecorderViewState {
    pub fn show_embedded(&mut self, ui: &mut Ui, recorder: &mut LiveRecorder) -> RecorderAction {
        let mut action = RecorderAction::None;

        ui.horizontal(|ui| {
            ui.label(section_title("Live Audio Recording"));
            ui.add_space(8.0);
            if recorder.active {
                let paused = recorder.paused.load(Ordering::Relaxed);
                if paused {
                    status_badge(ui, "Paused", Color32::from_rgb(0xff, 0xda, 0x54), Color32::from_rgb(0x40, 0x36, 0x16));
                } else {
                    status_badge(ui, "● Recording", RED, RED_BG);
                }
            } else {
                status_badge(ui, "Ready", GREEN, GREEN_BG);
            }
        });
        ui.add_space(4.0);
        ui.label(muted(
            "Capture from any microphone or Windows desktop audio loopback. Live preview transcribes as you speak; stopping saves a project into Transcribe.",
        ));
        ui.add_space(12.0);

        // Controls Row (no trailing colons, consistent 38px controls)
        ui.horizontal_wrapped(|ui| {
            ui.label(semibold("Title"));
            ui.add_sized(
                [220.0, 36.0],
                TextEdit::singleline(&mut self.title).margin(Margin::symmetric(10, 7)),
            );

            ui.add_space(8.0);
            ui.label(semibold("Input Device"));
            let current_dev = self
                .devices
                .get(self.selected_device)
                .map(|d| d.name.as_str())
                .unwrap_or("Default Microphone");
            egui::ComboBox::from_id_salt("live_rec_device")
                .width(280.0)
                .selected_text(current_dev)
                .show_ui(ui, |ui| {
                    for (i, d) in self.devices.iter().enumerate() {
                        ui.selectable_value(&mut self.selected_device, i, &d.name);
                    }
                });

            if ui
                .add_enabled(!recorder.active, secondary_button("Refresh").min_size(Vec2::new(0.0, 36.0)))
                .clicked()
            {
                self.devices = list_input_devices();
                self.selected_device = 0;
            }
        });

        ui.add_space(10.0);

        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.live_transcribe, "Live Streaming Preview");
            ui.add_space(14.0);
            ui.checkbox(&mut self.diarize_on_finish, "Identify Speakers on Finish");
            if self.diarize_on_finish {
                ui.add_space(6.0);
                ui.label(muted("Speakers (0 = Auto)"));
                ui.add(egui::DragValue::new(&mut self.speaker_count).range(0..=16));
            }
        });

        ui.add_space(14.0);

        // Live Waveform Visualizer Card
        egui::Frame::new()
            .fill(Color32::from_rgb(0x13, 0x14, 0x1a))
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let dur = recorder.recorded_duration_secs();
                    ui.label(
                        RichText::new(format_timestamp(dur))
                            .monospace()
                            .size(28.0)
                            .color(if recorder.active { INK } else { MUTED }),
                    );
                    ui.add_space(16.0);

                    let (rect, _) = ui.allocate_exact_size(
                        Vec2::new((ui.available_width() - 16.0).max(200.0), 64.0),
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
                            PURPLE
                        } else {
                            Color32::from_rgb(0x3a, 0x3b, 0x4c)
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
                            action = RecorderAction::StartRecording;
                        }
                    } else {
                        let is_paused = recorder.paused.load(Ordering::Relaxed);
                        if ui
                            .add(
                                secondary_button(if is_paused { "Resume" } else { "Pause" })
                                    .min_size(Vec2::new(100.0, 38.0)),
                            )
                            .clicked()
                        {
                            recorder.paused.store(!is_paused, Ordering::Relaxed);
                        }

                        if ui
                            .add(
                                primary_button("■ Stop & Transcribe")
                                    .min_size(Vec2::new(170.0, 38.0)),
                            )
                            .clicked()
                        {
                            let samples = recorder.take_samples();
                            recorder.stop();
                            if samples.len() < 8000 {
                                action = RecorderAction::StatusMessage(
                                    "Recording was too short to transcribe.".to_string(),
                                );
                            } else {
                                let title = if self.title.trim().is_empty() {
                                    format!(
                                        "Recording · {}",
                                        chrono::Local::now().format("%d %b %Y %H-%M")
                                    )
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
                            recorder.stop();
                            self.live_preview_text.clear();
                        }
                    }
                });
            });

        if recorder.active && !recorder.paused.load(Ordering::Relaxed) {
            ui.ctx().request_repaint();
            if self.live_transcribe {
                let should_run = self
                    .last_live_trigger
                    .map(|t| t.elapsed().as_secs_f32() >= 3.5)
                    .unwrap_or(true);
                if should_run {
                    let samples = recorder.take_samples();
                    if samples.len() > self.last_transcribed_samples + 16_000 {
                        let window_start = samples.len().saturating_sub(16_000 * 25);
                        self.last_transcribed_samples = samples.len();
                        self.last_live_trigger = Some(Instant::now());
                        action = RecorderAction::TriggerLiveChunk(samples[window_start..].to_vec());
                    }
                }
            }
        }

        ui.add_space(14.0);
        ui.label(semibold("Live Transcript Preview"));
        ui.add_space(6.0);
        egui::Frame::new()
            .fill(Color32::from_rgb(0x13, 0x14, 0x1a))
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                let h = (ui.available_height() - 12.0).max(140.0);
                ScrollArea::vertical()
                    .max_height(h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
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

    #[allow(dead_code)]
    pub fn show(&mut self, ui: &mut Ui, recorder: &mut LiveRecorder) -> RecorderAction {
        let mut out = RecorderAction::None;
        panel_frame().show(ui, |ui| {
            out = self.show_embedded(ui, recorder);
        });
        out
    }
}
