use std::borrow::Cow;
use crate::storage::{JobStatus, TranscriptionJobRecord};
use crate::theme::{
    self, danger_button, muted, secondary_button, semibold, status_badge, accent_tint_bg, BORDER,
    GREEN, INK, MUTED, PANEL, PANEL_ALT, accent, RED, SEMIBOLD_FONT, TABLE_HEADER,
    TABLE_HEADER_TEXT, YELLOW,
};
use crate::ui::{components, short};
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
                status_badge(ui, &format!("{running} running"), accent(), accent_tint_bg());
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
        let table = egui::Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(12))
            .show(ui, |ui| {
                // Small windows have less room beside the title. There the words fixed are under the status.
                let narrow = ui.available_width() < 900.0;
                let [title_w, model_w, length_w, status_w, actions_w] =
                    if narrow { [120.0, 148.0, 76.0, 150.0, 126.0] } else { [200.0, 170.0, 84.0, 200.0, 136.0] };
                // Cells paint their own background; gaps would show as stripes.
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let titles: &[&str] = if narrow { &["Title", "Model", "Length", "Status", ""] } else { &["Title", "Model", "Length", "Words Fixed", "Status", ""] };
                let mut table = TableBuilder::new(ui)
                    .id_salt("queue_jobs_table")
                    .max_scroll_height(table_h)
                    .min_scrolled_height(table_h)
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::remainder().at_least(title_w).clip(true)) // Title
                    .column(Column::exact(model_w)) // Model
                    .column(Column::exact(length_w)); // Length
                if !narrow {
                    table = table.column(Column::exact(108.0)); // Words Fixed
                }
                table
                    .column(Column::exact(status_w)) // Status
                    .column(Column::exact(actions_w)) // Actions
                    .header(34.0, |mut h| {
                        for title in titles {
                            h.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, TABLE_HEADER);
                                ui.add_space(12.0);
                                ui.label(
                                    RichText::new(*title)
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
                                let name = model_name(&job.model_id);
                                let room = ui.available_width();
                                let fits = |name: &&str| ui.painter().layout_no_wrap(name.to_string(), FontId::proportional(13.0), INK).size().x <= room;
                                let shown = short::model(&name).into_iter().find(fits).unwrap_or(&name);
                                let cell = ui.scope(|ui| two_lines(ui, RichText::new(shown).size(13.0).color(INK), muted(mode))).response;
                                if shown != name {
                                    cell.on_hover_text(&name);
                                }
                            });

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                ui.add_space(12.0);
                                let dur = job.duration_secs.map(format_length).unwrap_or_else(|| "—".to_string());
                                ui.label(crate::theme::mono(ui, dur, 12.5).color(MUTED));
                            });

                            if !narrow {
                                row.col(|ui| {
                                    ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                    ui.add_space(12.0);
                                    ui.label(crate::theme::mono(ui, words_fixed(job).unwrap_or("—"), 12.5).color(MUTED));
                                });
                            }

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                ui.add_space(12.0);
                                status_cell(ui, job, narrow);
                            });

                            row.col(|ui| {
                                ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                                let own = egui::UiBuilder::new().scope_id(egui::Id::unique(("job", &job.id))).layout(Layout::right_to_left(Align::Center));
                                crate::focus::follow(ui, |ui| ui.scope_builder(own, |ui| {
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
                                        && components::icon_button(ui, 30.0, true, &format!("Delete {}", job.title), crate::paint::paint_trash)
                                            .on_hover_text("Delete…")
                                            .clicked()
                                    {
                                        action = QueueAction::DeleteJob(job.id.clone());
                                    }
                                }));
                            });
                        });
                    });
            });
        super::components::round_corners(ui, table.response.rect, 12, crate::theme::BG);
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

/// How many words the word packs corrected, which a finished job says in its stage.
fn words_fixed(job: &TranscriptionJobRecord) -> Option<&str> {
    let part = job.stage.split(" · ").find_map(|part| part.strip_suffix(" fixed"))?;
    part.split(' ').next().filter(|_| job.status == JobStatus::Completed)
}

