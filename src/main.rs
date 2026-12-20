#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod diarize;
mod engines;
mod models;
mod paint;
mod project;
mod storage;
mod theme;
mod ui;
mod update;
mod worker;

use eframe::egui;
use std::io::Write;
use ui::VerbatimApp;

fn window_icon() -> egui::IconData {
    let image = image::load_from_memory_with_format(
        include_bytes!("../assets/verbatim.ico"),
        image::ImageFormat::Ico,
    )
    .expect("bundled Verbatim icon must be valid")
    .into_rgba8();
    egui::IconData {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    }
}

#[test]
fn window_icon_decodes() {
    let icon = window_icon();
    assert!(icon.width >= 32 && icon.width == icon.height);
    assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
}

fn main() -> eframe::Result<()> {
    // Log panics cleanly to disk instead of dying silently
    let log_dir = models::app_data_dir().join("logs");
    let _ = std::fs::create_dir_all(&log_dir);
    let panic_log = log_dir.join("crash.log");
    std::panic::set_hook(Box::new(move |info| {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&panic_log)
        {
            // Panic payloads can contain transcript text, prompts or local paths.
            let line = info.location().map(|loc| loc.line()).unwrap_or_default();
            let _ = writeln!(f, "[{}] PANIC at line {line}", chrono::Local::now());
        }
    }));

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(window_icon())
            .with_title("Verbatim · Audio Transcription & Speaker Workbench")
            .with_inner_size([1380.0, 840.0])
            .with_min_inner_size([960.0, 620.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "Verbatim",
        native_options,
        Box::new(|cc| Ok(Box::new(VerbatimApp::new(cc)))),
    )
}
