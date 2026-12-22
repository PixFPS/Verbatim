use super::components;
use super::tracks::FileTracks;
use crate::audio::find_ffmpeg;
use crate::engines::{language_label, LANGUAGES};
use crate::models::{model_ready, AsrBackend};
use crate::storage::{AppSettings, TranscriptionJobRecord};
use crate::theme::{self, muted, primary_button, secondary_button, semibold};
use egui::{Context, Margin, RichText, TextEdit, Vec2};
use std::path::{Path, PathBuf};

pub struct NewTranscriptionDialog {
    pub open: bool,
    pub files: Vec<PathBuf>,
    pub download: Option<crate::url_import::Download>,
    pub title: String,
    tracks: Vec<FileTracks>,
    merged_tracks: Option<FileTracks>,
    current_file: usize,
    pub mic_label: String,
    pub backend: AsrBackend,
    pub model_id: String,
    pub language: String,
    pub translate: bool,
    pub diarize: bool,
    pub separation: crate::compute::Separation,
    pub speaker_count: usize,
    pub use_vad: bool,
    pub initial_prompt: String,
    word_packs: Vec<String>,
    available_packs: Vec<crate::wordpacks::PackFile>,
    pub ffmpeg_available: bool,
    pub merge_as_tracks: bool,
    error: Option<String>,
}

impl NewTranscriptionDialog {
    pub fn open_for_files(files: Vec<PathBuf>, settings: &AppSettings) -> Self {
        let title = files
            .first()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled Recording")
            .to_string();

        let ffmpeg_available = find_ffmpeg(&settings.ffmpeg_override).is_some();
        let tracks = files.iter()
            .map(|path| FileTracks::probe(path, settings, ffmpeg_available))
            .collect();
        let merged_tracks = (files.len() >= 2).then(|| FileTracks::from_merged_files(&files, settings));

        Self {
            open: true,
            files,
            download: None,
            title,
            tracks,
            merged_tracks,
            current_file: 0,
            mic_label: settings.default_mic_name.clone(),
            backend: settings.default_backend,
            model_id: settings.default_model_id.clone(),
            language: settings.default_language.clone(),
            translate: false,
            diarize: settings.diarize_by_default,
            separation: settings.separation,
            speaker_count: 0,
            use_vad: settings.use_vad_by_default,
            initial_prompt: settings.default_initial_prompt.clone(),
            word_packs: settings.word_packs.clone(),
            available_packs: crate::wordpacks::list(),
            ffmpeg_available,
            merge_as_tracks: false,
            error: None,
        }
    }

    pub fn remember_tracks(&self, settings: &mut AppSettings) {
        for file in &self.tracks {
            file.remember(settings);
        }
        if let Some(file) = self.tracks.get(self.current_file) {
            file.remember(settings);
        }
    }

    fn problem(&self) -> Option<String> {
        for (i, file) in self.tracks.iter().enumerate() {
            let prefix = if self.tracks.len() > 1 { format!("File {} · ", i + 1) } else { String::new() };
            if file.count() == 0 {
                let reason = if self.ffmpeg_available {
                    "No audio tracks detected. Check the source file."
                } else {
                    "No readable audio found. Try installing FFmpeg in Models → Add-ons."
                };
                return Some(format!("{prefix}{reason}"));
            }
            if self.merge_as_tracks {
                continue;
            }
            if file.empty() {
                return Some(format!("{prefix}Select at least one audio track."));
            }
            if file.needs_ffmpeg() {
                return Some(format!("{prefix}A selected track requires FFmpeg. Download it in Models → Add-ons."));
            }
        }
        if self.merge_as_tracks && self.merged_tracks.as_ref().is_some_and(FileTracks::empty) {
            return Some("Select at least one audio track.".into());
        }
        if self.diarize && self.separation == crate::compute::Separation::Detailed {
            if self.backend == AsrBackend::OpenAiApi {
                return Some("Detailed separation requires local transcription. Choose Fast or a local model.".into());
            }
            if !crate::models::resolve_separator().is_file() {
                return Some("Download Voice Separation in Models → Add-ons.".into());
            }
        }
        if !model_ready(self.backend, &self.model_id) {
            return Some("Download a transcription model in Models before starting.".into());
        }
        None
    }

    fn new_job(&self, title: String, path: &Path, tracks: &FileTracks, settings: &AppSettings) -> TranscriptionJobRecord {
        let mut job = TranscriptionJobRecord::new(title, path.to_string_lossy().to_string(), settings);
        job.backend = self.backend;
        job.model_id = self.model_id.clone();
        job.language = self.language.clone();
        job.task_translate = self.translate;
        job.diarize = self.diarize;
        job.separation = self.separation;
        job.speaker_count = self.speaker_count;
        tracks.apply(&mut job);
        job.mic_label = self.mic_label.clone();
        job.use_vad = self.use_vad;
        job.initial_prompt = self.initial_prompt.clone();
        job.word_packs = self.word_packs.clone();
        job
    }

