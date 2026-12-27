//! The transcription app as a library. [`run`] starts it with an [`AppSpec`], which sets the
//! name, colors, icon and folders, and can add pages of its own through an [`Extension`].
//! See [`spec`](mod@spec) for branding and [`ext`] for extra pages.

pub mod audio;
pub mod crash;
pub mod ext;
pub mod focus;
pub mod job;
pub mod scripts;
pub mod search;
pub mod models;
pub mod own_file;
pub mod paint;
pub mod project;
pub mod recorded;
pub mod recycle;
pub mod spec;
#[doc(hidden)]
pub mod stage;
pub mod storage;
pub mod theme;
pub mod this_pc;
pub mod ui;
pub mod update;
pub mod url_import;
pub mod voices;
pub mod wordpacks;
pub mod worker;

pub use eframe::{self, egui};
pub use ext::{Extension, Host, LineRef, NavItem};
pub use spec::{AppSpec, UpdateFeed, VERBATIM};
pub use speech_core::{self, compute, diarize, engines, safe_file, separation};
pub use theme::Palette;

use std::io::Write;
use ui::VerbatimApp;

fn window_icon(ico: &[u8]) -> egui::IconData {
    let image = image::load_from_memory_with_format(
        ico,
        image::ImageFormat::Ico,
    )
    .expect("bundled app icon must be valid")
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

/// Files given on the command line, as Explorer passes them for "Open with" and for files dropped
/// on the app's icon. Options start with `--`.
pub fn launch_paths(args: impl Iterator<Item = impl Into<std::ffi::OsString>>) -> Vec<std::path::PathBuf> {
    args.map(Into::into)
        // Names can hold broken Unicode, which only the lossy text turns into something readable.
        .filter(|a| !a.to_string_lossy().starts_with("--") && !a.to_string_lossy().trim().is_empty())
        .map(|arg| from_start_folder(std::path::Path::new(&arg)))
        .collect()
}

static START_FOLDER: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// A path from the command line, which counts from the folder the app was started in.
pub fn from_start_folder(path: &std::path::Path) -> std::path::PathBuf {
    let full = START_FOLDER.get().map_or_else(|| path.to_path_buf(), |folder| folder.join(path));
    std::path::absolute(&full).unwrap_or(full)
}

/// Explorer starts the app in the folder of the opened file, where Windows would also look for
/// libraries and programs. Moves to the app's own folder, which also leaves that one free to
/// rename or delete.
fn leave_start_folder() {
    if let Ok(folder) = std::env::current_dir() {
        let _ = START_FOLDER.set(folder);
    }
    if let Some(own) = std::env::current_exe().ok().as_deref().and_then(std::path::Path::parent) {
        let _ = std::env::set_current_dir(own);
    }
}

/// Every question for a file or folder starts here. In a test, which nobody could answer, it panics.
pub fn file_dialog() -> rfd::FileDialog {
    assert!(this_pc::is_the_app(), "a test opened a file dialog");
    rfd::FileDialog::new()
}

/// Shows a folder in Explorer, or a file in the program that opens such files.
pub fn open_folder(folder: &std::path::Path) -> std::io::Result<()> {
    if !this_pc::is_the_app() {
        return Ok(());
    }
    let windows = std::env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), std::path::PathBuf::from);
    let mut cmd = speech_core::program::command(&windows.join("explorer.exe"), "").map_err(std::io::Error::other)?;
    cmd.arg(folder).let_go()
}

#[test]
fn programs_are_only_started_in_one_way() {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    assert_eq!(speech_core::program::other_ways(&source), [""; 0], "use speech_core::program::command");
}