/// The line under the status: what went wrong, or why the result isn't what one expects.
fn status_detail(job: &TranscriptionJobRecord) -> Option<Cow<'_, str>> {
    match job.status {
        JobStatus::Running | JobStatus::Queued => None,
        // A finished job can still carry a warning, such as a failed automatic export.
        _ if job.error.is_some() => job.error.as_deref().map(Cow::from),
        JobStatus::Completed if job.stage.ends_with("no speech found") => Some("No speech found".into()),
        JobStatus::Canceled if job.stage.starts_with("Interrupted") => {
            Some(format!("Interrupted when {} closed", crate::spec::app_name()).into())
        }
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
    assert_eq!((words_fixed(&job), status_detail(&job)), (None, None));
    job.stage = "Completed · no speech found".into();
    assert_eq!(status_detail(&job).as_deref(), Some("No speech found"));
    job.stage = "Completed · 3 words fixed".into();
    assert_eq!((words_fixed(&job), status_detail(&job)), (Some("3"), None), "it has its own column");
    job.stage = "Completed · 1 word fixed · 2 voices recognized".into();
    assert_eq!(words_fixed(&job), Some("1"));
    job.error = Some("Transcript saved. Auto-export failed: a.txt exists".into());
    assert_eq!((words_fixed(&job), status_detail(&job).as_deref()), (Some("1"), job.error.as_deref()));
    (job.status, job.error, job.stage) = (JobStatus::Canceled, None, "Interrupted on previous close".into());
    assert_eq!(status_detail(&job).as_deref(), Some("Interrupted when Verbatim closed"));
}

/// One small mark and a word; a progress bar while running; a second line when there is more to say.
fn status_cell(ui: &mut Ui, job: &TranscriptionJobRecord, narrow: bool) {
    let (word, color) = match job.status {
        JobStatus::Completed if job.error.is_some() => ("Done", YELLOW),
        JobStatus::Completed => ("Done", GREEN),
        JobStatus::Running => ("Running", accent()),
        JobStatus::Queued => ("Waiting", YELLOW),
        JobStatus::Failed => ("Failed", RED),
        JobStatus::Canceled => ("Canceled", MUTED),
    };
    let fixed = || words_fixed(job).filter(|_| narrow).map(|n| Cow::from(format!("{n} {} fixed", if n == "1" { "word" } else { "words" })));
    let detail = status_detail(job).or_else(fixed);
    let height = match (job.status, detail.as_deref()) {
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
            ui.add(egui::ProgressBar::new(job.progress.clamp(0.0, 1.0)).desired_width(size.x - 8.0).desired_height(5.0).fill(accent()));
            let text = format!("{:.0}%  ·  {}", job.progress * 100.0, short::stage(&job.stage));
            let shown = ui.add(egui::Label::new(RichText::new(text).size(11.5).color(MUTED)).truncate());
            if !job.stage.is_empty() {
                shown.on_hover_text(without_percentage(&job.stage));
            }
            return;
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
            if job.status == JobStatus::Completed {
                crate::paint::paint_check(ui.painter(), rect.center(), 11.0, color);
            } else {
                // The middle of the small letters is lower than that of the line.
                ui.painter().circle_filled(rect.center() + Vec2::new(0.0, 1.5), 3.5, color);
            }
            ui.label(RichText::new(word).font(FontId::new(12.5, FontFamily::Name(SEMIBOLD_FONT.into()))).color(color));
        });
        if let Some(err) = detail.as_deref() {
            let width = ui.painter().layout_no_wrap(err.to_owned(), FontId::proportional(11.5), MUTED).size().x;
            let shown = if width <= ui.available_width() { err } else { short::reason(err) };
            ui.add(egui::Label::new(RichText::new(shown).size(11.5).color(MUTED)).truncate()).on_hover_text(err);
        }
    });
}

/// Some stages end in how far they are themselves, `(30%)`. The number before them is about the
/// whole job, and two would only puzzle.
fn without_percentage(stage: &str) -> &str {
    let own = |inside: &str| inside.strip_suffix("%)").is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit() || c == '.'));
    match stage.rsplit_once('(') {
        Some((before, inside)) if own(inside) => before.trim_end(),
        _ => stage,
    }
}

#[test]
fn a_stage_leaves_out_its_own_percentage_only() {
    assert_eq!(without_percentage("Transcribing chunk 3/9 (30%)"), "Transcribing chunk 3/9");
    for stage in ["Identifying speakers (3/9)", "Reading 100% wool.wav", "Saving", "(%)"] {
        assert_eq!(without_percentage(stage), stage);
    }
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
