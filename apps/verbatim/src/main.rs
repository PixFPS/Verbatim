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
mod wordpacks;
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
                std::ptr::without_provenance::<u16>(1), // MAKEINTRESOURCEW(1)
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

const WINDOW_TITLE: &str = "Verbatim · Audio Transcription & Speaker Workbench";

/// A copy started with its own data folder says so in its title, and only finds
/// (and hands files to) another copy using that same folder.
fn window_title() -> String {
    match models::data_dir_override() {
        Some(dir) => format!("{WINDOW_TITLE} · Test copy ({})", dir.display()),
        None => WINDOW_TITLE.to_string(),
    }
}

fn single_instance_name() -> String {
    instance_name_for(models::data_dir_override().as_deref())
}

fn instance_name_for(data_dir: Option<&std::path::Path>) -> String {
    match data_dir {
        // FNV-1a: stable across builds, so two builds sharing one folder still exclude each other.
        Some(dir) => {
            let key = dir.to_string_lossy().to_lowercase();
            let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
            format!("Local\\Verbatim.SingleInstance.{hash:016x}")
        }
        None => "Local\\Verbatim.SingleInstance".to_string(),
    }
}

#[test]
fn a_test_copy_locks_only_its_own_data_folder() {
    use std::path::Path;
    let everyday = instance_name_for(None);
    let a = instance_name_for(Some(Path::new(r"C:\Verbatim-Test\baseline\data")));
    let b = instance_name_for(Some(Path::new(r"C:\Verbatim-Test\candidate\data")));
    assert_eq!(everyday, "Local\\Verbatim.SingleInstance");
    assert!(a != everyday && b != everyday && a != b);
    assert_eq!(a, instance_name_for(Some(Path::new(r"c:\verbatim-test\BASELINE\data"))));
}

/// Files given on the command line, as Explorer passes them for "Open with" and
/// double-clicked `.verbatim.json` projects. Options start with `--`.
pub fn launch_paths(args: impl Iterator<Item = String>) -> Vec<std::path::PathBuf> {
    args.filter(|a| !a.starts_with("--") && !a.trim().is_empty())
        .map(|arg| std::path::absolute(&arg).unwrap_or_else(|_| arg.into()))
        .collect()
}

fn open_request_file() -> std::path::PathBuf {
    models::app_data_dir().join("open-request.txt")
}

/// A second launch hands its files to the running copy through this file.
fn write_open_request(paths: &[std::path::PathBuf]) {
    let mut lines = String::new();
    for p in paths {
        lines.push_str(&p.to_string_lossy());
        lines.push('\n');
    }
    if let Ok(mut f) = open_request_writer(&open_request_file()) {
        let _ = f.write_all(lines.as_bytes());
    }
}

fn open_request_writer(file: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    // Without FILE_SHARE_DELETE, the reader cannot rename an active writer's
    // file. The next poll will pick it up after the last append completes.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const SHARE_READ_WRITE: u32 = 0x1 | 0x2;
        options.share_mode(SHARE_READ_WRITE);
    }
    options.create(true).append(true).open(file)
}

#[cfg(windows)]
#[test]
fn open_request_waits_for_inflight_writer() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("open-request.txt");
    std::fs::write(&file, "first.wav\n").unwrap();
    let mut second = open_request_writer(&file).unwrap();
    let early = take_open_request_from(&file);
    second.write_all("café.wav\n".as_bytes()).unwrap();
    drop(second);
    let paths: Vec<_> = early.into_iter().chain(take_open_request_from(&file)).flatten().collect();
    assert_eq!(paths, ["first.wav", "café.wav"].map(std::path::PathBuf::from));
    assert!(take_open_request_from(&file).is_none());
}

pub fn take_open_request() -> Option<Vec<std::path::PathBuf>> {
    take_open_request_from(&open_request_file())
}

fn take_open_request_from(file: &std::path::Path) -> Option<Vec<std::path::PathBuf>> {
    if !file.exists() {
        return None;
    }
    let taken = file.with_extension(format!("taken-{}", std::process::id()));
    std::fs::rename(file, &taken).ok()?;
    let text = std::fs::read_to_string(&taken).unwrap_or_default();
    let _ = std::fs::remove_file(&taken);
    let paths: Vec<_> = text.lines().filter(|l| !l.trim().is_empty()).map(std::path::PathBuf::from).collect();
    (!paths.is_empty()).then_some(paths)
}

