use crate::audio::{
    builtin_decodable_tracks, default_track_selection, find_ffmpeg, probe_audio_tracks,
    AudioTrackInfo,
};
use crate::engines::{language_label, LANGUAGES};
use crate::models::{catalog, list_custom_ggml_models, AsrBackend};
use crate::project::export::{export_project, ExportFormat, ExportOptions};
use crate::project::{format_timestamp, Project};
use crate::storage::{AppSettings, TranscriptionJobRecord};
use crate::theme::{
    muted, primary_button, secondary_button, semibold, BORDER, INK, PANEL,
};
use egui::{Align, Color32, Context, CornerRadius, Layout, Margin, RichText, Stroke, TextEdit, Vec2, Window};
use std::path::PathBuf;

pub struct NewTranscriptionDialog {
    pub open: bool,
    pub files: Vec<PathBuf>,
    pub title: String,
    pub tracks: Vec<AudioTrackInfo>,
    pub audio_track: usize,
    pub mic_track: Option<usize>,
    pub mic_label: String,
    pub backend: AsrBackend,
    pub model_id: String,
    pub language: String,
    pub translate: bool,
    pub diarize: bool,
    pub speaker_count: usize,
    pub use_vad: bool,
    pub initial_prompt: String,
    pub ffmpeg_available: bool,
    /// Per file, per track: whether the built-in decoder can read it.
    /// Only filled when FFmpeg isn't available.
    pub builtin_support: Vec<Vec<bool>>,
}

impl NewTranscriptionDialog {
    pub fn open_for_files(files: Vec<PathBuf>, settings: &AppSettings) -> Self {
        let title = files
            .first()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled Recording")
            .to_string();

        let tracks = if files.len() == 1 {
            probe_audio_tracks(&files[0], &settings.ffmpeg_override)
        } else {
            vec![AudioTrackInfo {
                index: 0,
                title: "Default Track".to_string(),
                codec: String::new(),
                channels: 2,
                bitrate_kbps: 0,
                language: String::new(),
                is_default: true,
            }]
        };

        let (audio_track, mic_track) = default_track_selection(&tracks);

        let ffmpeg_available = find_ffmpeg(&settings.ffmpeg_override).is_some();
        let builtin_support = if ffmpeg_available {
            Vec::new()
        } else {
            files.iter().map(|p| builtin_decodable_tracks(p)).collect()
        };

        Self {
            open: true,
            files,
            title,
            tracks,
            audio_track,
            mic_track,
            mic_label: settings.default_mic_name.clone(),
            backend: settings.default_backend,
            model_id: settings.default_model_id.clone(),
            language: settings.default_language.clone(),
            translate: false,
            diarize: settings.diarize_by_default || false,
            speaker_count: 0,
            use_vad: settings.use_vad_by_default,
            initial_prompt: settings.default_initial_prompt.clone(),
            ffmpeg_available,
            builtin_support,
        }
    }

    /// True when a chosen track can only be read with FFmpeg, and FFmpeg isn't available.
    fn needs_ffmpeg(&self) -> bool {
        if self.ffmpeg_available {
            return false;
        }
        let readable = |file: usize, track: usize| {
            self.builtin_support
                .get(file)
                .and_then(|tracks| tracks.get(track))
                .copied()
                .unwrap_or(false)
        };
        if self.files.len() == 1 {
            !readable(0, self.audio_track) || self.mic_track.is_some_and(|m| !readable(0, m))
        } else {
            (0..self.files.len()).any(|f| !readable(f, 0))
        }
    }

