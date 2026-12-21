#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
use speech_core::compute;
use speech_core::diarize;
use speech_core::engines;
mod models;
mod paint;
mod project;
mod storage;
use speech_core::separation;
mod theme;
mod ui;
mod update;
mod url_import;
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

/// winit sets only the small (16 px) window icon. Started without a shortcut, as after
/// an in-app update, the taskbar shows that small icon. Set both sizes from the
/// executable's icon resource (id 1, see build.rs), which holds every size Windows uses.
#[cfg(windows)]
pub fn set_native_window_icons(frame: &eframe::Frame) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR,
        SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, WM_SETICON,
    };
    let Ok(handle) = frame.window_handle() else { return };
    let RawWindowHandle::Win32(win) = handle.as_raw() else { return };
    let hwnd = win.hwnd.get() as windows_sys::Win32::Foundation::HWND;
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        let dpi = GetDpiForWindow(hwnd).max(96);
        for (kind, cx, cy) in [(ICON_BIG, SM_CXICON, SM_CYICON), (ICON_SMALL, SM_CXSMICON, SM_CYSMICON)] {
            let icon = LoadImageW(
                module,
                1 as *const u16, // MAKEINTRESOURCEW(1)
                IMAGE_ICON,
                GetSystemMetricsForDpi(cx, dpi),
                GetSystemMetricsForDpi(cy, dpi),
                LR_DEFAULTCOLOR,
            );
            if !icon.is_null() {
                SendMessageW(hwnd, WM_SETICON, kind as usize, icon as isize);
            }
        }
    }
}

#[cfg(not(windows))]
pub fn set_native_window_icons(_frame: &eframe::Frame) {}

#[test]
fn window_icon_decodes() {
    let icon = window_icon();
    assert!(icon.width >= 32 && icon.width == icon.height);
    assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
}

fn main() -> eframe::Result<()> {
    // Log panics cleanly to disk instead of dying silently
    // The shared engine loads models from Verbatim's own data folder.
    speech_core::models::set_models_dir(models::app_data_dir().join("models"));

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