    /// One job per file, or a single job for the combined files.
    fn jobs(&mut self, settings: &AppSettings) -> Result<Vec<TranscriptionJobRecord>, String> {
        let title = self.title.trim();
        if let (true, Some(merged)) = (self.merge_as_tracks, &self.merged_tracks) {
            let combined = find_ffmpeg(&settings.ffmpeg_override)
                .ok_or_else(|| anyhow::anyhow!("FFmpeg was not found."))
                .and_then(|ffmpeg| crate::url_import::combine_files(&ffmpeg, &self.files))
                .map_err(|e| format!("Couldn't combine the files. {e}"))?;
            let title = if title.is_empty() { "Combined Recording" } else { title };
            let job = self.new_job(title.to_string(), &combined.path, merged, settings);
            // Removed once transcribed, like a downloaded file.
            self.download = Some(combined);
            return Ok(vec![job]);
        }
        Ok(self.files.iter().zip(&self.tracks).enumerate().map(|(i, (file, tracks))| {
            let title = if self.files.len() == 1 && !title.is_empty() {
                title.to_string()
            } else {
                file.file_stem().and_then(|s| s.to_str()).map_or_else(|| format!("Recording {}", i + 1), str::to_string)
            };
            self.new_job(title, file, tracks, settings)
        }).collect())
    }

    pub fn show(&mut self, ctx: &Context, settings: &AppSettings) -> Option<Vec<TranscriptionJobRecord>> {
        if !self.open {
            return None;
        }
        let mut submitted = None;
        let mut should_close = false;
        let screen = ctx.screen_rect();
        let file_summary = if self.files.len() == 1 {
            self.files[0]
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Selected file")
                .to_string()
        } else {
            format!("{} files queued for batch transcription", self.files.len())
        };
        let shell_closed = components::modal_shell(
            ctx,
            "New Transcription",
            "New Transcription",
            Some(&file_summary),
            560.0,
            |ui| {
                let form_height = (screen.height() - 250.0).max(180.0);
                egui::ScrollArea::vertical()
                    .min_scrolled_height(form_height)
                    .max_height(form_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        egui::Grid::new("new_job_grid")
                            .num_columns(2)
                            .spacing([14.0, 10.0])
                            .show(ui, |ui| {
                                if self.files.len() > 1 {
                                    ui.label(semibold("Mode"));
                                    ui.add_enabled_ui(self.ffmpeg_available, |ui| {
                                        theme::styled_checkbox(
                                            ui,
                                            &mut self.merge_as_tracks,
                                            "Combine files into one multi-track project",
                                        );
                                    });
                                    ui.end_row();
                                }

                                if self.files.len() == 1 || self.merge_as_tracks {
                                    ui.label(semibold("Project Title"));
                                    ui.add_sized(
                                        [340.0, 32.0],
                                        TextEdit::singleline(&mut self.title)
                                            .margin(Margin::symmetric(8, 6)),
                                    );
                                    ui.end_row();
                                }

                                if self.files.len() > 1 && !self.merge_as_tracks {
                                    let file_label = |i: usize| {
                                        let name = self.files[i].file_name().unwrap_or_default().to_string_lossy();
                                        format!("{} · {} tracks · {}", i + 1, self.tracks[i].count(), name)
                                    };
                                    ui.label(semibold("File"));
                                    egui::ComboBox::from_id_salt("dlg_track_file")
                                        .width(340.0)
                                        .selected_text(file_label(self.current_file))
                                        .show_ui(ui, |ui| {
                                            for i in 0..self.files.len() {
                                                ui.selectable_value(&mut self.current_file, i, file_label(i));
                                            }
                                        });
                                    ui.end_row();
                                }

                                let active_tracks = if self.merge_as_tracks {
                                    self.merged_tracks.as_mut()
                                } else {
                                    self.tracks.get_mut(self.current_file)
                                };
                                let has_mic = if let Some(tracks) = active_tracks {
                                    tracks.show(ui);
                                    tracks.has_mic()
                                } else {
                                    false
                                };
                                if has_mic {
                                    ui.label(semibold("Mic Speaker Name"));
                                    ui.add_sized(
                                        [220.0, 32.0],
                                        TextEdit::singleline(&mut self.mic_label)
                                            .hint_text("e.g. Me")
                                            .margin(Margin::symmetric(8, 6)),
                                    );
                                    ui.end_row();
                                }

                                super::model_picker::show(ui, &mut self.backend, &mut self.model_id, 340.0, false);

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
                                    theme::styled_checkbox(ui, &mut self.translate, "Translate to English");
                                });
                                ui.end_row();

                                ui.label(semibold("Voice Identification"));
                                ui.horizontal(|ui| {
                                    theme::styled_checkbox(ui, &mut self.diarize, "Separate Speakers");
                                    if self.diarize {
                                        ui.add_space(8.0);
                                        let multiple = match &self.merged_tracks {
                                            Some(merged) if self.merge_as_tracks => merged.main_count() > 1,
                                            _ => self.tracks.iter().any(|f| f.main_count() > 1),
                                        };
                                        ui.label(muted(if multiple { "Per track (0=auto)" } else { "Total (0=auto)" }));
                                        ui.add(egui::DragValue::new(&mut self.speaker_count).range(0..=20));
                                    }
                                });
                                ui.end_row();

                                if self.diarize {
                                    ui.label(semibold("Voice Separation"));
                                    super::settings_view::separation_picker(ui, &mut self.separation);
                                    ui.end_row();
                                }
                                ui.label(semibold("Initial Prompt"));
                                ui.add_sized(
                                    [340.0, 32.0],
                                    TextEdit::singleline(&mut self.initial_prompt)
                                        .hint_text("Optional names, terms, or acronyms...")
                                        .margin(Margin::symmetric(8, 6)),
                                );
                                ui.end_row();

                                ui.label(semibold("Word Packs"));
                                super::wordpacks_view::picker(ui, &self.available_packs, &mut self.word_packs);
                                ui.end_row();

                                ui.label(semibold("Voice Activity"));
                                theme::styled_checkbox(ui, &mut self.use_vad, "Trim silence with VAD (prevents hallucinations)");
                                ui.end_row();
                            });
                    });
                let problem = self.problem();
                if let Some(message) = problem.as_ref().or(self.error.as_ref()) {
                    ui.add_space(8.0);
                    ui.label(RichText::new(message).color(theme::YELLOW));
                }
                components::modal_footer(ui, |ui| {
                    if ui
                        .add_enabled(problem.is_none(), primary_button("Start Transcription").min_size(Vec2::new(150.0, 36.0)))
                        .clicked()
                    {
                        match self.jobs(settings) {
                            Ok(jobs) => {
                                submitted = Some(jobs);
                                should_close = true;
                            }
                            Err(error) => self.error = Some(error),
                        }
                }
                if ui
                    .add(secondary_button("Cancel").min_size(Vec2::new(90.0, 36.0)))
                    .clicked()
                {
                    should_close = true;
                }
                });
            },
        );

        if should_close || shell_closed {
            self.open = false;
        }
        submitted
    }
}

