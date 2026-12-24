use crate::focus::Following;
use crate::project::export::{render_text, resize_rows, ExportFormat, ExportOptions};
use crate::project::Project;
use crate::theme::{
    muted, panel_frame, primary_button, secondary_button, semibold, INK, MUTED, YELLOW,
};
use crate::ui::components;
use egui::{Align, Color32, CornerRadius, Layout, RichText, ScrollArea, Stroke, Ui, Vec2};

pub enum ExportViewAction {
    None,
    GoToAddAudio,
    StatusMessage(String),
    /// Save the export in this file.
    Save(std::path::PathBuf),
}

/// The name Save Export suggests: the title without what Windows doesn't allow in one.
fn suggested_name(title: &str) -> String {
    let name: String = title.chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { '-' } else { c }).collect();
    // Room for the folder it goes to. Windows drops dots and spaces at the end by itself.
    let name: String = name.trim().chars().take(150).collect();
    let name = name.trim_end_matches(['.', ' ']);
    // Devices, also with something after a dot.
    let first = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let device = matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || first.strip_prefix("COM").or(first.strip_prefix("LPT")).is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| "0123456789¹²³".contains(c)));
    match name {
        "" => "transcript".into(),
        _ if device => format!("{first}_{}", &name[first.len()..]),
        _ => name.into(),
    }
}

#[test]
fn an_export_gets_a_name_windows_takes() {
    let dir = tempfile::tempdir().unwrap();
    for (title, name) in [
        ("Call 10:30 A/B?", "Call 10-30 A-B-"), ("Bread · Hour", "Bread · Hour"), ("Notes...", "Notes"), (" . ", "transcript"), ("", "transcript"),
        ("Aux", "AUX_"), ("com1.old", "COM1_.old"), ("Console", "Console"), ("a\tb", "a-b"),
    ] {
        assert_eq!(suggested_name(title), name, "{title:?}");
        let file = dir.path().join(format!("{name}.txt"));
        std::fs::write(&file, "x").unwrap();
        assert!(std::fs::read_dir(dir.path()).unwrap().flatten().any(|e| e.path() == file), "{name:?}");
    }
    assert!(suggested_name(&"é".repeat(400)).chars().count() == 150);
}

