use crate::project::export::{export_project, resize_rows, ExportFormat, ExportOptions};
use crate::project::{format_srt_timestamp, format_timestamp, format_vtt_timestamp, Project};
use crate::theme::{
    muted, panel_frame, primary_button, secondary_button, section_title, semibold, BORDER, INK,
    MUTED, PURPLE, YELLOW,
};
use egui::{Align, Color32, CornerRadius, Layout, Margin, RichText, ScrollArea, Stroke, Ui, Vec2};

pub enum ExportViewAction {
    None,
    GoToAddAudio,
    StatusMessage(String),
}

pub fn show_export_view(
    ui: &mut Ui,
    opts: &mut ExportOptions,
    project: Option<&Project>,
) -> ExportViewAction {
    let mut action = ExportViewAction::None;

    let Some(proj) = project else {
        panel_frame().show(ui, |ui| {
            let avail = ui.available_size();
            ui.allocate_ui_with_layout(
                avail,
                Layout::centered_and_justified(egui::Direction::TopDown),
                |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(section_title("No Project Ready to Export"));
                        ui.add_space(6.0);
                        ui.label(muted(
                            "Transcribe a recording or open an existing project first, then return here to export.",
                        ));
                        ui.add_space(14.0);
                        if ui.add(primary_button("Go to Add Audio")).clicked() {
                            action = ExportViewAction::GoToAddAudio;
                        }
                    });
                },
            );
        });
        return action;
    };

    ui.horizontal(|ui| {
        ui.label(crate::theme::page_title(&format!("Export · {}", proj.title)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{} lines", proj.rows.len()))
                    .monospace()
                    .size(12.5)
                    .color(MUTED),
            );
        });
    });

    let unnamed = proj.names.len().saturating_sub(proj.named_speaker_count());
    if unnamed > 0 {
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "{unnamed} speaker(s) still use default Voice numbers. You can rename them in Review or export as-is."
            ))
            .size(12.5)
            .color(YELLOW),
        );
    }

    ui.add_space(12.0);

    // Flattened two-column layout (no nested outer panel!)
    let avail = ui.available_size();
    let left_w = (avail.x * 0.42).clamp(320.0, 440.0);
    let right_w = (avail.x - left_w - 16.0).max(320.0);
    let card_h = (avail.y - 12.0).max(260.0);

    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;

        // Left: Export Settings
        ui.allocate_ui_with_layout(
            Vec2::new(left_w, card_h),
            Layout::top_down(Align::Min),
            |ui| {
                panel_frame().show(ui, |ui| {
                    ui.set_width(left_w - 34.0);
                    ui.set_min_height(card_h - 34.0);
                    ui.label(semibold("Format").color(INK));
                    ui.add_space(8.0);

                    for &fmt in ExportFormat::ALL {
                        let selected = opts.format == fmt;
                        let (row_rect, resp) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 34.0),
                            egui::Sense::click(),
                        );
                        let p = ui.painter();
                        let fill = if selected {
                            crate::theme::ROW_SELECTED
                        } else if resp.hovered() {
                            crate::theme::ROW_HOVER
                        } else {
                            Color32::TRANSPARENT
                        };
                        let stroke = if selected {
                            Stroke::new(1.0_f32, crate::theme::ACTIVE_STROKE)
                        } else {
                            Stroke::NONE
                        };
                        p.rect(row_rect, 8.0, fill, stroke, egui::StrokeKind::Inside);
                        crate::paint::paint_radio(
                            p,
                            egui::pos2(row_rect.left() + 14.0, row_rect.center().y),
                            selected,
                            resp.hovered(),
                        );
                        let name_only = fmt
                            .label()
                            .split(" (.")
                            .next()
                            .unwrap_or(fmt.label());
                        p.text(
                            egui::pos2(row_rect.left() + 30.0, row_rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            name_only,
                            egui::FontId::new(
                                13.5,
                                egui::FontFamily::Name(crate::theme::SEMIBOLD_FONT.into()),
                            ),
                            if selected { INK } else { MUTED },
                        );
                        p.text(
                            egui::pos2(row_rect.right() - 10.0, row_rect.center().y),
                            egui::Align2::RIGHT_CENTER,
                            format!(".{}", fmt.extension()),
                            egui::FontId::monospace(11.5),
                            crate::theme::INK_3,
                        );
                        if resp.clicked() {
                            opts.format = fmt;
                        }
                    }

                    ui.add_space(14.0);
                    ui.label(semibold("Content").color(INK));
                    ui.add_space(8.0);
                    crate::theme::styled_checkbox(
                        ui,
                        &mut opts.include_speakers,
                        "Include Speaker Names",
                    );
                    ui.add_space(4.0);
                    let is_sub = matches!(opts.format, ExportFormat::Srt | ExportFormat::Vtt);
                    ui.add_enabled_ui(!is_sub, |ui| {
                        crate::theme::styled_checkbox(
                            ui,
                            &mut opts.include_timestamps,
                            "Include Timestamps",
                        )
                        .on_disabled_hover_text("SRT and VTT always include cue timestamps");
                    });

                    if is_sub {
                        ui.add_space(12.0);
                        ui.label(semibold("Subtitle Resizer").color(INK));
                        ui.add_space(6.0);
                        crate::theme::styled_checkbox(
                            ui,
                            &mut opts.resize_subtitles,
                            "Split long lines into subtitle cues",
                        );
                        if opts.resize_subtitles {
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.label(muted("Max Chars"));
                                ui.add(
                                    egui::DragValue::new(&mut opts.max_chars_per_cue)
                                        .range(24..=160),
                                );
                                ui.add_space(8.0);
                                ui.label(muted("Max Secs"));
                                ui.add(
                                    egui::DragValue::new(&mut opts.max_cue_duration_secs)
                                        .range(1.5..=15.0)
                                        .speed(0.2),
                                );
                            });
                        }
                    }

                    // Pinned bottom summary box + Save Export button (eliminates dead bottom void!)
                    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                        let save_clicked = ui
                            .allocate_ui_with_layout(
                                Vec2::new(ui.available_width(), 38.0),
                                Layout::centered_and_justified(egui::Direction::LeftToRight),
                                |ui| ui.add(primary_button("Save Export")).clicked(),
                            )
                            .inner;
                        ui.add_space(10.0);
                        egui::Frame::new()
                            .fill(crate::theme::SURFACE_SUNKEN)
                            .stroke(Stroke::new(1.0_f32, crate::theme::BORDER))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(egui::Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let est_kb = (proj
                                    .rows
                                    .iter()
                                    .map(|r| r.text.len() + 24)
                                    .sum::<usize>()
                                    / 1024)
                                    .max(1);
                                let clean_filename = proj.title.replace('·', "-");
                                let unique_speakers: std::collections::HashSet<String> = proj
                                    .names
                                    .iter()
                                    .enumerate()
                                    .map(|(i, n)| {
                                        let t = n.trim().to_lowercase();
                                        if t.is_empty() {
                                            format!("voice_{i}")
                                        } else {
                                            t
                                        }
                                    })
                                    .collect();
                                let dups = proj.names.len().saturating_sub(unique_speakers.len());
                                ui.label(
                                    RichText::new(format!(
                                        "{}.{}",
                                        clean_filename,
                                        opts.format.extension()
                                    ))
                                    .monospace()
                                    .size(12.5)
                                    .color(INK),
                                );
                                let spk_str = if dups > 0 {
                                    format!(
                                        "{} voices · {} unique names",
                                        proj.names.len(),
                                        unique_speakers.len()
                                    )
                                } else {
                                    format!("{} speakers", unique_speakers.len())
                                };
                                ui.label(
                                    RichText::new(format!(
                                        "≈ {} KB · {} lines · {}",
                                        est_kb,
                                        proj.rows.len(),
                                        spk_str
                                    ))
                                    .size(12.0)
                                    .color(crate::theme::INK_3),
                                );
                            });
                        if save_clicked {
                            let safe_base: String = proj
                                .title
                                .chars()
                                .map(|c| if "\\/:*?\"<>|".contains(c) { '-' } else { c })
                                .collect();
                            let ext = opts.format.extension();
                            if let Some(dest) = rfd::FileDialog::new()
                                .set_file_name(format!("{safe_base}.{ext}"))
                                .add_filter(opts.format.label(), &[ext])
                                .save_file()
                            {
                                match export_project(proj, &dest, opts) {
                                    Ok(()) => {
                                        action = ExportViewAction::StatusMessage(format!(
                                            "Exported {} lines -> {}",
                                            proj.rows.len(),
                                            dest.display()
                                        ));
                                    }
                                    Err(e) => {
                                        action = ExportViewAction::StatusMessage(format!(
                                            "Export failed: {e}"
                                        ));
                                    }
                                }
                            }
                        }
                    });
                });
            },
        );

        // Right: Live Formatted Preview
        ui.allocate_ui_with_layout(
            Vec2::new(right_w, card_h),
            Layout::top_down(Align::Min),
            |ui| {
                panel_frame().show(ui, |ui| {
                    ui.set_width(right_w - 34.0);
                    ui.set_min_height(card_h - 34.0);
                    ui.horizontal(|ui| {
                        ui.label(semibold("Preview · First 30 Lines").color(INK));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    secondary_button("Copy Preview")
                                        .min_size(Vec2::new(0.0, 28.0)),
                                )
                                .clicked()
                            {
                                let preview = build_preview_text(proj, opts, 30);
                                if let Ok(mut cb) = arboard::Clipboard::new() {
                                    let _ = cb.set_text(preview);
                                    action = ExportViewAction::StatusMessage(
                                        "Copied 30-line preview to clipboard.".to_string(),
                                    );
                                }
                            }
                        });
                    });
                    ui.add_space(8.0);
                    let preview_text = build_preview_text(proj, opts, 30);
                    ScrollArea::vertical()
                        .id_salt("export_preview_scroll")
                        .max_height((card_h - 104.0).max(160.0))
                        .auto_shrink([false, false])
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(preview_text)
                                    .monospace()
                                    .size(12.5)
                                    .color(INK),
                            );
                        });
                });
            },
        );
    });

    action
}

