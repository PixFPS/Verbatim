//! Models page: what is installed, what to get next, and nothing nobody needs.
//!
//! Sections run Required, Recommended, Transcription, Add-ons, then anything
//! installed earlier that is no longer offered. Each row is a provider logo, a
//! name with one line of detail, the size, and a single control.
use crate::focus::Following;
use crate::models::download::DownloadProgress;
use crate::models::gpu_pack::{self, NvidiaGpu};
use crate::models::{
    catalog, delete_model, is_model_installed, list_custom_ggml_models, models_dir, AsrBackend,
    ModelSpec, DIARIZATION_ID, FFMPEG_ID, NVIDIA_PACK_ID, RECOMMENDED_ASR_ID, SEPARATION_ID,
    SILERO_ID,
};
use crate::storage::AppSettings;
use crate::theme::{
    self, action_button, danger_button, muted, secondary_button, semibold, BORDER, GREEN,
    HAIRLINE, INK, MUTED, PANEL, accent, RED, SEMIBOLD_FONT, YELLOW,
};
use crate::ui::components;
use crate::ui::logos::{self, Provider};
use egui::{
    pos2, Align, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, Rect, RichText,
    ScrollArea, Stroke, Ui, UiBuilder, Vec2,
};
use std::collections::HashMap;

pub enum ModelsAction {
    None,
    ChooseModel(&'static str),
    Download(String),
    CancelDownload(String),
    ImportCustomGgml,
    SetDefaultModel { backend: AsrBackend, model_id: String },
    /// Local files were removed (or removing failed); the message says which.
    Deleted { model_id: &'static str, message: String },
}

/// What the app knows about an NVIDIA GPU so far.
#[derive(Clone, Copy)]
pub enum NvidiaStatus<'a> {
    Detecting,
    None,
    Found(&'a NvidiaGpu),
}

const PAGE_MAX_W: f32 = 860.0;
const ROW_H: f32 = 58.0;
const LOGO: f32 = 40.0;
const SIZE_COL_W: f32 = 60.0;
const CONTROL_W: f32 = 156.0;
const TRAILING_W: f32 = 32.0;

pub fn show_models_view(
    ui: &mut Ui,
    settings: &AppSettings,
    active_downloads: &HashMap<String, DownloadProgress>,
    download_errors: &HashMap<String, String>,
    setting_up: bool,
    nvidia: NvidiaStatus,
) -> ModelsAction {
    let mut action = ModelsAction::None;
    let any_local_asr_installed = !crate::models::installed_models().is_empty();
    let first_setup = !any_local_asr_installed && settings.default_backend != AsrBackend::OpenAiApi;

    theme::centered(ui, PAGE_MAX_W, |ui| {
        components::page_header(ui, "Models", None, |ui| {
            if ui.add(secondary_button("Import Whisper Model")).on_hover_text("Add your own GGML or GGUF Whisper file").clicked() {
                action = ModelsAction::ImportCustomGgml;
            }
            if ui.add(secondary_button("Open Folder")).on_hover_text(models_dir().to_string_lossy()).clicked() {
                let _ = crate::open_folder(&models_dir());
            }
        });
        ui.add_space(-10.0);
        if first_setup {
            ui.label(muted("Pick a transcription model to finish setup. Required models download with it."));
        } else {
            engine_line(ui, settings);
        }
        ui.add_space(14.0);

        // Sort the catalog into sections. Models no longer offered only show while installed.
        let all = catalog();
        let mut required = Vec::new();
        let mut recommended = Vec::new();
        let mut transcription = Vec::new();
        let mut addons = Vec::new();
        let mut earlier = Vec::new();
        for m in all.iter() {
            if m.is_required() {
                required.push(m);
            } else if m.id == RECOMMENDED_ASR_ID {
                recommended.push(m);
            } else if !m.is_offered() {
                if is_model_installed(m) {
                    earlier.push(m);
                }
            } else if m.backend.is_some() {
                transcription.push(m);
            } else {
                addons.push(m);
            }
        }

        let ctx = RowContext { settings, active_downloads, download_errors, setting_up, first_setup, nvidia };
        ScrollArea::vertical()
            .id_salt("models_catalog_scroll")
            .auto_shrink([false, false])
            .show_following(ui, |ui| {
                // Keep the panels clear of the scrollbar.
                ui.set_max_width(ui.available_width() - 14.0);
                let sections: [(&str, &str, &[&ModelSpec]); 5] = [
                    ("Required", "Installed with your first model", &required),
                    ("Recommended", "Best for most recordings", &recommended),
                    ("Transcription", "Whisper handles 99 languages", &transcription),
                    ("Add-ons", "Optional", &addons),
                    ("Installed earlier", "No longer offered. Delete to free space.", &earlier),
                ];
                for (title, hint, models) in sections {
                    if models.is_empty() {
                        continue;
                    }
                    section(ui, title, hint, |ui| {
                        for (i, spec) in models.iter().enumerate() {
                            if i > 0 {
                                separator(ui);
                            }
                            if let Some(a) = model_row(ui, spec, &ctx) {
                                action = a;
                            }
                        }
                    });
                }

                let customs = list_custom_ggml_models();
                if !customs.is_empty() {
                    section(ui, "Your Whisper models", "Imported from your PC", |ui| {
                        for (i, (name, path)) in customs.into_iter().enumerate() {
                            if i > 0 {
                                separator(ui);
                            }
                            let model_id = format!("custom:{name}");
                            let is_default = settings.default_backend == AsrBackend::WhisperCpp
                                && settings.default_model_id == model_id;
                            let mut r = row(ui, &model_id, Provider::Custom);
                            r.text.add(egui::Label::new(semibold(&name).size(14.0).color(INK)).truncate());
                            company_line(&mut r.text, Provider::Custom, |ui| details(ui, &model_id, &path.to_string_lossy()));
                            if let Ok(meta) = path.metadata() {
                                r.size.label(crate::theme::mono(&r.size, format_size(meta.len() >> 20), 12.0).color(MUTED));
                            }
                            if is_default {
                                marker(&mut r.control, "Default", accent());
                            } else if r.control.add(secondary_button("Use").min_size(Vec2::new(96.0, 30.0))).clicked() {
                                action = ModelsAction::SetDefaultModel { backend: AsrBackend::WhisperCpp, model_id };
                            }
                        }
                    });
                }
                ui.add_space(12.0);
            });
    });
    action
}

/// Where each engine runs right now.
fn engine_line(ui: &mut Ui, settings: &AppSettings) {
    let whisper_gpu = settings.use_gpu && cfg!(feature = "vulkan");
    let parakeet = parakeet_runs_on(settings.use_gpu);
    // Without the NVIDIA pack, the processor is the faster one for these.
    let speakers = if settings.use_gpu && gpu_pack::is_active() { "NVIDIA CUDA" } else { "CPU" };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (label, place) in [("Whisper", if whisper_gpu { "Vulkan GPU" } else { "CPU" }), ("Parakeet", parakeet), ("Speaker Identification", speakers)] {
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
            ui.painter().circle_filled(dot.center(), 3.0, if place == "CPU" { MUTED } else { GREEN });
            ui.label(muted(format!("{label} on")));
            ui.label(RichText::new(place).size(13.0).color(INK));
            ui.add_space(10.0);
        }
    });
    // Keeps its place while the switch is off, so that nothing below it moves.
    if let Some(text) = not_on_the_card() {
        ui.add_visible(settings.use_gpu, egui::Label::new(muted(text)));
    }
}