#[test]
fn launch_files_reach_the_running_copy() {
    let relative = launch_paths(std::iter::once("call.verbatim.json".to_string()));
    assert_eq!(relative, [std::env::current_dir().unwrap().join("call.verbatim.json")]);
    let args = ["--tab=review", "C:\\Calls\\Café call.verbatim.json", ""].map(String::from);
    assert_eq!(launch_paths(args.into_iter()), [std::path::PathBuf::from("C:\\Calls\\Café call.verbatim.json")]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("open-request.txt");
    assert!(take_open_request_from(&file).is_none());
    std::fs::write(&file, "C:\\a.wav\nC:\\b ü.mp4\n").unwrap();
    assert_eq!(take_open_request_from(&file).unwrap().len(), 2);
    assert!(!file.exists() && std::fs::read_dir(dir.path()).unwrap().count() == 0);
}

/// Holds a named mutex for the life of the process. Two copies would share one
/// database and both act on every Folder Watch file. Waits up to `wait_ms` for a copy
/// that is closing (an update restarts the app as the old one exits).
#[cfg(windows)]
fn claim_single_instance(name: &str, wait_ms: u32) -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 1, wide.as_ptr());
        if handle.is_null() {
            return true; // Can't tell; don't block startup.
        }
        // The handle is never closed: the mutex is released when the process exits.
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return true;
        }
        matches!(WaitForSingleObject(handle, wait_ms), WAIT_OBJECT_0 | WAIT_ABANDONED)
    }
}

#[cfg(windows)]
fn focus_running_instance() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE};
    let title: Vec<u16> = window_title().encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if !hwnd.is_null() {
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(windows)]
#[test]
fn only_one_copy_runs_and_a_closing_copy_hands_over() {
    let name = format!("Local\\Verbatim.Test.{}", std::process::id());
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let owner = {
        let name = name.clone();
        std::thread::spawn(move || {
            assert!(claim_single_instance(&name, 0));
            held_tx.send(()).unwrap();
            let _ = release_rx.recv(); // Thread exit abandons the mutex, like a closing app.
        })
    };
    held_rx.recv().unwrap();
    let probe = name.clone();
    assert!(!std::thread::spawn(move || claim_single_instance(&probe, 50)).join().unwrap());
    let waiter = std::thread::spawn(move || claim_single_instance(&name, 5000));
    std::thread::sleep(std::time::Duration::from_millis(100));
    release_tx.send(()).unwrap();
    owner.join().unwrap();
    assert!(waiter.join().unwrap());
}

#[test]
fn window_icon_decodes() {
    let icon = window_icon();
    assert!(icon.width >= 32 && icon.width == icon.height);
    assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
}

