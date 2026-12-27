use crate::focus::{Following, Named};
use super::components;
use super::later::Later;
use super::tracks::FileTracks;
use crate::audio::find_ffmpeg;
use crate::engines::{language_label, LANGUAGES};
use crate::ext::NewTranscription;
use crate::models::{model_ready, AsrBackend};
use crate::storage::{AppSettings, TrackSelection, TranscriptionJobRecord};
use crate::theme::{self, muted, primary_button, secondary_button, semibold};
use egui::{Context, Margin, RichText, TextEdit, Vec2};
use std::path::{Path, PathBuf};

pub struct NewTranscriptionDialog {
    pub open: bool,
    pub files: Vec<PathBuf>,
    pub download: Option<crate::url_import::Download>,
    pub title: String,
    /// What is in the files, until it is known.
    looking: Option<Later<Found>>,
    /// The tracks that were asked for before they were known.
    wanted: Option<TrackSelection>,
    /// One for each file once they were looked at.
    tracks: Vec<FileTracks>,
    merged_tracks: Option<FileTracks>,
    /// The files being put together after Start.
    combining: Option<Later<Result<crate::url_import::Download, String>>>,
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
    pub(super) available_packs: Vec<crate::wordpacks::PackFile>,
    pub ffmpeg_available: bool,
    pub merge_as_tracks: bool,
    error: Option<String>,
}

/// What the files and this PC have to offer. A file can be on a slow drive, and FFmpeg can hang.
struct Found {
    ffmpeg: bool,
    tracks: Vec<FileTracks>,
    packs: Vec<crate::wordpacks::PackFile>,
}

impl NewTranscriptionDialog {
    pub fn open_for_files(files: Vec<PathBuf>, settings: &AppSettings) -> Self {
        let title = files
            .first()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled Recording")
            .to_string();

        let looking = Later::start({
            let (files, settings) = (files.clone(), settings.clone());
            move || {
                let ffmpeg = find_ffmpeg(&settings.ffmpeg_override).is_some();
                Found { ffmpeg, tracks: FileTracks::probe_all(&files, &settings, ffmpeg), packs: crate::wordpacks::list() }
            }
        });
        let merged_tracks = (files.len() >= 2).then(|| FileTracks::from_merged_files(&files, settings));

        let mut dialog = Self {
            open: true,
            files,
            download: None,
            title,
            looking: Some(looking),
            wanted: None,
            tracks: vec![],
            merged_tracks,
            combining: None,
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
            available_packs: vec![],
            ffmpeg_available: false,
            merge_as_tracks: false,
            error: None,
        };
        dialog.look();
        dialog
    }

    /// The files stay unread until something is sent.
    #[cfg(test)]
    pub(super) fn slow_for_files(files: Vec<PathBuf>, settings: &AppSettings) -> (Self, std::sync::mpsc::Sender<()>) {
        let (go_on, wait) = std::sync::mpsc::channel();
        let mut dialog = Self::open_for_files(vec![], settings);
        let settings = settings.clone();
        (dialog.files, dialog.tracks) = (files.clone(), vec![]);
        dialog.merged_tracks = (files.len() >= 2).then(|| FileTracks::from_merged_files(&files, &settings));
        dialog.looking = Some(Later::look_apart(move || {
            let _ = wait.recv();
            Found { ffmpeg: true, tracks: FileTracks::probe_all(&files, &settings, true), packs: vec![] }
        }));
        (dialog, go_on)
    }

    /// Takes over what was found in the files, once it is.
    fn look(&mut self) {
        let Some(found) = self.looking.as_mut().and_then(Later::poll) else { return };
        self.looking = None;
        if let Ok(found) = found {
            (self.ffmpeg_available, self.tracks, self.available_packs) = (found.ffmpeg, found.tracks, found.packs);
        }
        self.choose_wanted();
    }

    fn choose_wanted(&mut self) {
        if let (false, Some(wanted)) = (self.tracks.is_empty(), self.wanted.take()) {
            self.tracks.iter_mut().for_each(|file| file.choose(&wanted));
        }
    }