pub(super) fn parakeet_runs_on(use_gpu: bool) -> &'static str {
    let encoder = crate::models::find_spec(RECOMMENDED_ASR_ID).map(|s| crate::models::model_primary_path(&s)).unwrap_or_default();
    match crate::compute::expected_backend(&encoder, use_gpu) {
        "CUDA" => "NVIDIA CUDA",
        place => place,
    }
}

#[cfg(test)]
thread_local! {
    /// As on a PC whose graphics card can't run the models.
    pub(super) static PRETEND_REFUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What the graphics card was tried for and couldn't do.
fn not_on_the_card() -> Option<String> {
    #[cfg(test)]
    if PRETEND_REFUSED.get() {
        return left_to_the_processor(true, true);
    }
    let separation_fails = crate::compute::expected_backend(&crate::models::resolve_separator(), true) == "CPU";
    left_to_the_processor(parakeet_runs_on(true) == "CPU", separation_fails)
}

fn left_to_the_processor(parakeet: bool, separation: bool) -> Option<String> {
    let (what, runs) = match (parakeet, separation) {
        (true, true) => ("Parakeet and voice separation", "they run"),
        (true, false) => ("Parakeet", "it runs"),
        (false, true) => ("Voice separation", "it runs"),
        (false, false) => return None,
    };
    Some(format!("{what} can't use your graphics card, so {runs} on the processor. {} tries again after a driver or app update.", crate::spec::app_name()))
}

#[test]
fn the_page_says_when_the_card_is_not_used() {
    assert_eq!(left_to_the_processor(false, false), None);
    let text = left_to_the_processor(true, false).unwrap();
    assert!(text.starts_with("Parakeet can't use your graphics card, so it runs on the processor. "), "{text}");
    assert!(left_to_the_processor(true, true).unwrap().contains("so they run"));
}

fn section(ui: &mut Ui, title: &str, hint: &str, rows: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title.to_uppercase())
                .font(FontId::new(11.5, FontFamily::Name(SEMIBOLD_FONT.into())))
                .color(MUTED)
                .extra_letter_spacing(0.8),
        );
        ui.add_space(4.0);
        ui.label(RichText::new(hint).size(12.0).color(theme::INK_3));
    });
    ui.add_space(6.0);
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 2))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            rows(ui);
        });
    ui.add_space(18.0);
}

