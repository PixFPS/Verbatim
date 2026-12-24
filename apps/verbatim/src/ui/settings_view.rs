use crate::focus::{Following, Named};
use crate::audio::find_ffmpeg;
use crate::engines::{language_label, LANGUAGES};
use crate::storage::{ApiProfile, AppSettings};
use crate::theme::{
    self, muted, panel_frame, secondary_button, semibold, status_badge, GREEN, GREEN_BG, YELLOW,
    YELLOW_BG,
};
use crate::ui::components;
use crate::ui::later::{arrived, Later};
use egui::{Align, Layout, Margin, RichText, ScrollArea, TextEdit, Ui, Vec2};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// What the page knows that isn't a setting.
#[derive(Default)]
pub struct SettingsPage {
    /// Folders as they are being typed. They hold once the person is done.
    input_dir: Option<String>,
    output_dir: Option<String>,
    ffmpeg: FfmpegHere,
    /// Asking whether the active API profile should go.
    removing: bool,
    /// A transcription that was already started uses an API profile.
    pub sending: bool,
}

impl SettingsPage {
    /// Before another page is shown: what was typed holds, as after a click on anything else.
    /// Returns whether that changed a setting.
    pub fn leave(&mut self, settings: &mut AppSettings) -> bool {
        self.removing = false;
        let watch = &mut settings.folder_watch;
        done_typing(&mut self.input_dir, &mut watch.input_dir) | done_typing(&mut self.output_dir, &mut watch.output_dir)
    }

    #[cfg(test)]
    pub fn ask_to_remove(&mut self) {
        self.removing = true;
    }
}

fn done_typing(typed: &mut Option<String>, setting: &mut String) -> bool {
    match typed.take() {
        Some(text) if text != *setting => {
            *setting = text;
            true
        }
        _ => false,
    }
}

/// A folder to type or to choose. Half a path is no folder yet, so the setting only changes
/// once the person leaves the box, presses Enter or chooses one in the dialog.
fn folder_box(ui: &mut Ui, key: &str, name: &str, hint: &str, typed: &mut Option<String>, setting: &mut String) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let mut text = typed.clone().unwrap_or_else(|| setting.clone());
        let shown = components::text_box(ui, egui::Id::unique(("settings", key)), [340.0, 32.0], Margin::symmetric(8, 7), &mut text, |edit| edit.hint_text(hint)).accessible_name(name);
        if shown.changed() {
            *typed = Some(text);
        }
        if shown.lost_focus() {
            changed |= done_typing(typed, setting);
        }
        if ui.add(secondary_button("Browse")).clicked() {
            if let Some(dir) = crate::file_dialog().pick_folder() {
                *typed = Some(dir.to_string_lossy().into_owned());
                changed |= done_typing(typed, setting);
            }
        }
    });
    changed
}

/// Which FFmpeg there is. Looked for on another thread, as the path can lead anywhere, and again
/// every few seconds, as FFmpeg can be put in place or deleted meanwhile.
#[derive(Default)]
struct FfmpegHere {
    /// The path from the settings that `found` is about.
    path: Option<String>,
    found: Option<Ffmpeg>,
    looking: Option<Later<Ffmpeg>>,
    looked: Option<Instant>,
    /// When the page was drawn last.
    drawn: u64,
}

#[derive(Clone, PartialEq)]
enum Ffmpeg {
    Missing,
    /// And whether it is the one from Models.
    Works(PathBuf, bool),
    /// It is no program that Windows could start.
    Damaged(PathBuf),
}

impl FfmpegHere {
    const AGAIN: Duration = Duration::from_secs(2);