    pub fn show(&mut self, ctx: &Context, settings: &AppSettings) -> Option<Vec<TranscriptionJobRecord>> {
        if !self.open {
            return None;
        }
        let mut submitted = None;
        let mut should_close = false;

        // Dim backdrop matching Web App Styling.css dialog::backdrop (#05060bbd)
        let screen = ctx.screen_rect();
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Middle,
            egui::Id::new("new_job_backdrop"),
        ))
        .rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(5, 6, 11, 189));

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.open = false;
            return None;
        }

        Window::new("New Transcription")
            // Above the dimmed backdrop, which shares the Middle layer order.
            .order(egui::Order::Foreground)
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .fixed_size(Vec2::new(540.0, 0.0))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0, Color32::from_rgb(0x39, 0x3a, 0x46)))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                ui.label(crate::theme::section_title("New Transcription"));
                ui.add_space(4.0);
                let file_summary = if self.files.len() == 1 {
                    self.files[0]
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Selected file")
                        .to_string()
                } else {
                    format!("{} files queued for batch transcription", self.files.len())
                };
                ui.label(muted(file_summary));
                if self.needs_ffmpeg() {
                    let warning = if self.files.len() == 1 {
                        "Verbatim needs FFmpeg to read this audio. Download it from Models → Video Support, then try again."
                    } else {
                        "Some of these files need FFmpeg to read their audio. Download it from Models → Video Support, then try again."
                    };
                    ui.add_space(8.0);
                    ui.label(RichText::new(warning).color(crate::theme::YELLOW));
                }
                ui.add_space(12.0);

                egui::Grid::new("new_job_grid")
                    .num_columns(2)
                    .spacing([14.0, 10.0])
                    .show(ui, |ui| {
                        if self.files.len() == 1 {
                            ui.label(semibold("Project Title"));
                            ui.add_sized(
                                [340.0, 32.0],
                                TextEdit::singleline(&mut self.title)
                                    .margin(Margin::symmetric(8, 6)),
                            );
                            ui.end_row();
                        }

                        // Multi-track picker (exact VoiceDesk workflow for OBS recordings!)
                        if self.tracks.len() > 1 {
                            ui.label(semibold("Call / Main Audio"));
                            let main_lbl = self
                                .tracks
                                .get(self.audio_track)
                                .map(|t| t.display_label())
                                .unwrap_or_else(|| "Track 1".to_string());
                            egui::ComboBox::from_id_salt("dlg_main_track")
                                .width(340.0)
                                .selected_text(main_lbl)
                                .show_ui(ui, |ui| {
                                    for t in &self.tracks {
                                        ui.selectable_value(
                                            &mut self.audio_track,
                                            t.index,
                                            t.display_label(),
                                        );
                                    }
                                });
                            ui.end_row();

                            ui.label(semibold("Separate Mic Track"));
                            let mic_lbl = match self.mic_track {
                                None => "None · voices mixed together".to_string(),
                                Some(idx) => self
                                    .tracks
                                    .get(idx)
                                    .map(|t| t.display_label())
                                    .unwrap_or_else(|| format!("Track {}", idx + 1)),
                            };
                            egui::ComboBox::from_id_salt("dlg_mic_track")
                                .width(340.0)
                                .selected_text(mic_lbl)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.mic_track,
                                        None,
                                        "None · voices mixed together",
                                    );
                                    for t in &self.tracks {
                                        if t.index != self.audio_track {
                                            ui.selectable_value(
                                                &mut self.mic_track,
                                                Some(t.index),
                                                t.display_label(),
                                            );
                                        }
                                    }
                                });
                            ui.end_row();

                            if self.mic_track.is_some() {
                                ui.label(semibold("Mic Speaker Name"));
                                ui.add_sized(
                                    [220.0, 32.0],
                                    TextEdit::singleline(&mut self.mic_label)
                                        .hint_text("e.g. Me")
                                        .margin(Margin::symmetric(8, 6)),
                                );
                                ui.end_row();
                            }
                        }

                        ui.label(semibold("Engine"));
                        egui::ComboBox::from_id_salt("dlg_backend")
                            .width(340.0)
                            .selected_text(self.backend.label())
                            .show_ui(ui, |ui| {
                                for &b in AsrBackend::ALL {
                                    if ui.selectable_value(&mut self.backend, b, b.label()).changed()
                                    {
                                        if let Some(first) = catalog()
                                            .into_iter()
                                            .find(|m| m.backend == Some(b))
                                        {
                                            self.model_id = first.id.to_string();
                                        }
                                    }
                                }
                            });
                        ui.end_row();

                        if self.backend != AsrBackend::OpenAiApi {
                            ui.label(semibold("Model"));
                            let matching: Vec<_> = catalog()
                                .into_iter()
                                .filter(|m| m.backend == Some(self.backend))
                                .collect();
                            let customs = if self.backend == AsrBackend::WhisperCpp {
                                list_custom_ggml_models()
                            } else {
                                Vec::new()
                            };
                            let cur_label = matching
                                .iter()
                                .find(|m| m.id == self.model_id)
                                .map(|m| m.name.to_string())
                                .unwrap_or_else(|| self.model_id.clone());
                            egui::ComboBox::from_id_salt("dlg_model")
                                .width(340.0)
                                .selected_text(cur_label)
                                .show_ui(ui, |ui| {
                                    for m in &matching {
                                        let suffix = if crate::models::is_model_installed(m) {
                                            ""
                                        } else {
                                            " (Download in Models)"
                                        };
                                        ui.selectable_value(
                                            &mut self.model_id,
                                            m.id.to_string(),
                                            format!("{}{}", m.name, suffix),
                                        );
                                    }
                                    for (cname, _) in &customs {
                                        ui.selectable_value(
                                            &mut self.model_id,
                                            format!("custom:{cname}"),
                                            format!("Custom: {cname}"),
                                        );
                                    }
                                });
                            ui.end_row();
                        } else {
                            ui.label(semibold("Privacy"));
                            ui.label("Audio and prompt go to the active API profile.");
                            ui.end_row();
                        }

                        ui.label(semibold("Language & Task"));
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("dlg_lang")
                                .width(155.0)
                                .selected_text(language_label(&self.language))
                                .show_ui(ui, |ui| {
                                    for &(code, lbl) in LANGUAGES {
                                        ui.selectable_value(
                                            &mut self.language,
                                            code.to_string(),
                                            lbl,
                                        );
                                    }
                                });
                            ui.checkbox(&mut self.translate, "Translate to English");
                        });
                        ui.end_row();

                        ui.label(semibold("Voice Identification"));
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut self.diarize, "Separate Speakers");
                            if self.diarize {
                                ui.add_space(8.0);
                                ui.label(muted("Total Voices (0=Auto):"));
                                ui.add(egui::DragValue::new(&mut self.speaker_count).range(0..=20));
                            }
                        });
                        ui.end_row();

                        ui.label(semibold("Initial Prompt"));
                        ui.add_sized(
                            [340.0, 32.0],
                            TextEdit::singleline(&mut self.initial_prompt)
                                .hint_text("Optional custom terms, hero names, or acronyms...")
                                .margin(Margin::symmetric(8, 6)),
                        );
                        ui.end_row();

                        ui.label(semibold("Voice Activity"));
                        ui.checkbox(&mut self.use_vad, "Trim silence with VAD (prevents hallucinations)");
                        ui.end_row();
                    });

                ui.add_space(16.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(primary_button("Start Transcription").min_size(Vec2::new(150.0, 36.0)))
                        .clicked()
                    {
                        let mut jobs = Vec::new();
                        for (idx, file) in self.files.iter().enumerate() {
                            let job_title = if self.files.len() == 1 && !self.title.trim().is_empty() {
                                self.title.trim().to_string()
                            } else {
                                file.file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or(&format!("Recording {}", idx + 1))
                                    .to_string()
                            };
                            let mut job = TranscriptionJobRecord::new(
                                job_title,
                                file.to_string_lossy().to_string(),
                                settings,
                            );
                            job.backend = self.backend;
                            job.model_id = self.model_id.clone();
                            job.language = self.language.clone();
                            job.task_translate = self.translate;
                            job.diarize = self.diarize;
                            job.speaker_count = self.speaker_count;
                            job.audio_track = self.audio_track;
                            job.mic_track = self.mic_track;
                            job.mic_label = self.mic_label.clone();
                            job.use_vad = self.use_vad;
                            job.initial_prompt = self.initial_prompt.clone();
                            jobs.push(job);
                        }
                        submitted = Some(jobs);
                        should_close = true;
                    }
                    if ui
                        .add(secondary_button("Cancel").min_size(Vec2::new(90.0, 36.0)))
                        .clicked()
                    {
                        should_close = true;
                    }
                });
            });

        if should_close {
            self.open = false;
        }
        submitted
    }
}

