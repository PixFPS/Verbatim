use crate::storage::{JobStatus, TranscriptionJobRecord};
use crate::theme::{
    self, danger_button, muted, secondary_button, semibold, status_badge, ACCENT_TINT_BG, BORDER,
    GREEN, INK, MUTED, PANEL, PANEL_ALT, PURPLE, RED, SEMIBOLD_FONT, TABLE_HEADER,
    TABLE_HEADER_TEXT, YELLOW,
};
use crate::ui::components;
use egui::{Align, CornerRadius, FontFamily, FontId, Layout, RichText, Stroke, Ui, Vec2};
use egui_extras::{Column, TableBuilder};
use std::path::PathBuf;

pub enum QueueAction {
    None,
    OpenNewRecording,
    OpenPath(PathBuf),
    CancelJob(String),
    RetryJob(String),
    /// Asks before deleting the job's project files or removing it from the list.
    DeleteJob(String),
}

/// Wide enough for long titles, narrow enough that a row reads as one line of facts.
const PAGE_MAX_W: f32 = 1040.0;

pub fn show_queue_view(ui: &mut Ui, jobs: &[TranscriptionJobRecord]) -> QueueAction {
    let mut action = QueueAction::None;
    theme::centered(ui, PAGE_MAX_W, |ui| {
        let running = jobs.iter().filter(|j| j.status == JobStatus::Running).count();
        components::page_header(ui, "Projects", Some("Newest first. Open one to review and export it."), |ui| {
            if ui.add(secondary_button("New Project")).clicked() {
                action = QueueAction::OpenNewRecording;
            }
            if running > 0 {
                status_badge(ui, &format!("{running} running"), PURPLE, ACCENT_TINT_BG);
            }
        });

        if jobs.is_empty() {
            components::empty_state(
                ui,
                "No Projects Yet",
                "Import an audio or video file, paste a URL, or switch to Record to capture your microphone or desktop audio.",
                |ui| {
                    if ui.add(theme::primary_button("New Project")).clicked() {
                        action = QueueAction::OpenNewRecording;
                    }
                },
            );
            return;
        }

        let table_h = (ui.available_height() - 8.0).max(200.0);
        egui::Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(12))
            .show(ui, |ui| {
                // Cells paint their own background; gaps would show as stripes.
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                TableBuilder::new(ui)
                    .id_salt("queue_jobs_table")
                    .max_scroll_height(table_h)
                    .min_scrolled_height(table_h)
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::remainder().at_least(200.0).clip(true)) // Title
                    .column(Column::exact(170.0)) // Model
                    .column(Column::exact(84.0)) // Length
                    .column(Column::exact(210.0)) // Status
                    .column(Column::exact(136.0)) // Actions
                    .header(34.0, |mut h| {
                        for title in ["Title", "Model", "Length", "Status", ""] {
                            h.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, TABLE_HEADER);
                                ui.add_space(12.0);
                                ui.label(
                                    RichText::new(title)
                                        .font(FontId::new(12.5, FontFamily::Name(SEMIBOLD_FONT.into())))
                                        .color(TABLE_HEADER_TEXT),
                                );
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(54.0, jobs.len(), |mut row| {
                            let idx = row.index();
                            let job = &jobs[idx];
                            let bg = if idx % 2 == 1 { PANEL_ALT } else { PANEL };

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                ui.add_space(12.0);
                                two_lines(
                                    ui,
                                    semibold(&job.title).color(INK),
                                    muted(job.created_at.with_timezone(&chrono::Local).format("%d %b %Y  ·  %H:%M").to_string()),
                                );
                            });

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                ui.add_space(12.0);
                                let mode = if job.diarize {
                                    "With speakers"
                                } else if job.task_translate {
                                    "Translated to English"
                                } else {
                                    "Text only"
                                };
                                two_lines(ui, RichText::new(model_name(&job.model_id)).size(13.0).color(INK), muted(mode));
                            });

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                ui.add_space(12.0);
                                let dur = job.duration_secs.map(format_length).unwrap_or_else(|| "—".to_string());
                                ui.label(RichText::new(dur).monospace().size(12.5).color(MUTED));
                            });

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                ui.add_space(12.0);
                                status_cell(ui, job);
                            });

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    // The main button keeps one size and place in every state; the trash sits left of it.
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.add_space(10.0);
                                    let slot = Vec2::new(76.0, 34.0);
                                    match (job.status, &job.project_path) {
                                        (JobStatus::Completed, Some(p)) => {
                                            if ui.add_sized(slot, secondary_button("Open")).clicked() {
                                                action = QueueAction::OpenPath(PathBuf::from(p));
                                            }
                                        }
                                        (JobStatus::Completed, None) => {
                                            ui.allocate_exact_size(slot, egui::Sense::hover());
                                        }
                                        (JobStatus::Running | JobStatus::Queued, _) => {
                                            if ui.add_sized(slot, danger_button("Cancel")).clicked() {
                                                action = QueueAction::CancelJob(job.id.clone());
                                            }
                                        }
                                        (JobStatus::Failed | JobStatus::Canceled, _) => {
                                            if ui.add_sized(slot, secondary_button("Retry")).clicked() {
                                                action = QueueAction::RetryJob(job.id.clone());
                                            }
                                        }
                                    }
                                    if !matches!(job.status, JobStatus::Running | JobStatus::Queued)
                                        && components::icon_button(ui, 30.0, true, crate::paint::paint_trash)
                                            .on_hover_text("Delete…")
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