    /// `None` until it is known for the first time.
    fn look(&mut self, ui: &Ui, path: &str) -> Option<&Ffmpeg> {
        let now = ui.ctx().cumulative_pass_nr();
        let opened = now > self.drawn + 2;
        self.drawn = now;
        let look = {
            let path = path.to_owned();
            move || match find_ffmpeg(&path) {
                None => Ffmpeg::Missing,
                Some(found) if speech_core::program::check(&found, "").is_err() => Ffmpeg::Damaged(found),
                Some(found) => {
                    let ours = crate::models::managed_ffmpeg().as_ref() == Some(&found);
                    Ffmpeg::Works(found, ours)
                }
            }
        };
        if opened || self.path.as_deref() != Some(path) {
            self.path = Some(path.to_owned());
            (self.looking, self.looked) = (Some(Later::start(look)), Some(Instant::now()));
        } else if self.looking.is_none() && self.looked.is_none_or(|t| t.elapsed() > Self::AGAIN) {
            (self.looking, self.looked) = (Some(Later::look(look)), Some(Instant::now()));
        }
        if let Some(found) = arrived(&mut self.looking, ui.ctx()) {
            self.found = Some(found.unwrap_or(Ffmpeg::Missing));
        }
        ui.ctx().request_repaint_after(Self::AGAIN);
        self.found.as_ref()
    }
}