#[derive(Default)]
pub struct VoiceCountDialog {
    pub per_track: bool,
    pub open: bool,
    pub count: usize,
}

impl VoiceCountDialog {
    pub fn show(&mut self, ctx: &Context) -> Option<usize> {
        if !self.open {
            return None;
        }
        let mut result = None;
        let mut close = false;

        let shell_closed = components::modal_shell(
            ctx,
            "Change Speaker Count",
            "Change Speaker Count",
            None,
            440.0,
            |ui| {
                ui.label(muted(if self.per_track {
                    "Verbatim identifies voices independently on each track. Use 0 to detect the number on each one. The mic stays separate."
                } else {
                    "Count everyone who speaks, including the mic. Use 0 for automatic detection."
                }));
                ui.add_space(6.0);
                ui.label(muted(
                    "Every line is rebuilt from the original transcript. Text edits, speaker fixes, merges and review marks are replaced. Set the count before reviewing. Undo brings the previous version back.",
                ));
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.label(semibold(if self.per_track {
                        "Voices per track (0 = Auto)"
                    } else {
                        "Total Speakers (0 = Auto)"
                    }));
                    ui.add(egui::DragValue::new(&mut self.count).range(0..=20));
                });
                components::modal_footer(ui, |ui| {
                    if ui
                        .add(primary_button("Regenerate").min_size(Vec2::new(130.0, 36.0)))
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
            },
        );

        if close || shell_closed {
            self.open = false;
        }
        result
    }
}

#[derive(Default)]
pub struct UrlImportDialog {
    pub open: bool,
    pub url: String,
    pub error: Option<String>,
}

impl UrlImportDialog {
    pub fn show(&mut self, ctx: &Context) -> Option<String> {
        if !self.open {
            return None;
        }
        let mut out_url = None;
        let mut close = false;
        let mut submit = false;

        let shell_closed = components::modal_shell(
            ctx,
            "Import From URL",
            "Import From URL",
            Some("Paste a direct audio/video URL (MP3, WAV, M4A, MP4) or a YouTube/Twitch VOD link (uses yt-dlp if installed on PATH)."),
            480.0,
            |ui| {
                let resp = ui.add_sized(
                    [ui.available_width(), 34.0],
                    TextEdit::singleline(&mut self.url)
                        .hint_text("https://...")
                        .margin(Margin::symmetric(10, 7)),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                if let Some(ref err) = self.error {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).color(theme::RED).size(12.5));
                }
                components::modal_footer(ui, |ui| {
                    if ui
                        .add(primary_button("Fetch & Import").min_size(Vec2::new(124.0, 36.0)))
                        .clicked()
                    {
                        submit = true;
                    }
                    if ui
                        .add(secondary_button("Cancel").min_size(Vec2::new(86.0, 36.0)))
                        .clicked()
                    {
                        close = true;
                    }
                });
            },
        );