pub struct VoiceCountDialog {
    pub open: bool,
    pub count: usize,
}

impl Default for VoiceCountDialog {
    fn default() -> Self {
        Self { open: false, count: 0 }
    }
}

impl VoiceCountDialog {
    pub fn show(&mut self, ctx: &Context) -> Option<usize> {
        if !self.open {
            return None;
        }
        let mut result = None;
        let mut close = false;

        Window::new("Rebuild Voice Groups")
            .collapsible(false)
            .resizable(false)
            .fixed_size(Vec2::new(430.0, 0.0))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0, Color32::from_rgb(0x39, 0x3a, 0x46)))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                ui.label(muted(
                    "Count everyone who speaks in this recording (including your separate mic if present). Use 0 for automatic voice clustering. Re-clustering uses cached voice prints when available.",
                ));
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.label(semibold("Total Speakers (0 = Auto):"));
                    ui.add(egui::DragValue::new(&mut self.count).range(0..=20));
                });
                ui.add_space(18.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(primary_button("Rebuild Voices").min_size(Vec2::new(130.0, 36.0)))
                        .clicked()
                    {
                        result = Some(self.count);
                        close = true;
                    }
                    if ui
                        .add(secondary_button("Cancel").min_size(Vec2::new(86.0, 36.0)))
                        .clicked()
                    {
                        close = true;
                    }
                });
            });

        if close {
            self.open = false;
        }
        result
    }
}