    /// Opens with an extension's choices made.
    pub fn open_with(choices: NewTranscription, settings: &AppSettings) -> Self {
        let mut dialog = Self::open_for_files(choices.files, settings);
        dialog.wanted = choices.tracks;
        dialog.choose_wanted();
        dialog.title = choices.title.unwrap_or(dialog.title);
        dialog.mic_label = choices.mic_label.unwrap_or(dialog.mic_label);
        dialog.diarize = choices.separate_speakers.unwrap_or(dialog.diarize);
        dialog.speaker_count = choices.speaker_count.unwrap_or(dialog.speaker_count).min(20);
        dialog
    }

    pub fn remember_tracks(&self, settings: &mut AppSettings) {
        for file in &self.tracks {
            file.remember(settings);
        }
        if let Some(file) = self.tracks.get(self.current_file) {
            file.remember(settings);
        }
    }

    fn problem(&self, settings: &AppSettings) -> Option<String> {
        if self.tracks.is_empty() && !self.is_looking() {
            return Some("The files could not be looked at. Close this and add them again.".into());
        }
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
        if self.backend == AsrBackend::OpenAiApi && settings.active_profile().is_none() {
            return Some("Choose an API profile in Settings first.".into());
        }
        if !model_ready(self.backend, &self.model_id) {
            return Some("Download a transcription model in Models before starting.".into());
        }
        None
    }