fn separator(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), egui::Sense::hover());
    let left = rect.left() + LOGO + 14.0;
    ui.painter().line_segment([egui::pos2(left, rect.center().y), egui::pos2(rect.right(), rect.center().y)], Stroke::new(1.0_f32, HAIRLINE));
}


/// One row's areas. Fixed slots on the right keep sizes and controls in columns.
struct Row {
    text: Ui,
    size: Ui,
    control: Ui,
    trailing: Ui,
}

fn row(ui: &mut Ui, key: &str, provider: Provider) -> Row {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), egui::Sense::hover());
    let mut child = |part: &str, r: Rect, layout: Layout| ui.new_child(UiBuilder::new().scope_id(egui::Id::unique(("model", key, part))).max_rect(r).layout(layout));
    let logo = Rect::from_center_size(pos2(rect.left() + LOGO * 0.5, rect.center().y), Vec2::splat(LOGO));
    logos::show(&mut child("logo", logo, Layout::left_to_right(Align::Center)), provider, LOGO);
    let trailing = Rect::from_min_max(pos2(rect.right() - TRAILING_W, rect.top()), rect.right_bottom());
    let control = Rect::from_min_max(
        pos2(trailing.left() - 8.0 - CONTROL_W, rect.top()),
        pos2(trailing.left() - 8.0, rect.bottom()),
    );
    let size = Rect::from_min_max(
        pos2(control.left() - 16.0 - SIZE_COL_W, rect.top()),
        pos2(control.left() - 16.0, rect.bottom()),
    );
    let text = Rect::from_min_max(pos2(logo.right() + 14.0, rect.top() + 11.0), pos2(size.left() - 12.0, rect.bottom()));
    let mut text = child("text", text, Layout::top_down(Align::Min));
    text.spacing_mut().item_spacing.y = 3.0;
    Row {
        text,
        size: child("size", size, Layout::right_to_left(Align::Center)),
        control: child("control", control, Layout::left_to_right(Align::Center)),
        trailing: child("trailing", trailing, Layout::right_to_left(Align::Center)),
    }
}

struct RowContext<'a> {
    settings: &'a AppSettings,
    active_downloads: &'a HashMap<String, DownloadProgress>,
    download_errors: &'a HashMap<String, String>,
    setting_up: bool,
    first_setup: bool,
    nvidia: NvidiaStatus<'a>,
}