pub struct ExportDialog {
    pub open: bool,
    pub opts: ExportOptions,
}

impl Default for ExportDialog {
    fn default() -> Self {
        Self {
            open: false,
            opts: ExportOptions::default(),
        }
    }
}

impl ExportDialog {
    pub fn show(&mut self, ctx: &Context, project: Option<&Project>) -> Option<String> {
        if !self.open {
            return None;
        }
        let Some(proj) = project else {
            self.open = false;
            return None;
        };

        let mut status_msg = None;
        let mut close = false;

        Window::new("Export Transcript")
            .collapsible(false)
            .resizable(false)
            .fixed_size(Vec2::new(500.0, 0.0))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0, Color32::from_rgb(0x39, 0x3a, 0x46)))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                let unnamed = proj.names.len().saturating_sub(proj.named_speaker_count());
                if unnamed > 0 {
                    ui.label(
                        RichText::new(format!(
                            "Note: {unnamed} speaker(s) still have default Voice numbers."
                        ))
                        .size(12.5)
                        .color(Color32::from_rgb(0xff, 0xda, 0x54)),
                    );
                    ui.add_space(8.0);
                }

                egui::Grid::new("export_grid")
                    .num_columns(2)
                    .spacing([14.0, 10.0])
                    .show(ui, |ui| {
                        ui.label(semibold("Format"));
                        egui::ComboBox::from_id_salt("export_fmt_combo")
                            .width(290.0)
                            .selected_text(self.opts.format.label())
                            .show_ui(ui, |ui| {
                                for &fmt in ExportFormat::ALL {
                                    ui.selectable_value(&mut self.opts.format, fmt, fmt.label());
                                }
                            });
                        ui.end_row();

                        ui.label(semibold("Include"));
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut self.opts.include_speakers, "Speaker Names");
                            ui.checkbox(&mut self.opts.include_timestamps, "Timestamps");
                        });
                        ui.end_row();

                        if matches!(self.opts.format, ExportFormat::Srt | ExportFormat::Vtt) {
                            ui.label(semibold("Subtitle Resizer"));
                            ui.checkbox(
                                &mut self.opts.resize_subtitles,
                                "Split long lines into subtitle cues",
                            );
                            ui.end_row();
                            if self.opts.resize_subtitles {
                                ui.label(muted("Max Chars / Secs"));
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::DragValue::new(&mut self.opts.max_chars_per_cue)
                                            .range(24..=160)
                                            .suffix(" chars"),
                                    );
                                    ui.add(
                                        egui::DragValue::new(&mut self.opts.max_cue_duration_secs)
                                            .range(1.5..=15.0)
                                            .speed(0.2)
                                            .suffix(" s"),
                                    );
                                });
                                ui.end_row();
                            }
                        }
                    });

                ui.add_space(10.0);
                ui.label(muted("Preview"));
                egui::Frame::new()
                    .fill(Color32::from_rgb(0x13, 0x14, 0x1a))
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for r in proj.rows.iter().take(4) {
                            let mut line = String::new();
                            if self.opts.include_timestamps {
                                line.push_str(&format!("[{}] ", format_timestamp(r.start)));
                            }
                            if self.opts.include_speakers {
                                line.push_str(&format!("{}: ", proj.speaker_label(r.speaker)));
                            }
                            line.push_str(&r.text);
                            ui.add(
                                egui::Label::new(RichText::new(line).monospace().size(12.0).color(INK))
                                    .truncate(),
                            );
                        }
                    });

                ui.add_space(16.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(primary_button("Save Export").min_size(Vec2::new(124.0, 36.0)))
                        .clicked()
                    {
                        let safe_base: String = proj
                            .title
                            .chars()
                            .map(|c| if "\\/:*?\"<>|".contains(c) { '-' } else { c })
                            .collect();
                        let ext = self.opts.format.extension();
                        if let Some(dest) = rfd::FileDialog::new()
                            .set_file_name(format!("{safe_base}.{ext}"))
                            .add_filter(self.opts.format.label(), &[ext])
                            .save_file()
                        {
                            match export_project(proj, &dest, &self.opts) {
                                Ok(()) => {
                                    status_msg = Some(format!(
                                        "Exported {} lines -> {}",
                                        proj.rows.len(),
                                        dest.display()
                                    ));
                                    close = true;
                                }
                                Err(e) => {
                                    status_msg = Some(format!("Export failed: {e}"));
                                }
                            }
                        }
                    }
                    if ui
                        .add(secondary_button("Cancel").min_size(Vec2::new(86.0, 36.0)))
                        .clicked()
                    {
                        close = true;
                    }
                });
            });

        if close {
            self.open = false;
        }
        status_msg
    }
}