fn build_preview_text(proj: &Project, opts: &ExportOptions, limit: usize) -> String {
    let source_rows = if opts.resize_subtitles
        && matches!(opts.format, ExportFormat::Srt | ExportFormat::Vtt)
    {
        resize_rows(
            &proj.rows[..proj.rows.len().min(limit)],
            opts.max_chars_per_cue,
            opts.max_cue_duration_secs,
        )
    } else {
        proj.rows.iter().take(limit).cloned().collect()
    };

    let mut out = String::new();
    match opts.format {
        ExportFormat::Srt => {
            for (i, r) in source_rows.iter().enumerate() {
                out.push_str(&format!(
                    "{}\n{} --> {}\n",
                    i + 1,
                    format_srt_timestamp(r.start),
                    format_srt_timestamp(r.end.max(r.start + 0.1))
                ));
                if opts.include_speakers {
                    out.push_str(&format!("{}: ", proj.speaker_label(r.speaker)));
                }
                out.push_str(&r.text);
                out.push_str("\n\n");
            }
        }
        ExportFormat::Vtt => {
            out.push_str("WEBVTT\n\n");
            for r in &source_rows {
                out.push_str(&format!(
                    "{} --> {}\n",
                    format_vtt_timestamp(r.start),
                    format_vtt_timestamp(r.end.max(r.start + 0.1))
                ));
                if opts.include_speakers {
                    out.push_str(&format!("<v {}>", proj.speaker_label(r.speaker)));
                }
                out.push_str(&r.text);
                out.push_str("\n\n");
            }
        }
        ExportFormat::Markdown => {
            out.push_str(&format!("# {}\n\n", proj.title));
            for r in &source_rows {
                if opts.include_timestamps {
                    out.push_str(&format!("`{}` ", format_timestamp(r.start)));
                }
                if opts.include_speakers {
                    out.push_str(&format!("**{}:** ", proj.speaker_label(r.speaker)));
                }
                out.push_str(&r.text);
                out.push_str("\n\n");
            }
        }
        _ => {
            for r in &source_rows {
                if opts.include_timestamps {
                    out.push_str(&format!("[{}] ", format_timestamp(r.start)));
                }
                if opts.include_speakers {
                    out.push_str(&format!("{}: ", proj.speaker_label(r.speaker)));
                }
                out.push_str(&r.text);
                out.push('\n');
            }
        }
    }
    out
}
