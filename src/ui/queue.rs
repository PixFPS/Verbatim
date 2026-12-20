use crate::project::format_timestamp;
use crate::storage::{JobStatus, TranscriptionJobRecord};
use crate::theme::{
    self, danger_button, muted, panel_frame, primary_button, secondary_button, section_title,
    semibold, status_badge, BORDER, CONTROL, GREEN, GREEN_BG, INK, MUTED, PANEL, PANEL_ALT, PURPLE,
    RED, RED_BG, TABLE_HEADER, TABLE_HEADER_TEXT, YELLOW, YELLOW_BG,
};
use egui::{Align, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, RichText, Stroke, Ui, Vec2};
use egui_extras::{Column, TableBuilder};
use std::path::PathBuf;

pub enum QueueAction {
    None,
    OpenNewRecording,
    OpenUrlImport,
    OpenProjectFile,
    OpenPath(PathBuf),
    CancelJob(String),
    RetryJob(String),
    DeleteJob(String),
}

pub fn show_queue_view(
    ui: &mut Ui,
    jobs: &[TranscriptionJobRecord],
) -> QueueAction {
    let mut action = QueueAction::None;

    panel_frame().show(ui, |ui| {
        ui.set_min_height(ui.available_height() - 4.0);

        // Toolbar (matches "2. Transcribe", no duplicated Import URL / Open Project / VoiceDesk chips)
        ui.horizontal(|ui| {
            ui.label(section_title("Transcription Queue"));
            ui.add_space(8.0);
            let running = jobs.iter().filter(|j| j.status == JobStatus::Running).count();
            if running > 0 {
                status_badge(
                    ui,
                    &format!("{running} Running"),
                    PURPLE,
                    Color32::from_rgb(0x28, 0x20, 0x3b),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(secondary_button("Add Audio")).clicked() {
                    action = QueueAction::OpenNewRecording;
                }
            });
        });

        ui.add_space(4.0);
        ui.label(muted(
            "Active and completed transcription jobs. All jobs run asynchronously with safe cancellation.",
        ));

        ui.add_space(12.0);

        if jobs.is_empty() {
            let avail = ui.available_size();
            ui.allocate_ui_with_layout(
                avail,
                Layout::centered_and_justified(egui::Direction::TopDown),
                |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(semibold("No Transcriptions Yet").color(INK));
                        ui.add_space(6.0);
                        ui.label(muted(
                            "Import an audio/video file, paste a URL, or switch to Record to capture your microphone or desktop audio.",
                        ));
                    });
                },
            );
            return;
        }

        let table_h = (ui.available_height() - 8.0).max(200.0);
        egui::Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(10))
            .show(ui, |ui| {
                TableBuilder::new(ui)
                    .id_salt("queue_jobs_table")
                    .max_scroll_height(table_h)
                    .min_scrolled_height(table_h)
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::remainder().at_least(180.0)) // Title
                    .column(Column::exact(155.0)) // Model
                    .column(Column::exact(110.0)) // Status
                    .column(Column::exact(210.0)) // Progress / Stage
                    .column(Column::exact(84.0)) // Duration
                    .column(Column::exact(175.0)) // Actions
                    .header(34.0, |mut h| {
                        for title in ["Title", "Model", "Status", "Progress", "Duration", "Actions"]
                        {
                            h.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, TABLE_HEADER);
                                ui.add_space(8.0);
                                ui.label(
                                    RichText::new(title)
                                        .font(FontId::new(
                                            12.5,
                                            FontFamily::Name(theme::SEMIBOLD_FONT.into()),
                                        ))
                                        .color(TABLE_HEADER_TEXT),
                                );
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(52.0, jobs.len(), |mut row| {
                            let idx = row.index();
                            let job = &jobs[idx];
                            let bg = if idx % 2 == 1 { PANEL_ALT } else { PANEL };

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                ui.add_space(8.0);
                                ui.vertical(|ui| {
                                    ui.add_space(6.0);
                                    ui.add(
                                        egui::Label::new(semibold(&job.title).color(INK)).truncate(),
                                    );
                                    ui.add(
                                        egui::Label::new(muted(
                                            job.created_at
                                                .with_timezone(&chrono::Local)
                                                .format("%d %b %Y · %H:%M")
                                                .to_string(),
                                        ))
                                        .truncate(),
                                    );
                                });
                            });

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                ui.add_space(6.0);
                                ui.vertical(|ui| {
                                    ui.add_space(8.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&job.model_id).size(12.5).color(INK),
                                        )
                                        .truncate(),
                                    );
                                    let flags = if job.diarize {
                                        "Diarize"
                                    } else if job.task_translate {
                                        "Translate"
                                    } else {
                                        "Transcribe"
                                    };
                                    ui.label(muted(flags));
                                });
                            });

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                ui.add_space(6.0);
                                let (fg, sbg) = match job.status {
                                    JobStatus::Completed => (GREEN, GREEN_BG),
                                    JobStatus::Running => (PURPLE, Color32::from_rgb(0x28, 0x20, 0x3b)),
                                    JobStatus::Queued => (YELLOW, YELLOW_BG),
                                    JobStatus::Failed => (RED, RED_BG),
                                    JobStatus::Canceled => (MUTED, CONTROL),
                                };
                                status_badge(ui, job.status.as_str(), fg, sbg);
                            });

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                ui.add_space(6.0);
                                ui.vertical(|ui| {
                                    ui.add_space(8.0);
                                    if job.status == JobStatus::Running {
                                        ui.add(
                                            egui::ProgressBar::new(job.progress.clamp(0.0, 1.0))
                                                .desired_width(190.0)
                                                .desired_height(6.0)
                                                .fill(PURPLE),
                                        );
                                        ui.add_space(3.0);
                                        ui.add(egui::Label::new(muted(&job.stage)).truncate());
                                    } else if let Some(err) = &job.error {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(err).size(12.0).color(RED),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(err);
                                    } else {
                                        ui.add(egui::Label::new(muted(&job.stage)).truncate());
                                    }
                                });
                            });

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                ui.add_space(6.0);
                                let dur = job
                                    .duration_secs
                                    .map(format_timestamp)
                                    .unwrap_or_else(|| "—".to_string());
                                ui.label(RichText::new(dur).monospace().size(12.5).color(MUTED));
                            });

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    if job.status == JobStatus::Completed {
                                        if let Some(ref p) = job.project_path {
                                            if ui
                                                .add(
                                                    secondary_button("Open")
                                                        .min_size(Vec2::new(64.0, 30.0)),
                                                )
                                                .clicked()
                                            {
                                                action = QueueAction::OpenPath(PathBuf::from(p));
                                            }
                                        }
                                    } else if job.status == JobStatus::Running
                                        || job.status == JobStatus::Queued
                                    {
                                        if ui
                                            .add(
                                                danger_button("Cancel")
                                                    .min_size(Vec2::new(72.0, 30.0)),
                                            )
                                            .clicked()
                                        {
                                            action = QueueAction::CancelJob(job.id.clone());
                                        }
                                    } else if ui
                                        .add(
                                            secondary_button("Retry")
                                                .min_size(Vec2::new(64.0, 30.0)),
                                        )
                                        .clicked()
                                    {
                                        action = QueueAction::RetryJob(job.id.clone());
                                    }

                                    if job.status != JobStatus::Running
                                        && ui
                                            .add(
                                                secondary_button("×")
                                                    .min_size(Vec2::new(30.0, 30.0)),
                                            )
                                            .on_hover_text("Remove from list")
                                            .clicked()
                                    {
                                        action = QueueAction::DeleteJob(job.id.clone());
                                    }
                                });
                            });
                        });
                    });
            });
    });

    action
}