fn model_row(ui: &mut Ui, spec: &ModelSpec, cx: &RowContext) -> Option<ModelsAction> {
    let mut action = None;
    let provider = Provider::of(spec.id);
    let installed = is_model_installed(spec);
    let is_default = spec.backend.is_some_and(|b| b == cx.settings.default_backend) && cx.settings.default_model_id == spec.id;
    let confirm_id = egui::Id::unique(("confirm_model_delete", spec.id));
    let confirming = installed && ui.data(|d| d.get_temp::<bool>(confirm_id).unwrap_or(false));
    let notice = notice(spec, cx.nvidia);
    let failed = cx.download_errors.get(spec.id).filter(|_| !installed && !cx.active_downloads.contains_key(spec.id));
    let Row { text: mut t, size: mut s, control: mut c, trailing: mut tr } = row(ui, spec.id, provider);

    t.add(egui::Label::new(semibold(display_name(spec)).size(14.0).color(INK)).truncate());
    if confirming {
        t.label(RichText::new(format!("Delete {} from this PC?", format_size(installed_mb(spec)))).size(12.5).color(RED));
    } else if let Some(error) = failed {
        t.add(egui::Label::new(RichText::new(format!("Download failed. {error}")).size(12.5).color(RED)).truncate()).on_hover_text(error);
    } else {
        company_line(&mut t, provider, |ui| match notice {
            Some((text, color)) => {
                ui.add(egui::Label::new(RichText::new(text).size(12.5).color(color)).truncate());
            }
            None => details(ui, spec.id, &detail_line(spec, cx.nvidia)),
        });
    }
    let size_mb = if installed { installed_mb(spec) } else { spec.size_mb };
    s.label(crate::theme::mono(&s, format_size(size_mb), 12.0).color(MUTED));

    if let Some(prog) = cx.active_downloads.get(spec.id) {
        download_progress(&mut c, prog);
        if components::icon_button(&mut tr, 30.0, true, &format!("Cancel download of {}", display_name(spec)), crate::paint::paint_close_x).on_hover_text("Cancel download").clicked() {
            action = Some(ModelsAction::CancelDownload(spec.id.to_string()));
        }
    } else if confirming {
        if c.add(danger_button("Delete").min_size(Vec2::new(76.0, 30.0))).clicked() {
            c.data_mut(|d| d.remove::<bool>(confirm_id));
            let message = match delete_model(spec) {
                Ok(()) => format!("Deleted {}.", display_name(spec)),
                Err(e) => format!("{e:#}"),
            };
            action = Some(ModelsAction::Deleted { model_id: spec.id, message });
        }
        if c.add(secondary_button("Keep").min_size(Vec2::new(64.0, 30.0))).clicked() {
            c.data_mut(|d| d.remove::<bool>(confirm_id));
        }
    } else if installed {
        match spec.backend {
            Some(_) if is_default => marker(&mut c, "Default", accent()),
            Some(backend) => {
                if c.add(secondary_button("Use").min_size(Vec2::new(96.0, 30.0))).on_hover_text("Make this the default model").clicked() {
                    action = Some(ModelsAction::SetDefaultModel { backend, model_id: spec.id.to_string() });
                }
            }
            None => marker(&mut c, "Installed", GREEN),
        }
        if !spec.is_required()
            && components::icon_button(&mut tr, 30.0, true, &format!("Delete {}", display_name(spec)), crate::paint::paint_trash).on_hover_text("Delete from this PC").clicked()
        {
            tr.data_mut(|d| d.insert_temp(confirm_id, true));
        }
    } else if cx.setting_up && (spec.backend.is_some() || spec.is_required()) {
        c.label(muted("Setting up…"));
    } else if spec.backend.is_some() && cx.first_setup {
        // First setup picks one model and downloads what it needs, so it says so.
        if c.add(action_button("Choose", spec.id == RECOMMENDED_ASR_ID).min_size(Vec2::new(96.0, 30.0))).clicked() {
            action = Some(ModelsAction::ChooseModel(spec.id));
        }
    } else {
        let verb = if failed.is_some() { "Try Again" } else { "Download" };
        let mut hint = format!("{verb}: {} ({})", display_name(spec), format_size(spec.size_mb));
        if spec.id == NVIDIA_PACK_ID {
            hint.push_str(&format!(
                "\nComes from GitHub and from NVIDIA, {} on disk.\nNVIDIA's license: {}",
                format_size(gpu_pack::INSTALLED_MB),
                gpu_pack::NVIDIA_LICENSE_URL
            ));
        }
        if download_button(&mut tr, verb).on_hover_text(hint).clicked() {
            action = Some(ModelsAction::Download(spec.id.to_string()));
        }
    }
    action
}