pub struct UrlImportDialog {
    pub open: bool,
    pub url: String,
    pub error: Option<String>,
}

impl Default for UrlImportDialog {
    fn default() -> Self {
        Self {
            open: false,
            url: String::new(),
            error: None,
        }
    }
}

impl UrlImportDialog {
    pub fn show(&mut self, ctx: &Context) -> Option<String> {
        if !self.open {
            return None;
        }
        let mut out_url = None;
        let mut close = false;

        Window::new("Import From URL")
            .collapsible(false)
            .resizable(false)
            .fixed_size(Vec2::new(470.0, 0.0))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0, Color32::from_rgb(0x39, 0x3a, 0x46)))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                ui.label(muted(
                    "Paste a direct audio/video URL (MP3, WAV, M4A, MP4) or a YouTube/Twitch VOD link (uses yt-dlp if installed on PATH).",
                ));
                ui.add_space(10.0);
                ui.add_sized(
                    [ui.available_width(), 34.0],
                    TextEdit::singleline(&mut self.url)
                        .hint_text("https://...")
                        .margin(Margin::symmetric(10, 7)),
                );
                if let Some(ref err) = self.error {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).color(Color32::from_rgb(0xff, 0x7f, 0x8e)).size(12.5));
                }
                ui.add_space(16.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(primary_button("Fetch & Import").min_size(Vec2::new(124.0, 36.0)))
                        .clicked()
                    {
                        let trimmed = self.url.trim().to_string();
                        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                            out_url = Some(trimmed);
                            close = true;
                        } else {
                            self.error = Some("Enter a valid http:// or https:// URL.".to_string());
                        }
                    }
                    if ui
                        .add(secondary_button("Cancel").min_size(Vec2::new(86.0, 36.0)))
                        .clicked()
                    {
                        close = true;
                    }
                });
            });

        if close {
            self.open = false;
            self.error = None;
        }
        out_url
    }
}