/// `extra` draws below the built-in cards. `watch_problem` says why the watched folder
/// can't be reached.
pub fn show_settings_view(ui: &mut Ui, page: &mut SettingsPage, settings: &mut AppSettings, watch_problem: Option<&str>, extra: impl FnOnce(&mut Ui)) -> bool {
    let mut changed = false;

    components::page_header(
        ui,
        "Settings",
        Some("Configure default engines, hardware acceleration, OpenAI-compatible APIs, and automatic folder watching. Changes save automatically."),
        |_| {},
    );

    ScrollArea::vertical()
        .id_salt("settings_scroll")
        .auto_shrink([false, false])
        .show_following(ui, |ui| {
                // 1. General & Compute Settings
                section_card(ui, "Compute", |ui| {
                    egui::Grid::new("settings_general_grid")
                        .num_columns(2)
                        .spacing([18.0, 10.0])
                        .show(ui, |ui| {
                            changed |= super::model_picker::show(
                                ui, &mut settings.default_backend, &mut settings.default_model_id, 270.0, true,
                            );

                            ui.label(semibold("Default Language"));
                            egui::ComboBox::from_id_salt("set_lang").show_named(ui, "Default Language", 220.0, language_label(&settings.default_language), |ui| {
                                    for &(code, lbl) in LANGUAGES {
                                        if ui
                                            .selectable_value(
                                                &mut settings.default_language,
                                                code.to_string(),
                                                lbl,
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label(semibold("Default Mic Speaker Name"));
                            if super::components::text_box(ui, egui::Id::unique(("settings", "default_mic_name")), [240.0, 32.0], Margin::symmetric(8, 7), &mut settings.default_mic_name, |edit| edit.hint_text("e.g. Me")).accessible_name("Default Mic Speaker Name")
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label(semibold("Default Initial Prompt"));
                            if super::components::text_box(ui, egui::Id::unique(("settings", "default_initial_prompt")), [360.0, 32.0], Margin::symmetric(8, 7), &mut settings.default_initial_prompt, |edit| edit.hint_text("Optional names, terms, or acronyms...")).accessible_name("Default Initial Prompt")
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label(semibold("GPU Acceleration"));
                            if theme::styled_checkbox(
                                ui,
                                &mut settings.use_gpu,
                                "Use the graphics card where it is faster",
                            )
                            .on_hover_text("Whisper uses it through Vulkan, the other models through CUDA or DirectML")
                            .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label(semibold("CPU Threads"));
                            if ui
                                .add(egui::Slider::new(&mut settings.cpu_threads, 1..=crate::compute::max_threads())).accessible_name("CPU Threads")
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label(semibold("Voice Separation"));
                            changed |= separation_picker(ui, &mut settings.separation);
                            ui.end_row();

                            ui.label(semibold("Processing Defaults"));
                            ui.horizontal(|ui| {
                                if theme::styled_checkbox(
                                    ui,
                                    &mut settings.use_vad_by_default,
                                    "Skip Silence",
                                )
                                .on_hover_text("Voice Activity Detection finds the speech, and only that is transcribed")
                                .changed()
                                {
                                    changed = true;
                                }
                                ui.add_space(8.0);
                                if theme::styled_checkbox(
                                    ui,
                                    &mut settings.diarize_by_default,
                                    "Identify Speakers",
                                )
                                .changed()
                                {
                                    changed = true;
                                }
                                ui.add_space(8.0);
                                if theme::styled_checkbox(
                                    ui,
                                    &mut settings.word_timestamps,
                                    "Word Timestamps",
                                )
                                .changed()
                                {
                                    changed = true;
                                }
                            });
                            ui.end_row();

                            ui.label(semibold("Known Voices"));
                            changed |= theme::styled_checkbox(ui, &mut settings.name_known_voices, "Name them after a transcription")
                                .on_hover_text("For transcriptions that identify speakers. Only clear matches get a name, and Review marks them with an Undo.")
                                .changed();
                            ui.end_row();

                            if crate::spec::spec().update_feed.is_some() {
                                ui.label(semibold("Updates"));
                                let label = format!("Check for updates when {} starts", crate::spec::app_name());
                                changed |= theme::styled_checkbox(ui, &mut settings.check_for_updates, &label).changed();
                                ui.end_row();
                            }
                        });
                });

                ui.add_space(12.0);

                // 2. Cloud & Remote OpenAI-Compatible APIs
                section_card(ui, "Cloud API Profiles", |ui| {
                    // In the same place, so that nothing moves with the first or the last profile.
                    if settings.active_profile().is_some() {
                        ui.label("API keys last for this session only. Changing a Base URL clears its key.");
                    } else {
                        ui.label(RichText::new("No profile gets audio until you choose one.").color(YELLOW));
                    }
                    let mut label_w = 0.0;
                    ui.horizontal(|ui| {
                        label_w = ui.label(semibold("Active Profile")).rect.width();
                        // As far from its label as the boxes below, which line up with it.
                        ui.add_space(18.0 - ui.spacing().item_spacing.x);
                        let active_name = settings
                            .active_profile()
                            .map_or_else(|| "Choose a profile".to_owned(), |p| p.name.clone());
                        egui::ComboBox::from_id_salt("set_api_profile").show_named(ui, "API Profile", 240.0, active_name, |ui| {
                                for (i, p) in settings.api_profiles.iter().enumerate() {
                                    if ui
                                        .selectable_value(&mut settings.active_api_profile, i, &p.name)
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                }
                            });
                        if ui
                            .add(secondary_button("+ Add Profile").min_size(Vec2::new(0.0, 30.0)))
                            .clicked()
                        {
                            let taken = |name: &str| settings.api_profiles.iter().any(|p| p.name == name);
                            let name = (settings.api_profiles.len() + 1..).map(|n| format!("Custom API {n}")).find(|name| !taken(name));
                            settings.api_profiles.push(ApiProfile {
                                name: name.unwrap_or_default(),
                                base_url: "http://127.0.0.1:8000/v1".to_string(),
                                api_key: String::new(),
                                model: "whisper-1".to_string(),
                            });
                            settings.active_api_profile = settings.api_profiles.len() - 1;
                            changed = true;
                        }
                        let remove = secondary_button("Remove Profile").min_size(Vec2::new(0.0, 30.0));
                        if ui.add_enabled(settings.active_profile().is_some(), remove).clicked() {
                            page.removing = true;
                        }
                    });
                    let mut removed = None;
                    for (i, entry) in settings.damaged_api_profiles.iter().enumerate() {
                        // Each stays itself when one above it goes. Two can be the same.
                        let same = settings.damaged_api_profiles[..i].iter().filter(|e| *e == entry).count();
                        ui.push_id(("damaged profile", entry.to_string(), same), |ui| ui.horizontal(|ui| {
                            let name = entry["name"].as_str().map_or("A profile".into(), |name| format!("“{name}”"));
                            ui.label(RichText::new(format!("{name} could not be read and is not used.")).color(YELLOW));
                            if ui.add(secondary_button("Remove")).clicked() {
                                removed = Some(i);
                            }
                        }));
                    }
                    if let Some(i) = removed {
                        settings.damaged_api_profiles.remove(i);
                        changed = true;
                    }

                    ui.add_space(8.0);
                    let mut none = ApiProfile { name: String::new(), base_url: String::new(), api_key: String::new(), model: String::new() };
                    let chosen = settings.api_profiles.get_mut(settings.active_api_profile);
                    {
                        egui::Grid::new("settings_api_grid")
                            .num_columns(2)
                            .min_col_width(label_w)
                            .spacing([18.0, 8.0])
                            .show(ui, |ui| {
                                if chosen.is_none() {
                                    ui.disable();
                                }
                                let prof = chosen.unwrap_or(&mut none);
                                ui.label(semibold("Profile Name"));
                                if super::components::text_box(ui, egui::Id::unique(("settings", "prof.name")), [320.0, 32.0], Margin::symmetric(8, 7), &mut prof.name, |edit| edit).accessible_name("Profile Name")
                                    .changed()
                                {
                                    changed = true;
                                }
                                ui.end_row();

                                ui.label(semibold("Base URL"));
                                if super::components::text_box(ui, egui::Id::unique(("settings", "prof.base_url")), [380.0, 32.0], Margin::symmetric(8, 7), &mut prof.base_url, |edit| edit.hint_text("https://api.openai.com/v1")).accessible_name("Base URL")
                                    .changed()
                                {
                                    prof.api_key.clear();
                                    changed = true;
                                }
                                ui.end_row();

                                ui.label(semibold("Model Name"));
                                if super::components::text_box(ui, egui::Id::unique(("settings", "prof.model")), [280.0, 32.0], Margin::symmetric(8, 7), &mut prof.model, |edit| edit.hint_text("gpt-transcribe / whisper-large-v3-turbo")).accessible_name("Model Name")
                                    .changed()
                                {
                                    changed = true;
                                }
                                ui.end_row();

                                ui.label(semibold("API Key"));
                                if ui
                                    .add_sized(
                                        [380.0, 32.0],
                                        TextEdit::singleline(&mut prof.api_key)
                                            .id(egui::Id::unique(("settings", "prof.api_key")))
                                            .password(true)
                                            .hint_text("sk-...")
                                            .margin(Margin::symmetric(8, 7)),
                                    ).accessible_name("API Key")
                                    .changed()
                                {
                                    changed = true;
                                }
                                ui.end_row();
                            });
                    }
                });

                ui.add_space(12.0);

                // 3. Folder Watch (Buzz Feature Parity)
                // Beside the title: it comes and goes while someone types below it.
                let watch_problem = watch_problem.filter(|_| settings.folder_watch.enabled);
                let problem = |ui: &mut Ui| {
                    if let Some(problem) = watch_problem {
                        ui.add(egui::Label::new(RichText::new(problem).size(12.5).color(YELLOW)).truncate());
                    }
                };
                section_card_with(ui, "Folder Watch", problem, |ui| {
                    if theme::styled_checkbox(
                        ui,
                        &mut settings.folder_watch.enabled,
                        "Watch the Input Folder for new audio/video files and transcribe automatically",
                    )
                    .changed()
                    {
                        changed = true;
                    }
                    ui.add_space(8.0);
                    egui::Grid::new("settings_fw_grid")
                        .num_columns(2)
                        .spacing([18.0, 8.0])
                        .show(ui, |ui| {
                            ui.label(semibold("Input Folder"));
                            changed |= folder_box(ui, "folder_watch.input_dir", "Input Folder", "Select folder to watch...", &mut page.input_dir, &mut settings.folder_watch.input_dir);
                            ui.end_row();

                            ui.label(semibold("Output Folder"));
                            changed |= folder_box(ui, "folder_watch.output_dir", "Output Folder", "Leave blank to export beside source file", &mut page.output_dir, &mut settings.folder_watch.output_dir);
                            ui.end_row();

                            ui.label(semibold("Auto-Export Formats"));
                            ui.horizontal(|ui| {
                                changed |= theme::styled_checkbox(
                                    ui,
                                    &mut settings.folder_watch.export_txt,
                                    "TXT",
                                )
                                .changed();
                                ui.add_space(8.0);
                                changed |= theme::styled_checkbox(
                                    ui,
                                    &mut settings.folder_watch.export_srt,
                                    "SRT",
                                )
                                .changed();
                                ui.add_space(8.0);
                                changed |= theme::styled_checkbox(
                                    ui,
                                    &mut settings.folder_watch.export_vtt,
                                    "VTT",
                                )
                                .changed();
                                ui.add_space(8.0);
                                changed |= theme::styled_checkbox(
                                    ui,
                                    &mut settings.folder_watch.export_json,
                                    "JSON",
                                )
                                .changed();
                            });
                            ui.end_row();
                        });
                });

                ui.add_space(12.0);

                // 4. FFmpeg Media Bridge
                section_card(ui, "Media Decoder", |ui| {
                    let texts = [
                        "Reads WAV, MP3, FLAC, OGG Vorbis and M4A, plus MP4, MKV and WebM with AAC, MP3, FLAC or Vorbis audio. Download FFmpeg from the Models tab for Opus, AC3, E-AC3 and DTS audio, or AVI, WMV and TS files.",
                        "With FFmpeg, the app reads Opus, AC3, E-AC3 and DTS audio and AVI, WMV and TS files. It reads WAV, MP3, FLAC, OGG Vorbis, M4A and most MP4, MKV and WebM files without it.",
                        "This file is damaged or not a program for this PC, so it is not used. Install FFmpeg again in the Models tab, or choose another one here. Until then the built-in decoder reads most files.",
                    ];
                    let mut text = 0;
                    ui.horizontal(|ui| {
                        let path_beside = |ui: &mut Ui, path: &PathBuf, ours: bool| {
                            let full = path.to_string_lossy();
                            let shown = if ours { "Downloaded from the Models tab" } else { &*full };
                            ui.add(egui::Label::new(muted(shown)).truncate()).on_hover_text(&*full);
                        };
                        match page.ffmpeg.look(ui, &settings.ffmpeg_override) {
                            None => status_badge(ui, "Looking for FFmpeg…", theme::MUTED, theme::CONTROL),
                            Some(Ffmpeg::Missing) => status_badge(ui, "Built-in Decoder Only", YELLOW, YELLOW_BG),
                            Some(Ffmpeg::Works(path, ours)) => {
                                text = 1;
                                status_badge(ui, "FFmpeg Detected", GREEN, GREEN_BG);
                                path_beside(ui, path, *ours);
                            }
                            Some(Ffmpeg::Damaged(path)) => {
                                text = 2;
                                status_badge(ui, "FFmpeg Doesn't Work", YELLOW, YELLOW_BG);
                                path_beside(ui, path, false);
                            }
                        }
                    });
                    components::one_of(ui, &texts, text);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                            ui.label(semibold("FFmpeg Path Override"));
                        if super::components::text_box(ui, egui::Id::unique(("settings", "ffmpeg_override")), [380.0, 34.0], Margin::symmetric(8, 8), &mut settings.ffmpeg_override, |edit| edit.hint_text("Auto-detect installed ffmpeg.exe")).accessible_name("FFmpeg Path Override")
                            .changed()
                        {
                            changed = true;
                        }
                        if ui.add(secondary_button("Browse")).clicked() {
                            if let Some(f) = crate::file_dialog()
                                .add_filter("Executable", &["exe"])
                                .pick_file()
                            {
                                settings.ffmpeg_override = f.to_string_lossy().to_string();
                                changed = true;
                            }
                        }
                    });
                });

                // The gap above belongs to `extra`, so a page without one ends as it always did.
                let mut room = ui.available_rect_before_wrap();
                room.min.y += 12.0;
                let mut below = ui.new_child(egui::UiBuilder::new().max_rect(room));
                extra(&mut below);
                if below.min_rect().height() > 0.0 {
                    ui.advance_cursor_after_rect(below.min_rect());
                }
                ui.add_space(8.0);
            });

    changed | ask_to_remove(ui, page, settings)
}

/// Asks before the active API profile goes.
fn ask_to_remove(ui: &Ui, page: &mut SettingsPage, settings: &mut AppSettings) -> bool {
    let Some(name) = settings.active_profile().filter(|_| page.removing).map(|p| p.name.clone()) else {
        page.removing = false;
        return false;
    };
    let (mut remove, mut keep) = (false, false);
    let closed = components::modal_shell(ui.ctx(), "Remove API Profile", &format!("Remove “{name}”?"), None, 460.0, |ui| {
        ui.label(RichText::new("Its address, model name and key are removed from this app. Your account at the service stays as it is.").color(theme::INK));
        ui.add_space(4.0);
        let active = "It is the active profile, so nothing more is sent to a service until you choose another one.";
        ui.label(muted(if page.sending { format!("{active} What is already waiting or running in Projects still goes to it. Cancel it there if you don't want that.") } else { active.into() }));
        components::modal_footer(ui, |ui| {
            remove = ui.add(theme::danger_button("Remove").min_size(Vec2::new(96.0, 36.0))).clicked();
            keep = ui.add(secondary_button("Cancel").min_size(Vec2::new(86.0, 36.0))).clicked();
        });
    });
    page.removing = !(remove || keep || closed);
    if remove {
        settings.api_profiles.remove(settings.active_api_profile);
        settings.active_api_profile = crate::storage::NO_PROFILE;
    }
    remove
}

/// A titled card on the Settings page.
pub fn section_card(ui: &mut Ui, title: &str, add_contents: impl FnOnce(&mut Ui)) {
    section_card_with(ui, title, |_| {}, add_contents);
}

/// The same with something at the right of the title, which takes no room of its own.
fn section_card_with(ui: &mut Ui, title: &str, beside: impl FnOnce(&mut Ui), add_contents: impl FnOnce(&mut Ui)) {
    panel_frame()
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let title = ui.label(semibold(title).color(crate::theme::INK).size(15.0)).rect;
            let right = egui::Rect::from_min_max(egui::pos2(title.right() + 24.0, title.top()), egui::pos2(ui.max_rect().right(), title.bottom()));
            beside(&mut ui.new_child(egui::UiBuilder::new().max_rect(right).layout(Layout::right_to_left(Align::Center))));
            ui.add_space(10.0);
            add_contents(ui);
        });
}

pub fn separation_picker(ui: &mut Ui, mode: &mut crate::compute::Separation) -> bool {
    use crate::compute::Separation;
    components::segmented_control(
        ui,
        mode,
        &[(Separation::Fast, "Fast"), (Separation::Detailed, "Detailed")],
        78.0,
    )
}

/// Settings accepts what Explorer gives: a quoted path (Copy as path) or the folder.
#[test]
fn ffmpeg_setting_accepts_a_folder_or_quoted_path() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("ffmpeg.exe");
    std::fs::write(&exe, "").unwrap();
    for setting in [format!("{}", exe.display()), format!(" \"{}\" ", exe.display()), format!("{}", dir.path().display())] {
        assert_eq!(crate::audio::find_ffmpeg(&setting).as_ref(), Some(&exe), "{setting}");
    }
    // A folder without FFmpeg is not a program to run.
    let empty = tempfile::tempdir().unwrap();
    assert_ne!(crate::audio::find_ffmpeg(&empty.path().display().to_string()).as_deref(), Some(empty.path()));
}