fn two_lines(ui: &mut Ui, top: RichText, bottom: RichText) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add_space(8.0);
        ui.add(egui::Label::new(top).truncate());
        ui.add(egui::Label::new(bottom).truncate());
    });
}

/// The line under the status: what went wrong, or why the result isn't what one expects.
fn status_detail(job: &TranscriptionJobRecord) -> Option<&str> {
    match job.status {
        JobStatus::Running | JobStatus::Queued => None,
        // A finished job can still carry a warning, such as a failed automatic export.
        _ if job.error.is_some() => job.error.as_deref(),
        JobStatus::Completed if job.stage.ends_with("no speech found") => Some("No speech found"),
        JobStatus::Completed if job.stage.ends_with(" fixed") => job.stage.split(" · ").nth(1),
        JobStatus::Canceled if job.stage.starts_with("Interrupted") => Some("Interrupted when Verbatim closed"),
        _ => None,
    }
}

#[test]
fn finished_jobs_keep_their_warnings() {
    let mut job: TranscriptionJobRecord = serde_json::from_value(serde_json::json!({
        "id": "a", "title": "t", "source_path": "a.wav", "project_path": null, "backend": "ParakeetOnnx",
        "model_id": "m", "language": "auto", "task_translate": false, "diarize": false, "speaker_count": 0,
        "audio_tracks": [0], "mic_track": null, "mic_label": "", "initial_prompt": "", "use_vad": true,
        "status": "Completed", "progress": 1.0, "stage": "Completed", "error": null, "duration_secs": null,
        "created_at": "2026-01-01T00:00:00Z", "finished_at": null
    }))
    .unwrap();
    assert_eq!(status_detail(&job), None);
    job.stage = "Completed · no speech found".into();
    assert_eq!(status_detail(&job), Some("No speech found"));
    job.stage = "Completed · 3 words fixed".into();
    assert_eq!(status_detail(&job), Some("3 words fixed"));
    job.error = Some("Transcript saved. Auto-export failed: a.txt exists".into());
    assert_eq!(status_detail(&job), job.error.as_deref());
    (job.status, job.error, job.stage) = (JobStatus::Canceled, None, "Interrupted on previous close".into());
    assert_eq!(status_detail(&job), Some("Interrupted when Verbatim closed"));
}

/// One small mark and a word; a progress bar while running; a second line when there is more to say.
fn status_cell(ui: &mut Ui, job: &TranscriptionJobRecord) {
    let (word, color) = match job.status {
        JobStatus::Completed if job.error.is_some() => ("Done", YELLOW),
        JobStatus::Completed => ("Done", GREEN),
        JobStatus::Running => ("Running", PURPLE),
        JobStatus::Queued => ("Waiting", YELLOW),
        JobStatus::Failed => ("Failed", RED),
        JobStatus::Canceled => ("Canceled", MUTED),
    };
    let detail = status_detail(job);
    let height = match (job.status, detail) {
        (JobStatus::Running, _) => 24.0,
        (_, Some(_)) => 34.0,
        _ => 16.0,
    };
    let size = Vec2::new(ui.available_width() - 8.0, height);
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
        ui.set_min_size(size);
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.spacing_mut().interact_size.y = 0.0;
        if job.status == JobStatus::Running {
            ui.add(egui::ProgressBar::new(job.progress.clamp(0.0, 1.0)).desired_width(size.x - 8.0).desired_height(5.0).fill(PURPLE));
            let stage = if job.stage.is_empty() { word } else { job.stage.as_str() };
            ui.add(egui::Label::new(RichText::new(format!("{stage}  ·  {:.0}%", job.progress * 100.0)).size(11.5).color(MUTED)).truncate());
            return;
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
            if job.status == JobStatus::Completed {
                crate::paint::paint_check(ui.painter(), rect.center(), 11.0, color);
            } else {
                ui.painter().circle_filled(rect.center(), 3.5, color);
            }
            ui.label(RichText::new(word).font(FontId::new(12.5, FontFamily::Name(SEMIBOLD_FONT.into()))).color(color));
        });
        if let Some(err) = detail {
            ui.add(egui::Label::new(RichText::new(err).size(11.5).color(MUTED)).truncate()).on_hover_text(err);
        }
    });
}

/// `1:02:00` or `1:14`: whole seconds are enough to recognize a recording.
fn format_length(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

#[test]
fn lengths_read_like_a_player() {
    assert_eq!(format_length(74.4), "1:14");
    assert_eq!(format_length(3720.0), "1:02:00");
    assert_eq!(format_length(0.0), "0:00");
}

fn model_name(model_id: &str) -> String {
    if let Some(name) = model_id.strip_prefix("custom:") {
        return name.to_string();
    }
    crate::models::find_spec(model_id)
        .map(|s| crate::ui::models_view::display_name(&s).to_string())
        .unwrap_or_else(|| model_id.to_string())
}