        if submit {
            let trimmed = self.url.trim().to_string();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                out_url = Some(trimmed);
                close = true;
            } else {
                self.error = Some("Enter a valid http:// or https:// URL.".to_string());
            }
        }

        if close || shell_closed {
            self.open = false;
            self.error = None;
        }
        out_url
    }
}

pub enum NvidiaPackChoice {
    Install,
    Decline,
}

/// Asks once whether to install the NVIDIA GPU pack after a supported GPU is found.
/// Closing it with × or Esc leaves the question for the next start.
#[derive(Default)]
pub struct NvidiaPackDialog {
    pub gpu: Option<crate::models::gpu_pack::NvidiaGpu>,
}

impl NvidiaPackDialog {
    pub fn show(&mut self, ctx: &Context) -> Option<NvidiaPackChoice> {
        let gpu = self.gpu.as_ref()?;
        use crate::models::gpu_pack::{DOWNLOAD_MB, INSTALLED_MB, NVIDIA_LICENSE_URL};
        let mut choice = None;
        let closed = components::modal_shell(
            ctx,
            "NVIDIA GPU Pack",
            "Use your NVIDIA GPU?",
            Some(gpu.name.as_str()),
            480.0,
            |ui| {
                ui.label(
                    "The NVIDIA GPU Pack runs Parakeet and speaker detection on CUDA. That is faster and more dependable than the DirectML path Verbatim uses without it.",
                );
                ui.add_space(10.0);
                ui.label(muted(format!(
                    "Downloads about {DOWNLOAD_MB} MB ({:.1} GB on disk). cuBLAS and cuDNN come straight from NVIDIA under NVIDIA's license. You can add or remove the pack any time in Models.",
                    INSTALLED_MB as f64 / 1000.0
                )));
                ui.hyperlink_to(RichText::new("NVIDIA license").size(12.5), NVIDIA_LICENSE_URL);
                components::modal_footer(ui, |ui| {
                    if ui.add(primary_button("Install NVIDIA Pack").min_size(Vec2::new(160.0, 36.0))).clicked() {
                        choice = Some(NvidiaPackChoice::Install);
                    }
                    if ui.add(secondary_button("No Thanks").min_size(Vec2::new(100.0, 36.0))).clicked() {
                        choice = Some(NvidiaPackChoice::Decline);
                    }
                });
            },
        );
        if closed || choice.is_some() {
            self.gpu = None;
        }
        choice
    }
}

/// Combining used to fall back to separate projects without a word, and left a copy of
/// every recording in the temp folder.
#[test]
fn combining_files_makes_one_job_or_says_why_not() {
    let dir = tempfile::tempdir().unwrap();
    let files: Vec<PathBuf> = ["ann.wav", "bo.wav"].into_iter().map(|name| {
        let path = dir.path().join(name);
        crate::audio::write_wav_16k(&path, &vec![0.1; 16_000]).unwrap();
        path
    }).collect();
    let broken = dir.path().join("ffmpeg.exe");
    std::fs::write(&broken, "not a program").unwrap();
    let mut settings = AppSettings { ffmpeg_override: broken.display().to_string(), ..Default::default() };
    let mut dialog = NewTranscriptionDialog::open_for_files(files, &settings);
    dialog.title = "Call".into();
    assert_eq!(dialog.jobs(&settings).unwrap().len(), 2);
    dialog.merge_as_tracks = true;
    assert!(dialog.jobs(&settings).unwrap_err().starts_with("Couldn't combine the files."));
    assert!(dialog.download.is_none());

    settings.ffmpeg_override.clear();
    if find_ffmpeg("").is_none() {
        eprintln!("skipped the FFmpeg part: not installed");
        return;
    }
    let jobs = dialog.jobs(&settings).unwrap();
    assert_eq!((jobs.len(), jobs[0].title.as_str()), (1, "Call"));
    assert_eq!(jobs[0].audio_tracks.len() + usize::from(jobs[0].mic_track.is_some()), 2);
    let combined = PathBuf::from(&jobs[0].source_path);
    assert_eq!(crate::audio::probe_audio_tracks(&combined, "").len(), 2);
    // Closing the dialog without starting removes the combined copy.
    drop(dialog);
    assert!(!combined.exists() && !combined.parent().unwrap().exists());
}