/// A crash or a full drive must not leave half a file where a whole one was.
#[test]
fn files_are_only_written_in_one_way() {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut others = safe_file::other_writers(&source);
    // Pictures of the window for tests, and downloads and copies under a name of their own that are renamed when they are whole,
    // and the log of a program that runs.
    let known = [
        "stage.rs: ",
        // Empty: only its time counts.
        "mod.rs: let _ = fs::File::create(marker).and_then(|f| f.set_modified(SystemTime::now()));",
        "look.rs: ",
        "update.rs: let mut file = std::fs::File::create(&path)?;",
        "url_import.rs: let mut out = File::create(&part).context(",
        "url_import.rs: cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(File::create(&log)?);",
        "wordpacks.rs: let stored = std::fs::write(&part, raw)",
    ];
    others.retain(|line| !known.iter().any(|known| line.starts_with(known)));
    assert_eq!(others, [""; 0], "use safe_file::write");
}

/// Then no test can put a window on the desktop of whoever runs it.
#[test]
fn dialogs_are_only_opened_in_one_way() {
    fn look(folder: &std::path::Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                look(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                found.extend(text.lines().filter(|l| l.contains(concat!("rfd", "::"))).map(|l| l.trim().to_string()));
            }
        }
    }
    let mut found = Vec::new();
    look(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
    // The function, what it returns, and the message before there is a window.
    assert_eq!(found.len(), 3, "use crate::file_dialog: {found:#?}");
}

fn open_request_file() -> std::path::PathBuf {
    models::app_data_dir().join("open-request.txt")
}

/// A second launch hands its files to the running copy through this file.
fn write_open_request(paths: &[std::path::PathBuf]) -> std::io::Result<()> {
    let mut lines = String::new();
    for p in paths {
        match p.to_str() {
            Some(path) => lines.push_str(path),
            None => lines.push_str(&spelled_out(p)),
        }
        lines.push('\n');
    }
    open_request_writer(&open_request_file())?.write_all(lines.as_bytes())
}

/// A path that isn't valid Unicode, as `*` and the numbers of its characters. No path has a `*`.
fn spelled_out(path: &std::path::Path) -> String {
    #[cfg(windows)]
    {
        let units = std::os::windows::ffi::OsStrExt::encode_wide(path.as_os_str());
        units.fold(String::from("*"), |text, unit| text + &format!("{unit:04x}"))
    }
    #[cfg(not(windows))]
    path.to_string_lossy().into_owned()
}

/// The path in a line of the request.
fn read_path(line: &str) -> std::path::PathBuf {
    #[cfg(windows)]
    if let Some(units) = line.strip_prefix('*') {
        let units: Option<Vec<u16>> = units.as_bytes().chunks(4).map(|n| u16::from_str_radix(std::str::from_utf8(n).ok()?, 16).ok()).collect();
        if let Some(units) = units {
            return <std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&units).into();
        }
    }
    line.into()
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
    options.create(true).append(true);
    // The running copy may be taking the file at this moment.
    let start = std::time::Instant::now();
    loop {
        match options.open(file) {
            Err(_) if start.elapsed().as_secs() < 2 => std::thread::sleep(std::time::Duration::from_millis(10)),
            opened => return opened,
        }
    }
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
    let taken = file.with_extension("taken");
    // One that couldn't be read or removed last time goes first.
    if !taken.exists() {
        if !file.exists() {
            return None;
        }
        std::fs::rename(file, &taken).ok()?;
    }
    let written = taken.metadata().and_then(|m| m.modified()).ok()?;
    let text = std::fs::read(&taken).ok()?;
    std::fs::remove_file(&taken).ok()?;
    // Nobody took it, because the running copy was closing. Much later it would only surprise.
    if written.elapsed().is_ok_and(|age| age > std::time::Duration::from_secs(3600)) {
        return None;
    }
    let text = String::from_utf8_lossy(&text);
    let paths: Vec<_> = text.lines().filter(|l| !l.trim().is_empty()).map(read_path).collect();
    (!paths.is_empty()).then_some(paths)
}