pub fn show_export_view(
    ui: &mut Ui,
    opts: &mut ExportOptions,
    project: Option<&Project>,
) -> ExportViewAction {
    let mut action = ExportViewAction::None;

    let Some(proj) = project else {
        components::empty_state(
            ui,
            "No Project Ready to Export",
            "Transcribe a recording or open an existing project first, then return here to export.",
            |ui| {
                if ui.add(primary_button("New Project")).clicked() {
                    action = ExportViewAction::GoToAddAudio;
                }
            },
        );
        return action;
    };

    components::page_header(ui, &format!("Export · {}", proj.title), None, |ui| {
        ui.label(
            crate::theme::mono(ui, components::count(proj.rows.len(), "line"), 12.5)
                .color(MUTED),
        );
    });

    let unnamed = proj.names.len().saturating_sub(proj.named_speaker_count());
    if unnamed > 0 {
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "{} {} no name yet. You can name them in Review, or export as it is.",
                components::count(unnamed, "speaker"),
                if unnamed == 1 { "has" } else { "have" }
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
                    ui.set_height(card_h - 34.0);
                    // Pinned to the bottom, so a small window scrolls the options and never hides Save Export.
                    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                        let file_name = format!("{}.{}", suggested_name(&proj.title), opts.format.extension());
                        let save_clicked = crate::focus::later(ui, "save export", |ui| ui
                            .allocate_ui_with_layout(
                                Vec2::new(ui.available_width(), 38.0),
                                Layout::centered_and_justified(egui::Direction::LeftToRight),
                                |ui| ui.add(primary_button("Save Export")).clicked(),
                            )
                            .inner);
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
                                ui.add(egui::Label::new(crate::theme::mono(ui, &file_name, 12.5).color(INK)).truncate());
                                let spk_str = if dups > 0 {
                                    format!(
                                        "{} · {}",
                                        components::count(proj.names.len(), "voice"),
                                        components::count(unique_speakers.len(), "unique name")
                                    )
                                } else {
                                    components::count(unique_speakers.len(), "speaker")
                                };
                                ui.label(
                                    RichText::new(format!(
                                        "≈ {} KB · {} · {}",
                                        est_kb,
                                        components::count(proj.rows.len(), "line"),
                                        spk_str
                                    ))
                                    .size(12.0)
                                    .color(crate::theme::INK_3),
                                );
                            });
                        if save_clicked {
                            let ext = opts.format.extension();
                            if let Some(dest) = crate::file_dialog()
                                .set_file_name(&file_name)
                                .add_filter(opts.format.label(), &[ext])
                                .save_file()
                            {
                                action = ExportViewAction::Save(dest);
                            }
                        }
                        ui.add_space(8.0);
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            // The first of the formats starts below the heading, one every 42 points. A list
                            // that would end in the first pixels of the next one ends before it.
                            let height = ui.available_height();
                            let formats = height - 33.0;
                            let peek = if formats < 42.0 * ExportFormat::ALL.len() as f32 { formats.rem_euclid(42.0) } else { 0.0 };
                            let height = if peek < 16.0 { height - peek } else { height };
                            ScrollArea::vertical().id_salt("export_options").max_height(height)
                                // Always there, as some formats have more below them and the rows would get narrower.
                                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                                .auto_shrink([false, false]).show_following(ui, |ui| {
                            ui.label(semibold("Format").color(INK));
                            ui.add_space(8.0);

                            for &fmt in ExportFormat::ALL {
                                let selected = opts.format == fmt;
                                let (row_rect, resp) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 34.0),
                                    egui::Sense::click(),
                                );
                                crate::focus::chosen(&resp, egui::Role::RadioButton, selected, fmt.label());
                                let p = ui.painter();
                                let fill = if selected {
                                    crate::theme::row_selected()
                                } else if resp.hovered() {
                                    crate::theme::ROW_HOVER
                                } else {
                                    Color32::TRANSPARENT
                                };
                                let stroke = if selected {
                                    Stroke::new(1.0_f32, crate::theme::active_stroke())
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
                                let ext = crate::theme::mono_galley(ui, format!(".{}", fmt.extension()), 11.5, crate::theme::INK_3);
                                let at = egui::pos2(row_rect.right() - 10.0, row_rect.center().y);
                                p.galley(egui::Align2::RIGHT_CENTER.anchor_size(at, ext.size()).min, ext, crate::theme::INK_3);
                                if resp.clicked() {
                                    opts.format = fmt;
                                }
                            }

                            ui.add_space(14.0);
                            ui.label(semibold("Content").color(INK));
                            ui.add_space(8.0);
                            crate::theme::styled_checkbox(ui, &mut opts.include_speakers, "Include Speaker Names");
                            ui.add_space(4.0);
                            let is_sub = matches!(opts.format, ExportFormat::Srt | ExportFormat::Vtt);
                            ui.add_enabled_ui(!is_sub, |ui| {
                                let mut always = true;
                                let times = crate::theme::styled_checkbox(
                                    ui,
                                    if is_sub { &mut always } else { &mut opts.include_timestamps },
                                    "Include Timestamps",
                                )
                                .on_disabled_hover_text("Subtitles always include timestamps");
                                if opts.format == ExportFormat::Json {
                                    times.on_hover_text(format!("{} can only open the file again with timestamps", crate::spec::app_name()));
                                }
                            });
                            if opts.format == ExportFormat::Csv {
                                ui.add_space(8.0);
                                ui.label(muted("Text that starts with = + - or @ gets an apostrophe in front, so a spreadsheet doesn't run it as a formula."));
                            }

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
                                        ).accessible_name("Most Characters");
                                        ui.add_space(8.0);
                                        ui.label(muted("Max Secs"));
                                        ui.add(
                                            egui::DragValue::new(&mut opts.max_cue_duration_secs)
                                                .range(1.5..=15.0)
                                                .speed(0.2),
                                        ).accessible_name("Most Seconds");
                                    });
                                }
                            }
                            });
                            crate::focus::place(ui, "save export");
                        });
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
                                if crate::this_pc::copy(preview) {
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
                        .show_following(ui, |ui| {
                            ui.label(
                                crate::theme::mono(ui, preview_text, 12.5)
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

    render_text(proj, &source_rows, opts)
}

/// The preview shows the names and times that the file holds, and only those.
#[test]
fn json_preview_shows_what_the_file_holds() {
    let mut p = Project::new_empty("Call".into());
    p.names = vec!["Secretname".into()].into();
    p.rows.push(crate::project::TranscriptRow { start: 1.0, end: 2.0, text: "hi".into(), speaker: 0, source: "audio".into(), needs_review: false, words: vec![] });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.json");
    for ticked in [true, false] {
        let opts = ExportOptions { format: ExportFormat::Json, include_speakers: ticked, include_timestamps: ticked, ..Default::default() };
        crate::project::export::export_project(&p, &path, &opts).unwrap();
        let file = std::fs::read_to_string(&path).unwrap();
        assert_eq!(file.contains("Secretname"), ticked);
        assert_eq!(file, build_preview_text(&p, &opts, 30));
    }
}