fn main() -> eframe::Result<()> {
    // Exercise the shipping executable without opening the UI or touching user data.
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    if first.as_ref().is_some_and(|arg| arg == "--smoke-onnx") {
        // `--smoke-onnx <wav> [--require-cuda | --install-midway]`: transcribes with Parakeet
        // from this copy's model folder and prints which execution provider every ONNX model
        // ran on. `--install-midway` transcribes, installs the GPU pack, then requires CUDA.
        let result = (|| -> anyhow::Result<()> {
            let audio = args.next().ok_or_else(|| anyhow::anyhow!("Missing smoke test WAV path"))?;
            let mode = args.next();
            let install_midway = mode.as_ref().is_some_and(|a| a == "--install-midway");
            let require_cuda = install_midway || mode.is_some_and(|a| a == "--require-cuda");
            tracing_subscriber::fmt().with_writer(std::io::stderr).with_ansi(false).init();
            speech_core::models::set_models_dir(models::app_data_dir().join("models"));
            speech_core::models::gpu_pack::activate()?;
            let cfg = engines::TranscriptionConfig {
                backend: models::AsrBackend::ParakeetOnnx,
                model_id: models::RECOMMENDED_ASR_ID.into(),
                language: "en".into(),
                translate: false,
                initial_prompt: String::new(),
                use_vad: true,
                use_gpu: true,
                cpu_threads: compute::default_threads(),
                word_timestamps: true,
                api_profile: None,
                vocabulary: Default::default(),
            };
            let audio = speech_core::audio::decode_wav_to_16k_mono(std::path::Path::new(&audio))?;
            if install_midway {
                engines::transcribe_audio(&audio, &cfg, Default::default(), |_, _| {})?;
                eprintln!("before the pack: {:?}", compute::backends_used());
                speech_core::models::gpu_pack::install(Default::default(), |_| {})?;
            }
            let started = std::time::Instant::now();
            let output = engines::transcribe_audio(&audio, &cfg, Default::default(), |_, _| {})?;
            let text: Vec<_> = output.segments.iter().map(|s| s.text.trim()).collect();
            eprintln!("elapsed: {:.2}s for {:.1}s of audio", started.elapsed().as_secs_f64(), audio.len() as f64 / 16_000.0);
            eprintln!("text: {}", text.join(" "));
            // The last entry for a file is the one in use.
            let used: std::collections::BTreeMap<_, _> = compute::backends_used().into_iter().collect();
            for (file, backend) in &used {
                eprintln!("backend: {file} = {backend}");
            }
            anyhow::ensure!(!output.segments.is_empty(), "Parakeet produced no speech");
            if require_cuda {
                // Silero VAD runs on the CPU by design; every GPU model must be on CUDA.
                anyhow::ensure!(
                    used.values().any(|b| *b == "CUDA") && !used.values().any(|b| *b == "DirectML"),
                    "Not every GPU model ran on CUDA"
                );
            }
            Ok(())
        })();
        if let Err(error) = result {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if first.as_ref().is_some_and(|arg| arg == "--install-gpu-pack") {
        // Installs the NVIDIA GPU pack into this copy's model folder, without the UI.
        speech_core::models::set_models_dir(models::app_data_dir().join("models"));
        let (mut last_mb, mut last_file) = (0, 0);
        let result = speech_core::models::gpu_pack::install(Default::default(), |p| {
            let mb = p.bytes_done >> 20;
            if mb >= last_mb + 50 || p.file_index != last_file {
                (last_mb, last_file) = (mb, p.file_index);
                eprintln!("file {}/{}  {} / {} MB  {:.1} MB/s", p.file_index, p.file_count, mb, p.bytes_total.unwrap_or(0) >> 20, p.speed_mb_s);
            }
        });
        if let Err(error) = result {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        eprintln!("installed: {}", speech_core::models::gpu_pack::is_installed());
        return Ok(());
    }
    if first.is_some_and(|arg| arg == "--smoke-whisper") {
        let result = (|| -> anyhow::Result<()> {
            let mut cfg = engines::TranscriptionConfig {
                backend: models::AsrBackend::WhisperCpp,
                model_id: String::new(),
                language: "en".into(),
                translate: false,
                initial_prompt: String::new(),
                use_vad: false,
                use_gpu: true,
                cpu_threads: 2,
                word_timestamps: false,
                api_profile: None,
                vocabulary: Default::default(),
            };
            let model = args.next().ok_or_else(|| anyhow::anyhow!("Missing Whisper model path"))?;
            let audio = args.next().ok_or_else(|| anyhow::anyhow!("Missing smoke test WAV path"))?;
            if let Some(mode) = args.next() {
                anyhow::ensure!(mode == "--cpu", "Expected --cpu or no mode");
                cfg.use_gpu = false;
            }
            let audio = speech_core::audio::decode_wav_to_16k_mono(std::path::Path::new(&audio))?;
            let output = engines::whisper::transcribe_whisper(
                &audio, std::path::Path::new(&model), &cfg,
                Default::default(), &mut |_, _| {},
            )?;
            anyhow::ensure!(!output.segments.is_empty(), "Whisper produced no speech");
            Ok(())
        })();
        if let Err(error) = result {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    #[cfg(windows)]
    if !claim_single_instance(&single_instance_name(), 2000) {
        let paths = launch_paths(std::env::args().skip(1));
        if !paths.is_empty() {
            write_open_request(&paths);
        }
        focus_running_instance();
        return Ok(());
    }
    // Log panics cleanly to disk instead of dying silently
    // The shared engine loads models from Verbatim's own data folder.
    speech_core::models::set_models_dir(models::app_data_dir().join("models"));
    speech_core::models::set_install_hint(ui::models_view::install_hint);
    // Puts the optional NVIDIA GPU pack where ONNX Runtime looks for it.
    if let Err(e) = speech_core::models::gpu_pack::activate() {
        eprintln!("NVIDIA GPU pack: {e:#}");
    }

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
            .with_title(window_title())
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