    fn new_job(&self, title: String, path: &Path, tracks: &FileTracks, settings: &AppSettings) -> TranscriptionJobRecord {
        let mut job = TranscriptionJobRecord::for_tracks(title, path.to_string_lossy().to_string(), vec![0], settings);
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

    fn is_looking(&self) -> bool {
        self.looking.is_some()
    }

    /// One job per file, or a single job for the combined files. `None` while they are being
    /// combined, which can take minutes: ask again then.
    fn jobs(&mut self, settings: &AppSettings) -> Option<Result<Vec<TranscriptionJobRecord>, String>> {
        if !self.merge_as_tracks {
            return Some(self.new_jobs(None, settings));
        }
        let combining = self.combining.get_or_insert_with(|| {
            let (files, ffmpeg) = (self.files.clone(), settings.ffmpeg_override.clone());
            Later::start(move || {
                find_ffmpeg(&ffmpeg)
                    .ok_or_else(|| anyhow::anyhow!("FFmpeg was not found."))
                    .and_then(|ffmpeg| crate::url_import::combine_files(&ffmpeg, &files))
                    .map_err(|e| speech_core::errors::explain(&e))
            })
        });
        let combined = combining.poll()?.unwrap_or_else(|stopped| Err(format!("{stopped}.")));
        self.combining = None;
        Some(combined.map_err(|e| format!("Couldn't combine the files. {e}")).and_then(|combined| self.new_jobs(Some(combined), settings)))
    }

    fn new_jobs(&mut self, combined: Option<crate::url_import::Download>, settings: &AppSettings) -> Result<Vec<TranscriptionJobRecord>, String> {
        let title = self.title.trim();
        if let (Some(combined), Some(merged)) = (combined, &self.merged_tracks) {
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
        self.look();
        if self.is_looking() || self.combining.is_some() {
            ctx.request_repaint_after(super::later::SOON);
        }
        let mut submitted = None;
        let mut should_close = false;
        let screen = ctx.content_rect();
        let file_summary = if self.files.len() == 1 {
            self.files[0]
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Selected file")
                .to_string()
        } else {
            format!("{} queued for batch transcription", components::count(self.files.len(), "file"))
        };
        let shell_closed = components::modal_shell(
            ctx,
            "New Transcription",
            "New Transcription",
            Some(&file_summary),
            560.0,
            |ui| {
                // What was chosen is on its way.
                let combining = self.combining.is_some();
                let form_height = (screen.height() - 250.0).max(180.0);
                egui::ScrollArea::vertical()
                    .min_scrolled_height(form_height)
                    .max_height(form_height)
                    .auto_shrink([false, true])
                    .show_following(ui, |ui| {
                        if combining {
                            ui.disable();
                        }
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
                                    components::text_box(ui, egui::Id::unique(("new project", "title")), [340.0, 32.0], Margin::symmetric(8, 7), &mut self.title, |edit| edit).accessible_name("Title");
                                    ui.end_row();
                                }

                                if self.files.len() > 1 && !self.merge_as_tracks {
                                    let file_label = |i: usize| {
                                        let name = self.files[i].file_name().unwrap_or_default().to_string_lossy();
                                        match self.tracks.get(i) {
                                            Some(tracks) => format!("{} · {} · {name}", i + 1, components::count(tracks.count(), "track")),
                                            None => format!("{} · {name}", i + 1),
                                        }
                                    };
                                    ui.label(semibold("File"));
                                    egui::ComboBox::from_id_salt("dlg_track_file").show_named(ui, "File", 340.0, file_label(self.current_file), |ui| {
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
                                let has_mic = active_tracks.as_ref().is_some_and(|tracks| tracks.has_mic());
                                FileTracks::rows(active_tracks, ui);
                                ui.label(semibold("Mic Speaker Name"));
                                ui.add_enabled_ui(has_mic, |ui| {
                                    components::text_box(ui, egui::Id::unique(("new project", "mic_label")), [220.0, 32.0], Margin::symmetric(8, 7), &mut self.mic_label, |edit| edit.hint_text("e.g. Me")).accessible_name("Mic Speaker Name");
                                });
                                ui.end_row();

                                super::model_picker::show(ui, &mut self.backend, &mut self.model_id, 340.0, false);

                                ui.label(semibold("Language & Task"));
                                ui.horizontal(|ui| {
                                    egui::ComboBox::from_id_salt("dlg_lang").show_named(ui, "Language", 155.0, language_label(&self.language), |ui| {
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

                                ui.label(semibold("Speaker Identification"));
                                ui.horizontal(|ui| {
                                    theme::styled_checkbox(ui, &mut self.diarize, "Identify Speakers");
                                    if self.diarize {
                                        ui.add_space(8.0);
                                        let multiple = match &self.merged_tracks {
                                            Some(merged) if self.merge_as_tracks => merged.main_count() > 1,
                                            _ => self.tracks.iter().any(|f| f.main_count() > 1),
                                        };
                                        ui.label(muted(if multiple { "Per track (0=auto)" } else { "Total (0=auto)" }));
                                        ui.add(egui::DragValue::new(&mut self.speaker_count).range(0..=20)).accessible_name("Number of Speakers, 0 for Automatic");
                                    }
                                });
                                ui.end_row();

                                ui.label(semibold("Voice Separation"));
                                ui.add_enabled_ui(self.diarize, |ui| super::settings_view::separation_picker(ui, &mut self.separation));
                                ui.end_row();

                                ui.label(semibold("Initial Prompt"));
                                components::text_box(ui, egui::Id::unique(("new project", "initial_prompt")), [340.0, 32.0], Margin::symmetric(8, 7), &mut self.initial_prompt, |edit| edit.hint_text("Optional names, terms, or acronyms...")).accessible_name("Initial Prompt");
                                ui.end_row();

                                ui.label(semibold("Word Packs"));
                                super::wordpacks_view::picker(ui, &self.available_packs, &mut self.word_packs);
                                ui.end_row();

                                ui.label(semibold("Voice Activity Detection"));
                                theme::styled_checkbox(ui, &mut self.use_vad, "Skip silence (prevents made-up words)");
                                ui.end_row();
                            });
                    });
                let problem = self.problem(settings);
                components::modal_footer(ui, |ui| {
                    let start = ui.add_enabled(
                        problem.is_none() && !self.is_looking() && !combining,
                        primary_button(if combining { "Combining…" } else { "Start Transcription" }).min_size(Vec2::new(150.0, 36.0)),
                    );
                    if start.clicked() || combining {
                        match self.jobs(settings) {
                            Some(Ok(jobs)) => {
                                submitted = Some(jobs);
                                should_close = true;
                            }
                            Some(Err(error)) => self.error = Some(error),
                            None => self.error = None,
                        }
                }
                if ui
                    .add(secondary_button("Cancel").min_size(Vec2::new(90.0, 36.0)))
                    .clicked()
                {
                    should_close = true;
                }
                if let Some(message) = problem.as_ref().or(self.error.as_ref()) {
                    components::footer_note(ui, message, theme::YELLOW);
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
                    format!("{} identifies speakers independently on each track. Use 0 to detect the number on each one. The mic stays separate.", crate::spec::app_name())
                } else {
                    "Count everyone who speaks, including the mic. 0 finds the number itself.".into()
                }));
                ui.add_space(6.0);
                ui.label(muted(
                    "Every line is rebuilt from the original transcript. Text edits, speaker fixes, merges and review marks are replaced. Names stay with the voices they clearly match. Set the count before reviewing. Undo brings the previous version back.",
                ));
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.label(semibold(if self.per_track {
                        "Speakers per Track (0 = Auto)"
                    } else {
                        "Total Speakers (0 = Auto)"
                    }));
                    ui.add(egui::DragValue::new(&mut self.count).range(0..=20)).accessible_name("Number of Speakers, 0 for Automatic");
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
                        .id(egui::Id::unique("import_url"))
                        .hint_text("https://...")
                        .margin(Margin::symmetric(10, 8)),
                ).accessible_name("Address");
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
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
                    if let Some(err) = &self.error {
                        components::footer_note(ui, err, theme::RED);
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
        use super::models_view::format_size;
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
                    // Measured on an RTX 5070 Ti: 7 s instead of 50 to 80 for an hour. Parakeet: 2.3 s
                    // instead of 8.1 on DirectML for 24 minutes. A given number of speakers takes another model.
                    format!("The NVIDIA GPU Pack finds out who speaks in long recordings faster. One hour took 7 seconds instead of about a minute. It helps from 20 minutes on, when {} counts the speakers itself. Transcribing long recordings with Parakeet is faster, too: 24 minutes took 2 seconds instead of 8.", crate::spec::app_name()),
                );
                ui.add_space(10.0);
                ui.label(muted(format!(
                    "Downloads about {} ({} on disk). Part of it comes straight from NVIDIA under NVIDIA's license. Add or remove it any time in Models.",
                    format_size(DOWNLOAD_MB),
                    format_size(INSTALLED_MB)
                )));
                ui.hyperlink_to(RichText::new("NVIDIA license").size(12.5).color(crate::theme::accent()), NVIDIA_LICENSE_URL);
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
    let start = |dialog: &mut NewTranscriptionDialog, settings: &AppSettings| loop {
        match dialog.jobs(settings) {
            Some(done) => break done,
            None => std::thread::sleep(super::later::SOON),
        }
    };
    assert_eq!(start(&mut dialog, &settings).unwrap().len(), 2);
    dialog.merge_as_tracks = true;
    let system = PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
    let real = std::fs::read(system.join("whoami.exe")).unwrap();
    // Windows shows a window of its own for the first one.
    for bytes in [b"not a program".to_vec(), vec![], real[..real.len() / 2].to_vec(), std::fs::read(system.join("version.dll")).unwrap()] {
        std::fs::write(&broken, bytes).unwrap();
        let error = start(&mut dialog, &settings).unwrap_err();
        // A long path is shortened in its middle.
        assert!(error.starts_with("Couldn't combine the files. ") && error.ends_with(&format!("\\{} is damaged or not a program for this PC, so it was not started. Install FFmpeg again in Models, or choose another one in Settings.", broken.file_name().unwrap().display())), "{error}");
        assert!(dialog.download.is_none());
    }

    settings.ffmpeg_override.clear();
    if find_ffmpeg("").is_none() {
        eprintln!("skipped the FFmpeg part: not installed");
        return;
    }
    let jobs = start(&mut dialog, &settings).unwrap();
    assert_eq!((jobs.len(), jobs[0].title.as_str()), (1, "Call"));
    assert_eq!(jobs[0].audio_tracks.len() + usize::from(jobs[0].mic_track.is_some()), 2);
    let combined = PathBuf::from(&jobs[0].source_path);
    assert_eq!(crate::audio::probe_audio_tracks(&combined, "").len(), 2);
    // Closing the dialog without starting removes the combined copy.
    drop(dialog);
    assert!(!combined.exists() && !combined.parent().unwrap().exists());
}