/// The one action on a row that isn't installed, so it looks pressable, unlike the plain trash icon.
fn download_button(ui: &mut Ui, label: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::click());
    let (fill, border, color) = if response.hovered() || response.has_focus() {
        (theme::primary_bg(), theme::primary_border(), Color32::WHITE)
    } else {
        (theme::CONTROL, theme::CONTROL_BORDER, INK)
    };
    ui.painter().rect(rect, CornerRadius::same(8), fill, Stroke::new(1.0_f32, border), egui::StrokeKind::Inside);
    crate::paint::paint_download(ui.painter(), rect.center(), 14.0, color);
    // An icon has no text, so name it for screen readers.
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The bar restarts with each file, so the file count explains why.
fn progress_text(p: &DownloadProgress) -> String {
    let percent = p.bytes_total.map_or(0.0, |t| p.bytes_done as f64 / t.max(1) as f64 * 100.0);
    let speed = if p.speed_mb_s < 10.0 { format!("{:.1}", p.speed_mb_s) } else { format!("{:.0}", p.speed_mb_s) };
    let files = if p.file_count > 1 { format!(" · {}/{}", p.file_index, p.file_count) } else { String::new() };
    format!("{percent:.0}% · {speed} MB/s{files}")
}

#[test]
fn download_progress_counts_files_and_shows_slow_speeds() {
    let mut p = DownloadProgress {
        model_id: String::new(), file_index: 2, file_count: 5, bytes_done: 45, bytes_total: Some(100), speed_mb_s: 0.3,
    };
    assert_eq!(progress_text(&p), "45% · 0.3 MB/s · 2/5");
    (p.file_index, p.file_count, p.speed_mb_s) = (1, 1, 38.6);
    assert_eq!(progress_text(&p), "45% · 39 MB/s");
}

fn download_progress(ui: &mut Ui, prog: &DownloadProgress) {
    let frac = prog.bytes_total.map(|t| prog.bytes_done as f32 / t.max(1) as f32).unwrap_or(0.0);
    let size = Vec2::new(CONTROL_W, 24.0);
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
        ui.set_min_size(size);
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.add(egui::ProgressBar::new(frac).desired_width(CONTROL_W).desired_height(5.0).fill(accent()));
        ui.add(egui::Label::new(RichText::new(progress_text(prog)).size(11.5).color(MUTED)).truncate());
    });
}

/// A word and a check, no box: status, not a button.
fn marker(ui: &mut Ui, text: &str, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
    crate::paint::paint_check(ui.painter(), rect.center(), 12.0, color);
    ui.label(RichText::new(text).font(FontId::new(13.0, FontFamily::Name(SEMIBOLD_FONT.into()))).color(color));
}

/// Short names: the logo already says who made it, and file formats don't help anyone choose.
pub fn display_name(spec: &ModelSpec) -> &'static str {
    match spec.id {
        RECOMMENDED_ASR_ID => "Parakeet TDT 0.6B v2",
        "whisper-large-v3-turbo-q5" => "Whisper Large v3 Turbo, compact",
        DIARIZATION_ID => "Speaker Identification",
        SEPARATION_ID => "Voice Separation",
        SILERO_ID => "Voice Activity Detection",
        FFMPEG_ID => "FFmpeg",
        "moonshine-tiny" => "Moonshine Tiny",
        "moonshine-base" => "Moonshine Base",
        _ => spec.name,
    }
}

/// Where to get a model the engine misses, under the name the Models page shows.
pub fn install_hint(name: &str) -> String {
    let all = crate::models::catalog();
    let spec = all.iter().find(|s| s.name == name).or_else(|| all.iter().find(|s| s.name.starts_with(name)));
    match spec {
        // Models doesn't list it, so there is nothing to download there.
        Some(s) if !s.is_offered() => format!("{} is no longer offered, so choose another model in New Project", display_name(s)),
        Some(s) => format!("Download {} in Models", display_name(s)),
        None => format!("Download {name} in Models"),
    }
}

#[test]
fn missing_model_errors_use_the_names_on_the_models_page() {
    assert_eq!(install_hint("Speaker Diarization Pack"), "Download Speaker Identification in Models");
    assert_eq!(install_hint("Whisper Large v3"), "Download Whisper Large v3 in Models");
    assert_eq!(install_hint("FFmpeg"), "Download FFmpeg in Models");
    assert_eq!(install_hint("Whisper Small"), "Whisper Small is no longer offered, so choose another model in New Project");
    assert_eq!(install_hint("Something else"), "Download Something else in Models");
}