#[test]
fn launch_files_reach_the_running_copy() {
    let relative = launch_paths(std::iter::once("call.verbatim.json".to_string()));
    assert_eq!(relative, [std::env::current_dir().unwrap().join("call.verbatim.json")]);
    let args = ["--tab=review", "C:\\Calls\\Café call.verbatim.json", ""].map(String::from);
    assert_eq!(launch_paths(args.into_iter()), [std::path::PathBuf::from("C:\\Calls\\Café call.verbatim.json")]);
    #[cfg(windows)]
    {
        // A name Windows accepts although it isn't valid Unicode.
        use std::os::windows::ffi::OsStringExt;
        let broken = std::ffi::OsString::from_wide(&[0x43, 0x3A, 0x5C, 0xD800, 0x2E, 0x77, 0x61, 0x76]);
        assert_eq!(launch_paths(std::iter::once(broken.clone())), [std::path::PathBuf::from(broken)]);
    }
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

/// The mutex is only seen in the same Windows session. This file is seen by everyone who
/// uses the data folder, also when another user is signed in or the folder is on a network.
/// `None` if someone else has it. Released when the process ends.
fn claim_data_dir(dir: &std::path::Path, wait: std::time::Duration) -> Option<Option<std::fs::File>> {
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("in-use.lock"));
    let Ok(file) = file else { return Some(None) }; // Can't tell; don't block startup.
    let end = std::time::Instant::now() + wait;
    loop {
        match file.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < end => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(std::fs::TryLockError::WouldBlock) => return None,
            _ => return Some(Some(file)),
        }
    }
}

#[test]
fn a_data_folder_is_used_once_however_it_is_reached() {
    let dir = tempfile::tempdir().unwrap();
    let wait = std::time::Duration::from_millis(60);
    let first = claim_data_dir(dir.path(), wait).unwrap();
    assert!(first.is_some());
    let other_spelling = std::path::PathBuf::from(dir.path().to_string_lossy().to_uppercase()).join(".");
    assert!(claim_data_dir(&other_spelling, wait).is_none());
    drop(first);
    assert!(claim_data_dir(dir.path(), wait).is_some());
}

/// For problems before there is a window.
fn show_problem(text: &str) {
    rfd::MessageDialog::new().set_level(rfd::MessageLevel::Warning).set_title(spec::app_name()).set_description(text).show();
}

#[cfg(windows)]
fn focus_running_instance() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE};
    let title: Vec<u16> = spec::spec().full_title().encode_utf16().chain(std::iter::once(0)).collect();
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
    let icon = window_icon(VERBATIM.icon_ico);
    assert!(icon.width >= 32 && icon.width == icon.height);
    assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
}

/// Runs the app until its window closes, or one of the `--smoke-*` checks without a window.
pub fn run(spec: AppSpec) -> eframe::Result<()> {
    let ended = run_until_closed(spec);
    if let Err(e) = &ended {
        eprintln!("Error: {e:?}");
    }
    // All is saved and dropped. A job that was still going on may be opening a model right now.
    speech_core::program::leave(ended.is_err().into())
}