/// Who made the model, then what follows on the same line.
fn company_line(ui: &mut Ui, provider: Provider, rest: impl FnOnce(&mut Ui)) {
    // Set before `horizontal`, which otherwise makes the line as tall as a button.
    ui.spacing_mut().interact_size.y = 0.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(RichText::new(provider.name()).size(12.5).color(MUTED));
        rest(ui);
    });
}

/// The word "Details", which shows or hides the text after it. The row keeps its height.
fn details(ui: &mut Ui, key: &str, text: &str) {
    let id = egui::Id::unique(("model_details", key));
    let open = ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false));
    let word = egui::Label::new(RichText::new("Details").size(12.5).color(accent())).selectable(false).sense(egui::Sense::click());
    let word = ui.add(word).on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::focus::chosen(&word, egui::Role::Button, open, "Details");
    if word.clicked() {
        ui.data_mut(|d| d.insert_temp(id, !open));
    }
    if open {
        ui.add(egui::Label::new(RichText::new(text).size(12.5).color(MUTED)).truncate());
    }
}

/// What someone has to know without opening Details.
fn notice(spec: &ModelSpec, nvidia: NvidiaStatus) -> Option<(String, Color32)> {
    if spec.id != NVIDIA_PACK_ID {
        return None;
    }
    if gpu_pack::is_removal_pending() {
        return Some((format!("In use now. Deleted the next time {} starts.", crate::spec::app_name()), MUTED));
    }
    match nvidia {
        _ if gpu_pack::is_active() => None,
        NvidiaStatus::Found(gpu) => gpu.unsupported_reason().map(|reason| (reason, YELLOW)),
        NvidiaStatus::Detecting => Some(("Checking for an NVIDIA GPU…".into(), MUTED)),
        NvidiaStatus::None => Some(("No NVIDIA GPU found. Needs an RTX 20 or GTX 16 card or newer.".into(), MUTED)),
    }
}

pub(super) fn detail_line(spec: &ModelSpec, nvidia: NvidiaStatus) -> String {
    let text = match spec.id {
        RECOMMENDED_ASR_ID => "English. The fastest and most accurate model here.",
        "whisper-large-v3-turbo" => "99 languages. Near Large v3 accuracy at several times the speed.",
        "whisper-large-v3-turbo-q5" => "99 languages. Turbo in a third of the space, for low-memory PCs.",
        "whisper-large-v3" => "99 languages. The most accurate Whisper, and the slowest.",
        DIARIZATION_ID => "Nemotron 3 and Pyannote. Tells up to 8 speakers apart.",
        SILERO_ID => "Finds speech and skips silence.",
        SEPARATION_ID => "Splits overlapping voices in Detailed mode.",
        FFMPEG_ID => "Opens video and more audio formats.",
        NVIDIA_PACK_ID => match nvidia {
            NvidiaStatus::Found(gpu) if !gpu_pack::is_active() => {
                return format!("For your {}. Speeds up Parakeet and Speaker Identification.", gpu.name.trim_start_matches("NVIDIA "));
            }
            _ => "Parakeet and Speaker Identification run on your NVIDIA card.",
        },
        _ => return format!("{}. {}", spec.languages, spec.speed_hint),
    };
    text.to_string()
}

/// Space on disk once installed: the NVIDIA pack unpacks to more than it downloads.
fn installed_mb(spec: &ModelSpec) -> u64 {
    if spec.id == NVIDIA_PACK_ID {
        gpu_pack::INSTALLED_MB
    } else {
        spec.size_mb
    }
}

pub(super) fn format_size(mb: u64) -> String {
    if mb >= 1024 {
        format!("{:.1} GB", mb as f64 / 1024.0)
    } else {
        format!("{mb} MB")
    }
}

#[test]
fn offered_models_have_short_names_and_details() {
    for id in crate::models::OFFERED_MODEL_IDS {
        let spec = crate::models::find_spec(id).unwrap();
        assert!(display_name(&spec).len() <= 34, "{id}");
        assert!(!display_name(&spec).contains('('), "{id}");
        let detail = detail_line(&spec, NvidiaStatus::None);
        assert!(!detail.contains(spec.speed_hint) || spec.speed_hint.is_empty(), "{id} uses the generic detail");
    }
}