fn run_until_closed(spec: AppSpec) -> eframe::Result<()> {
    this_pc::this_is_the_app();
    speech_core::program::no_error_windows();
    // Takes the current folder out of every library search from here on. Those the app is linked
    // with are covered by a linker option (build-support/windows.rs).
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::LibraryLoader::SetDllDirectoryW([0u16].as_ptr());
    }
    let app = spec::install(spec);
    if let Err(e) = app.check_data_dir() {
        show_problem(&e.to_string());
        return Ok(());
    }
    recycle::use_windows_bin();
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
            speech_core::models::set_models_dir(app.models_dir());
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
            speech_core::program::leave(1);
        }
        return Ok(());
    }
    if first.as_ref().is_some_and(|arg| arg == "--smoke-crash") {
        if let Err(error) = crash::smoke(app, args) {
            eprintln!("{error:#}");
            speech_core::program::leave(1);
        }
        return Ok(());
    }
    if first.as_ref().is_some_and(|arg| arg == "--install-gpu-pack") {
        // Installs the NVIDIA GPU pack into this copy's model folder, without the UI.
        speech_core::models::set_models_dir(app.models_dir());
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
            speech_core::program::leave(1);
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
            speech_core::program::leave(1);
        }
        return Ok(());
    }
    leave_start_folder();
    #[cfg(windows)]
    if !claim_single_instance(&app.mutex_name(), 2000) {
        let paths = launch_paths(std::env::args_os().skip(1));
        if !paths.is_empty() {
            if write_open_request(&paths).is_err() {
                show_problem(&format!("{} is already running but could not take the files. Open them in its window.", app.name));
            }
        }
        focus_running_instance();
        return Ok(());
    }
    let Some(_in_use) = claim_data_dir(&models::app_data_dir(), std::time::Duration::from_secs(2)) else {
        show_problem(&format!("{} is already open, perhaps for another user of this PC. Close it there first.", app.name));
        return Ok(());
    };
    let _watch = crash::watch(app);
    if let Err(e) = storage::Storage::open() {
        show_problem(&format!("{} can't open its settings and project list. Nothing was changed.\n\n{e:#}\n\n{}", app.name, models::app_data_dir().display()));
        return Ok(());
    }
    // Log panics cleanly to disk instead of dying silently
    // The shared engine loads models from the folder this app chose.
    speech_core::models::set_models_dir(app.models_dir());
    speech_core::models::set_install_hint(ui::models_view::install_hint);
    // Puts the optional NVIDIA GPU pack where ONNX Runtime looks for it.
    if let Err(e) = speech_core::models::gpu_pack::activate() {
        eprintln!("NVIDIA GPU pack: {e:#}");
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(window_icon(app.icon_ico))
            .with_title(app.full_title())
            .with_inner_size([1380.0, 840.0])
            .with_min_inner_size([960.0, 620.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        app.name,
        native_options,
        Box::new(|cc| Ok(Box::new(VerbatimApp::new(cc)))),
    )
}

/// Opening several files at once starts one short-lived copy per file, while the running copy polls.
#[cfg(windows)]
#[test]
fn files_handed_over_at_once_all_arrive() {
    use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("open-request.txt");
    let done = Arc::new(AtomicBool::new(false));
    let writers: Vec<_> = (0..8).map(|w| {
        let file = file.clone();
        std::thread::spawn(move || (0..200).filter(|n| {
            // The body of write_open_request, which ignores the error.
            match crate::open_request_writer(&file) {
                Ok(mut f) => { f.write_all(format!("C:\\{w}-{n}.wav\n").as_bytes()).unwrap(); false }
                Err(_) => true,
            }
        }).count())
    }).collect();
    let reader = {
        let (file, done) = (file.clone(), done.clone());
        std::thread::spawn(move || {
            let mut got = 0;
            loop {
                let last = done.load(Ordering::SeqCst);
                got += crate::take_open_request_from(&file).map_or(0, |p| p.len());
                if last && !file.exists() { return got; }
            }
        })
    };
    let refused: usize = writers.into_iter().map(|w| w.join().unwrap()).sum();
    done.store(true, Ordering::SeqCst);
    let got = reader.join().unwrap();
    assert_eq!((got, refused), (1600, 0), "(arrived, silently refused)");
}

/// A request nobody took (the running copy was closing) opens at the next start, days later.
#[test]
fn an_old_open_request_is_not_replayed() {
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("open-request.txt");
    std::fs::write(&file, "C:\\old.wav\n").unwrap();
    let week = std::time::SystemTime::now() - Duration::from_secs(7 * 86400);
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(week).unwrap();
    assert!(crate::take_open_request_from(&file).is_none());
}

/// Explorer can open such a file, and `launch_paths` keeps its name. The way to a running copy loses it.
#[cfg(windows)]
#[test]
fn a_name_with_broken_unicode_reaches_the_running_copy() {
    use std::os::windows::ffi::OsStringExt;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(std::ffi::OsString::from_wide(&[0x61, 0xD800, 0x2E, 0x77, 0x61, 0x76]));
    std::fs::write(&file, b"x").unwrap();
    std::fs::create_dir_all(models::app_data_dir()).unwrap();
    write_open_request(std::slice::from_ref(&file)).unwrap();
    let got = take_open_request().unwrap();
    assert!(got[0].exists(), "handed over as {:?}, which is no file", got[0]);
}
