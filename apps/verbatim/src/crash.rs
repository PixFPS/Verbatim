//! What happened when the app crashed, in a small text file in its `logs` folder. Nothing is sent
//! anywhere, and nothing of the user's is in it: no names of files, no spoken text, no folders.
//!
//! - A panic writes its report itself, also one that only ends a transcription.
//! - Everything else, such as a graphics driver that reads where nothing is, may have broken the
//!   app's memory. So only a few notes go into a file that is open since the start. The next start
//!   makes the report from them.
//! - Rust can stop the app at once, as when Whisper loses the graphics card. It says why on stderr,
//!   which goes into the notes as well.
//! - Some ends leave no time at all. Then the next start asks Windows, which notes crashes in its
//!   event log. The PC losing power or the Task Manager is no crash, and in none of these.
use crate::spec::AppSpec;
use crate::this_pc::{registry_number, registry_text};
use chrono::{DateTime, Local, Utc};
use std::ffi::{c_char, c_void, CStr};
use std::fmt::{self, Write as _};
use std::fs::{self, File};
use std::os::windows::fs::FileExt;
use std::io::{IsTerminal, Seek, SeekFrom};
use std::os::windows::io::{AsRawHandle, IntoRawHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;
use windows_sys::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, RtlCaptureStackBackTrace, RtlPcToFileHeader, SetUnhandledExceptionFilter, EXCEPTION_POINTERS, LPTOP_LEVEL_EXCEPTION_FILTER,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, GetThreadDescription};

/// Of older reports only the newest stay.
const KEPT: usize = 5;
/// While the app runs, and what a run that didn't end in order left behind.
const RUNNING: &str = "running.notes";
const ENDED: &str = "ended.notes";
/// A report nobody has answered yet ends like this, the others only in `.txt`.
const NEW: &str = ".new.txt";

// The parts of the notes: who runs, what it is doing, the last C++ error and what it was doing
// then, the crash. Each is text up to a zero. After them comes what went to stderr.
const TASK: usize = 200;
const TASKS: usize = 8;
const DOING: u64 = 256;
const THROWN: u64 = DOING + (TASK * TASKS) as u64;
const THEN: u64 = THROWN + 4096;
const CRASH: u64 = THEN + (TASK * TASKS) as u64;
const END: u64 = CRASH + 8192;

static NOTES: OnceLock<File> = OnceLock::new();
static BEFORE: OnceLock<LPTOP_LEVEL_EXCEPTION_FILTER> = OnceLock::new();
static MAIN_THREAD: AtomicU32 = AtomicU32::new(0);
static CRASHED: AtomicBool = AtomicBool::new(false);

fn folder() -> PathBuf {
    crate::models::app_data_dir().join("logs")
}

/// Dropped when the app ends in order.
pub struct Watch(PathBuf, Option<std::os::windows::io::RawHandle>);

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(before) = self.1 {
            unsafe { SetStdHandle(STD_ERROR_HANDLE, before) };
        }
        let _ = fs::remove_file(&self.0);
    }
}

/// From here on a crash leaves something behind. Only for the one copy that uses the data folder.
pub fn watch(app: &'static AppSpec) -> Watch {
    let folder = folder();
    let _ = fs::create_dir_all(&folder);
    let running = folder.join(RUNNING);
    let _ = fs::rename(&running, folder.join(ENDED));
    MAIN_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
    let notes = File::options().read(true).write(true).create(true).truncate(true).open(&running);
    // Written whole, so that a full drive can't refuse the notes later.
    if let Some(notes) = notes.ok().filter(|notes| notes.seek_write(&[0; END as usize], 0).is_ok()) {
        let _ = NOTES.set(notes);
        let mut out = Notes::at(0, DOING);
        let _ = write!(out, "{} {} {:x} {}", std::process::id(), Utc::now().timestamp(), own_image().map_or(0, |own| own.stamp()), app.version);
        out.flush();
    }
    std::panic::set_hook(Box::new(|info| on_panic(info)));
    // SAFETY: the functions fit what they are given for, and stay for as long as the app runs.
    unsafe {
        let _ = BEFORE.set(SetUnhandledExceptionFilter(Some(on_exception)));
        AddVectoredExceptionHandler(0, Some(on_throw));
        signal(SIGABRT, on_abort);
        ggml_set_abort_callback(Some(on_whisper_abort));
    }
    Watch(running.clone(), keep_stderr(&running))
}

/// Returns where it went before. A terminal keeps it: someone reads it there.
fn keep_stderr(running: &Path) -> Option<std::os::windows::io::RawHandle> {
    let before = std::io::stderr();
    let mut notes = File::options().write(true).open(running).ok().filter(|_| !before.is_terminal())?;
    notes.seek(SeekFrom::Start(END)).ok()?;
    let before = before.as_raw_handle();
    // SAFETY: the handle stays open for as long as the app runs.
    unsafe { SetStdHandle(STD_ERROR_HANDLE, notes.into_raw_handle()) };
    Some(before)
}

const SIGABRT: i32 = 22;

unsafe extern "C" {
    fn signal(which: i32, handler: extern "C" fn(i32)) -> usize;
    /// Of whisper.cpp, which speech-core is linked with. It says what is wrong and then aborts.
    fn ggml_set_abort_callback(callback: Option<unsafe extern "C" fn(*const c_char)>) -> Option<unsafe extern "C" fn(*const c_char)>;
}

/// Something that takes a while. A report says that it was going on, until this is dropped.
pub struct Doing {
    place: Option<usize>,
    what: String,
    step: parking_lot::Mutex<String>,
}

static TAKEN: [AtomicBool; TASKS] = [const { AtomicBool::new(false) }; TASKS];

/// `what` must not hold anything of the user's, such as a title, a file or the name of a profile.
pub fn doing(what: impl Into<String>) -> Doing {
    let place = TAKEN.iter().position(|taken| !taken.swap(true, Ordering::AcqRel));
    let doing = Doing { place, what: what.into(), step: Default::default() };
    doing.note(&doing.what);
    doing
}

impl Doing {
    /// How far it is. The same rule holds for it.
    pub fn step(&self, step: &str) {
        let mut now = self.step.lock();
        if *now != step {
            step.clone_into(&mut now);
            self.note(&format!("{}: {step}", self.what));
        }
    }

    fn note(&self, text: &str) {
        let (Some(notes), Some(place)) = (NOTES.get(), self.place) else { return };
        let mut bytes = [0; TASK];
        let len = text.floor_char_boundary(TASK - 1);
        bytes[..len].copy_from_slice(&text.as_bytes()[..len]);
        let _ = notes.seek_write(&bytes, DOING + (place * TASK) as u64);
    }
}

impl Drop for Doing {
    fn drop(&mut self) {
        self.note("");
        if let Some(place) = self.place {
            TAKEN[place].store(false, Ordering::Release);
        }
    }
}

/// Which model does the work, in words that are the same on every PC.
pub fn model(backend: crate::models::AsrBackend, id: &str, gpu: bool) -> String {
    if backend == crate::models::AsrBackend::OpenAiApi {
        return "an online provider".into();
    }
    // The name of a model that the user added is the name of a file.
    let name = crate::models::find_spec(id).map_or("a model of the user's own", |spec| spec.name);
    format!("{name}, graphics card {}", if gpu { "allowed" } else { "turned off" })
}

// ---- While it crashes. Nothing here may take memory from the heap, which may be what is broken,
// or wait for anything. A panic goes another way.

/// Writes into a part of the notes.
struct Notes {
    at: u64,
    end: u64,
    len: usize,
    bytes: [u8; 512],
}

impl Notes {
    fn at(at: u64, end: u64) -> Self {
        Self { at, end, len: 0, bytes: [0; 512] }
    }

    fn flush(&mut self) {
        let len = self.len.min(self.end.saturating_sub(self.at) as usize);
        if let Some(notes) = NOTES.get() {
            let _ = notes.seek_write(&self.bytes[..len], self.at);
        }
        self.at += len as u64;
        self.len = 0;
    }
}

impl fmt::Write for Notes {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            if self.len == self.bytes.len() {
                self.flush();
            }
            self.bytes[self.len] = byte;
            self.len += 1;
        }
        Ok(())
    }
}

/// Notes the first crash. `what` comes first, then what can go wrong itself.
fn crashed(what: fmt::Arguments, at: *const c_void) {
    if CRASHED.swap(true, Ordering::AcqRel) {
        return;
    }
    let mut out = Notes::at(CRASH, END - 1);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_secs());
    let _ = writeln!(out, "time {now}\n{what}");
    out.flush();
    let _ = write_calls(&mut out, at);
    out.flush();
    note_thread(&mut out);
}

fn note_thread(out: &mut Notes) {
    let thread = unsafe { GetCurrentThreadId() };
    let _ = write!(out, "thread {thread}");
    if thread == MAIN_THREAD.load(Ordering::Relaxed) {
        let _ = write!(out, " (main)");
    }
    out.flush();
    let mut name = std::ptr::null_mut();
    // SAFETY: Windows makes the text, which ends in zero. It is never given back: the app ends.
    unsafe {
        if GetThreadDescription(GetCurrentThread(), &mut name) >= 0 && !name.is_null() {
            let _ = out.write_str(" ");
            let units = (0..64).map(|i| *name.add(i)).take_while(|unit| *unit != 0);
            char::decode_utf16(units).flatten().for_each(|c| _ = out.write_char(c));
        }
    }
    out.flush();
}

unsafe extern "system" fn on_exception(info: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: Windows gives both, and they stay until this returns.
    let record = unsafe { &*(*info).ExceptionRecord };
    let [how, address, ..] = record.ExceptionInformation;
    crashed(format_args!("code {:x} {how} {address:x}", record.ExceptionCode as u32), record.ExceptionAddress);
    // Then what would have happened without this. In the end Windows notes the crash too.
    match BEFORE.get() {
        Some(Some(before)) => unsafe { before(info) },
        _ => 0,
    }
}

/// `abort()` of C and C++, also after an error in C++ that nobody took.
extern "C" fn on_abort(_: i32) {
    crashed(format_args!("abort"), std::ptr::null());
}

unsafe extern "C" fn on_whisper_abort(message: *const c_char) {
    // SAFETY: a text of whisper.cpp that ends in zero.
    let message = unsafe { CStr::from_ptr(message) }.to_str().unwrap_or_default();
    crashed(format_args!("abort {}", message.lines().next().unwrap_or_default()), std::ptr::null());
}

/// The kind of exception that C++ throws. So does a panic.
const CPP: u32 = 0xE06D_7363;

/// Sees every error that C++ throws, before anyone takes it. If it then gets to Rust, that ends the
/// app at once, and this is all there is to know: that is how Whisper loses the graphics card.
unsafe extern "system" fn on_throw(info: *mut EXCEPTION_POINTERS) -> i32 {
    static BUSY: AtomicBool = AtomicBool::new(false);
    // SAFETY: as above, and the compiler puts the name of what is thrown where `thrown` looks.
    let record = unsafe { &*(*info).ExceptionRecord };
    if record.ExceptionCode as u32 == CPP && record.NumberParameters == 4 {
        let name = unsafe { thrown(record.ExceptionInformation[2] as _, record.ExceptionInformation[3] as _) };
        if let Some(name) = name.filter(|name| *name != "rust_panic" && !BUSY.swap(true, Ordering::AcqRel)) {
            let mut out = Notes::at(THROWN, THEN);
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_secs());
            let _ = writeln!(out, "time {now}\nerror {name}");
            let _ = write_calls(&mut out, std::ptr::null());
            note_thread(&mut out);
            let _ = out.write_str("\0");
            out.flush();
            // On its way to Rust it ends each `Doing`.
            let mut doing = [0; TASK * TASKS];
            if let Some(notes) = NOTES.get().filter(|notes| notes.seek_read(&mut doing, DOING).is_ok()) {
                let _ = notes.seek_write(&doing, THEN);
            }
            BUSY.store(false, Ordering::Release);
        }
    }
    0
}

/// ThrowInfo, CatchableTypeArray, CatchableType and TypeDescriptor of the Microsoft compiler. All
/// but the first are found by their distance from the start of the module.
unsafe fn thrown(info: *const u8, module: *const u8) -> Option<&'static str> {
    if info.is_null() || module.is_null() {
        return None;
    }
    unsafe {
        let next = |at: *const u8, offset| module.add(number(at.add(offset)) as usize);
        let types = next(info, 12);
        let name = next(next(types, 4), 4).add(16);
        CStr::from_ptr(name.cast()).to_str().ok()
    }
}

/// Where the thread is and who called it, the last one first, each as its module and the distance
/// from its start. Begins at `at`, if that is where it stopped.
fn write_calls(out: &mut impl fmt::Write, at: *const c_void) -> fmt::Result {
    let mut calls = [std::ptr::null_mut(); 62];
    // SAFETY: the list has room for that many.
    let count = unsafe { RtlCaptureStackBackTrace(0, calls.len() as u32, calls.as_mut_ptr(), std::ptr::null_mut()) };
    let calls = &calls[..usize::from(count)];
    let mut after = 0;
    if !at.is_null() {
        write_call(out, at)?;
        // Before it come Windows and this.
        after = calls.iter().position(|call| call.cast_const() == at).map_or(0, |i| i + 1);
    }
    // They hold where to go on. The call is just before that.
    calls[after..].iter().try_for_each(|call| write_call(out, call.cast_const().wrapping_byte_sub(1)))
}

fn write_call(out: &mut impl fmt::Write, at: *const c_void) -> fmt::Result {
    match Image::around(at) {
        Some(image) => writeln!(out, "call {}+0x{:x}", image.name(), at.addr() - image.0.addr()),
        None => writeln!(out, "call ?+0x{:x}", at.addr()),
    }
}

/// A program or library in memory.
#[derive(Clone, Copy)]
struct Image(*const u8);

/// What the app itself is called in a report, whatever its file is called.
const APP: &str = "app";

fn own_image() -> Option<Image> {
    // SAFETY: only reads where the program is.
    let own = unsafe { GetModuleHandleW(std::ptr::null()) };
    (!own.is_null()).then_some(Image(own.cast()))
}

/// SAFETY: four bytes must be there.
unsafe fn number(at: *const u8) -> u32 {
    unsafe { at.cast::<u32>().read_unaligned() }
}

// SAFETY of all below: Windows has loaded the module, so its headers are whole and in place.
impl Image {
    /// Without the lock that loading libraries takes, which another thread may hold for good.
    fn around(at: *const c_void) -> Option<Self> {
        let mut start = std::ptr::null_mut();
        unsafe { RtlPcToFileHeader(at, &mut start) };
        (!start.is_null()).then_some(Self(start.cast()))
    }

    fn header(self) -> *const u8 {
        unsafe { self.0.add(number(self.0.add(0x3c)) as usize) }
    }

    /// Another one in every build.
    fn stamp(self) -> u64 {
        let [time, size] = [8, 24 + 56].map(|at| u64::from(unsafe { number(self.header().add(at)) }));
        time << 32 | size
    }

    /// As the module calls itself in the list of what it offers.
    fn name(self) -> &'static str {
        if own_image().is_some_and(|own| own.0 == self.0) {
            return APP;
        }
        unsafe {
            match number(self.header().add(24 + 112)) {
                0 => "?",
                offers => CStr::from_ptr(self.0.add(number(self.0.add(offers as usize + 12)) as usize).cast()).to_str().unwrap_or("?"),
            }
        }
    }

    /// The part with all texts that are written in the program.
    fn texts(self) -> &'static [u8] {
        unsafe {
            let header = self.header();
            let (sections, optional) = (header.add(6).cast::<u16>().read_unaligned(), header.add(20).cast::<u16>().read_unaligned());
            let table = std::slice::from_raw_parts(header.add(24 + usize::from(optional)), usize::from(sections) * 40);
            let found = table.chunks(40).find(|section| section.starts_with(b".rdata\0"));
            found.map_or(&[], |s| std::slice::from_raw_parts(self.0.add(number(s[12..].as_ptr()) as usize), number(s[8..].as_ptr()) as usize))
        }
    }
}

// ---- The report.

/// One crash, before anything of the user's is taken out of it.
struct Crash {
    version: String,
    time: DateTime<Local>,
    what: String,
    message: String,
    place: String,
    thread: String,
    /// As `write_calls` writes them, without the word before.
    calls: Vec<String>,
    /// The last error in C++ with its calls.
    thrown: Option<(String, Vec<String>)>,
    doing: Vec<String>,
    /// The app has been updated since, so its names don't fit any more.
    other_build: bool,
}

fn on_panic(info: &std::panic::PanicHookInfo) {
    static PLACES: parking_lot::Mutex<Vec<String>> = parking_lot::Mutex::new(Vec::new());
    let place = info.location().map_or(String::new(), |at| format!("{}:{}", short_place(at.file()), at.line()));
    // The same again and again, as for each recording in a folder, would push out all others.
    match PLACES.try_lock() {
        Some(mut places) if !places.contains(&place) => places.push(place.clone()),
        _ => return,
    }
    let mut calls = String::new();
    let _ = write_calls(&mut calls, std::ptr::null());
    let thread = std::thread::current();
    let mut notes = vec![0; END as usize];
    let read = NOTES.get().map(|file| file.seek_read(&mut notes, 0));
    let message = info.payload_as_str().unwrap_or_default();
    let error = message.split_once("Os { code: ").map(|(_, code)| code.chars().take_while(char::is_ascii_digit).collect::<String>());
    let crash = Crash {
        version: crate::spec::spec().version.into(),
        time: Local::now(),
        what: format!("Panic{}", error.map_or(String::new(), |code| format!(" after Windows error {code}"))),
        message: own_words(message, own_image().map_or(&[], Image::texts)),
        place,
        thread: thread.name().unwrap_or("without a name").into(),
        calls: calls.lines().filter_map(|line| line.strip_prefix("call ")).map(str::to_string).collect(),
        thrown: None,
        doing: if matches!(read, Some(Ok(_))) { tasks(&notes, DOING) } else { vec![] },
        other_build: false,
    };
    let _ = crash.save(&folder());
}

/// A message can repeat what someone said or the name of a file. Only what is written in the
/// program itself is kept, and numbers.
fn own_words(message: &str, program: &[u8]) -> String {
    let mut kept = 0;
    while kept < message.len() {
        let rest = &message[kept..];
        let ends: Vec<usize> = rest.char_indices().map(|(at, c)| at + c.len_utf8()).take(500).collect();
        let known = ends.partition_point(|end| memchr::memmem::find(program, &rest.as_bytes()[..*end]).is_some());
        let mut part = &rest[..known.checked_sub(1).map_or(0, |last| ends[last])];
        if part.len() < rest.len() {
            // What follows may begin like something else in the program.
            part = part.trim_end_matches(char::is_alphanumeric);
        }
        // Short pieces are in there by chance, and so are single words.
        if part.len() < 8 {
            break;
        }
        kept += part.len();
        kept += message[kept..].bytes().take_while(u8::is_ascii_digit).count();
    }
    if kept < message.len() { format!("{}…", &message[..kept]) } else { message.into() }
}

/// Where a file of the source is, without the folder it was built in.
fn short_place(file: &str) -> String {
    let file = file.replace('\\', "/");
    let after = |mark: &str| file.split_once(mark).map(|(_, rest)| rest);
    if let Some(rest) = after("/registry/src/").and_then(|rest| rest.split_once('/')) {
        return rest.1.into();
    }
    if let Some(rest) = after("/git/checkouts/") {
        return rest.into();
    }
    if file.starts_with("/rustc/") {
        return file.splitn(4, '/').last().unwrap_or_default().into();
    }
    if !file.starts_with('/') && !file.contains(':') {
        return file;
    }
    let from = file.rfind("/src/").map_or(file.len(), |src| src).min(file.rfind('/').unwrap_or(0));
    let from = if file[from..].starts_with("/src/") { file[..from].rfind('/').unwrap_or(from) } else { from };
    file[from..].trim_start_matches('/').into()
}

fn text_at(notes: &[u8], from: u64, to: u64) -> String {
    let part = notes.get(from as usize..to as usize).unwrap_or_default();
    String::from_utf8_lossy(part.split(|byte| *byte == 0).next().unwrap_or_default()).into_owned()
}

fn tasks(notes: &[u8], from: u64) -> Vec<String> {
    let all = (0..TASKS as u64).map(|i| from + i * TASK as u64).map(|at| text_at(notes, at, at + TASK as u64));
    all.filter(|task| !task.is_empty()).collect()
}

fn lines_after<'a>(text: &'a str, word: &'static str) -> impl Iterator<Item = &'a str> {
    text.lines().filter_map(move |line| line.strip_prefix(word)?.strip_prefix(' '))
}

/// What Rust says on stderr before it stops the app.
fn last_words(stderr: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stderr);
    text.lines().find(|line| line.starts_with("fatal runtime error: ") || line.starts_with("memory allocation of ")).map(str::to_string)
}

impl Crash {
    /// From what a run left behind and when it last wrote to it. `None` if it was no crash.
    /// `windows` asks what Windows noted about a process that began then.
    fn from_notes(notes: &[u8], written: DateTime<Local>, windows: impl FnOnce(u32, DateTime<Utc>) -> Option<Noted>) -> Option<Self> {
        let head = text_at(notes, 0, DOING);
        let mut head = head.splitn(4, ' ');
        let (pid, began) = (head.next()?.parse().ok()?, DateTime::from_timestamp(head.next()?.parse().ok()?, 0)?);
        let (stamp, version) = (head.next()?, head.next()?.to_string());
        let other_build = own_image().is_none_or(|own| format!("{:x}", own.stamp()) != stamp);
        let calls = |text: &str| lines_after(text, "call").map(str::to_string).collect::<Vec<_>>();
        let at = |text: &str| lines_after(text, "time").next().and_then(|t| DateTime::from_timestamp(t.parse().ok()?, 0)).map(|t| t.with_timezone(&Local));

        let thread = |text: &str| lines_after(text, "thread").next().unwrap_or("not known").to_string();

        let thrown = text_at(notes, THROWN, THEN);
        let (thrown_calls, thrown_thread) = (calls(&thrown), thread(&thrown));
        let thrown = at(&thrown).and_then(|time| Some((format!("{} at {}", class(lines_after(&thrown, "error").next()?), time.format("%H:%M:%S")), thrown_calls)));
        let mut crash = Self {
            version, other_build, thrown,
            time: Local::now(), what: String::new(), message: String::new(), place: String::new(), thread: "not known".into(), calls: vec![],
            doing: tasks(notes, DOING),
        };
        let text = text_at(notes, CRASH, END);
        if let Some(time) = at(&text) {
            crash.time = time;
            crash.calls = calls(&text);
            crash.thread = thread(&text);
            if let Some(code) = lines_after(&text, "code").next() {
                let mut numbers = code.split(' ').map(|n| u64::from_str_radix(n, 16).unwrap_or_default());
                let code = numbers.next().unwrap_or_default() as u32;
                crash.what = meaning(code);
                if code == ACCESS_VIOLATION {
                    let how = match numbers.next() { Some(0) => "reading", Some(1) => "writing", _ => "running code" };
                    let _ = write!(crash.what, ", {how} at 0x{:x}", numbers.next().unwrap_or_default());
                }
            } else {
                crash.what = "A library stopped the app (abort)".into();
                // `file:line: what is wrong`, as whisper.cpp says it.
                if let Some((place, said)) = lines_after(&text, "abort").next().and_then(|m| m.split_once(": ")) {
                    crash.place = short_place(place);
                    crash.message = if said.starts_with("GGML_ASSERT(") { said.into() } else { own_words(said, own_image().map_or(&[], Image::texts)) };
                }
            }
        } else if let Some(said) = last_words(notes.get(END as usize..).unwrap_or_default()) {
            // Nothing is written after them.
            crash.time = written;
            crash.what = "Rust stopped the app".into();
            crash.message = own_words(&said, own_image().map_or(&[], Image::texts));
            if said.contains("foreign exception") {
                (crash.thread, crash.doing) = (thrown_thread, tasks(notes, THEN));
            }
        } else {
            let noted = windows(pid, began)?;
            crash.time = noted.time.with_timezone(&Local);
            crash.what = format!("{}, as noted by Windows", meaning(noted.code));
            crash.calls = vec![noted.at];
        }
        Some(crash)
    }

    fn text(&self, app: &str) -> String {
        let functions = if self.other_build { None } else { functions() };
        let functions = functions.as_deref().map(by_place);
        let named = |calls: &[String]| {
            let name = |call: &String| function_at(functions.as_ref()?, u32::from_str_radix(call.strip_prefix(APP)?.strip_prefix("+0x")?, 16).ok()?).map(str::to_string);
            let mut lines: Vec<_> = calls.iter().map(|call| name(call).map_or(call.clone(), |name| format!("{name}  ({call})"))).collect();
            // What a panic and this file did themselves.
            let own = lines.iter().take(20).rposition(|line| ["crash::write_call", "crash::crashed", "crash::on_panic", "crash::on_abort", "crash::on_whisper", "crash::on_throw", "crash::watch", "panicking::"].iter().any(|own| line.contains(own)));
            lines.drain(..own.map_or(0, |last| last + 1).min(lines.len().saturating_sub(1)));
            // A function that called itself until the stack was full.
            lines.dedup();
            lines
        };
        let mut text = format!(
            "{app} crash report\n\nThis file is only on this PC, and {app} never sends it anywhere. Names of files, spoken\n\
             text and folders are left out, shown as \"…\". You can read it, send it to someone, or delete it.\n\n"
        );
        let mut row = |name: &str, value: &str| {
            if !value.is_empty() {
                let _ = writeln!(text, "{name:<10}{value}");
            }
        };
        row("Version", &self.version);
        row("Time", &self.time.format("%Y-%m-%d %H:%M:%S").to_string());
        row("What", &self.what);
        row("Message", &self.message);
        row("Place", &self.place);
        row("Thread", &self.thread);
        self.doing.iter().for_each(|task| row("Doing", task));
        row("Windows", &windows_version());
        graphics_cards().iter().for_each(|card| row("Graphics", card));
        if !self.calls.is_empty() {
            let _ = writeln!(text, "\nCalls, the last one first:");
        }
        named(&self.calls).iter().for_each(|call| _ = writeln!(text, "  {call}"));
        if let Some((error, calls)) = &self.thrown {
            let _ = writeln!(text, "\nLast error in C++, which may have been harmless: {error}");
            named(calls).iter().for_each(|call| _ = writeln!(text, "  {call}"));
        }
        if functions.is_none() {
            let why = if self.other_build { "The app was updated since" } else { "This copy was built without them" };
            let _ = writeln!(text, "\nNames of functions are missing. {why}.");
        }
        text
    }

    fn save(&self, folder: &Path) -> std::io::Result<()> {
        let name = format!("crash-{}{NEW}", self.time.format("%Y%m%d-%H%M%S-%3f"));
        crate::safe_file::write(&folder.join(name), self.text(crate::spec::app_name()).as_bytes())?;
        reports(folder).iter().rev().skip(KEPT).for_each(|old| _ = fs::remove_file(old));
        Ok(())
    }
}

/// All reports, the oldest first.
fn reports(folder: &Path) -> Vec<PathBuf> {
    let files = fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path());
    let mut found: Vec<_> = files.filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("crash-") && n.ends_with(".txt"))).collect();
    found.sort();
    found
}

/// The newest report that nobody has answered yet. Makes the one of the last run first. Can take
/// a few seconds.
pub fn unanswered() -> Option<PathBuf> {
    let folder = folder();
    let ended = folder.join(ENDED);
    if let Ok(notes) = fs::read(&ended) {
        let written = ended.metadata().and_then(|file| file.modified()).map_or_else(|_| Local::now(), DateTime::from);
        // Windows may still be writing about it if the app is started again at once.
        let windows = |pid, began| from_windows(pid, began).or_else(|| {
            std::thread::sleep(std::time::Duration::from_secs(1));
            from_windows(pid, began)
        });
        if let Some(crash) = Crash::from_notes(&notes, written, windows) {
            // A panic can end the app as well, and has its report already.
            let told = crash.calls.len() < 2 && reports(&folder).last().and_then(|p| p.metadata().ok()?.modified().ok()).is_some_and(|at| {
                let apart = crash.time.with_timezone(&Utc) - DateTime::<Utc>::from(at);
                apart.num_seconds().abs() < 10
            });
            if !told {
                let _ = crash.save(&folder);
            }
        }
        let _ = fs::remove_file(ended);
    }
    reports(&folder).pop().filter(|newest| newest.to_string_lossy().ends_with(NEW))
}

/// Nobody is asked about it again. Shows it first, if that is wanted.
pub fn answer(report: PathBuf, show: bool) {
    let _ = std::thread::Builder::new().name("crash report".into()).spawn(move || {
        let known = PathBuf::from(report.to_string_lossy().replace(NEW, ".txt"));
        let now = if fs::rename(&report, &known).is_ok() { known } else { report };
        if show {
            if let Err(e) = crate::open_folder(&now) {
                tracing::warn!("Could not show the crash report: {e}");
            }
        }
    });
}

const ACCESS_VIOLATION: u32 = 0xC000_0005;

fn meaning(code: u32) -> String {
    let what = match code {
        ACCESS_VIOLATION => "Access violation",
        0xC000_0006 => "A file could not be read from its drive",
        0xC000_001D => "An instruction this processor doesn't have",
        0xC000_0094 => "Division by zero",
        0xC000_00FD => "Stack overflow",
        0xC000_0374 => "Damaged memory (heap)",
        0xC000_0409 => "The app stopped itself",
        CPP => "An error in C++ that nobody took",
        _ => "Exception",
    };
    format!("{what} (0x{code:08X})")
}

/// `.?AVDeviceLostError@vk@@` is `vk::DeviceLostError`.
fn class(name: &str) -> String {
    let plain = name.strip_prefix(".?A").map(|n| n[1..].trim_end_matches('@')).filter(|n| !n.contains(['?', '$']));
    plain.map_or(name.into(), |n| n.rsplit('@').collect::<Vec<_>>().join("::"))
}

fn windows_version() -> String {
    use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let text = |name| registry_text(HKEY_LOCAL_MACHINE, KEY, name).unwrap_or_default();
    let build = text("CurrentBuild");
    let name = if build.parse().is_ok_and(|b: u32| b >= 22000) { "11" } else { "10" };
    format!("{name} {}, build {build}.{}", text("DisplayVersion"), registry_number(HKEY_LOCAL_MACHINE, KEY, "UBR").unwrap_or_default())
}

/// With the version of the driver, as the Device Manager lists them.
fn graphics_cards() -> Vec<String> {
    use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    let card = |i: u32| {
        let key = format!(r"SYSTEM\CurrentControlSet\Control\Class\{{4d36e968-e325-11ce-bfc1-08002be10318}}\{i:04}");
        let text = |name| registry_text(HKEY_LOCAL_MACHINE, &key, name);
        Some(format!("{}, driver {}", text("DriverDesc")?, text("DriverVersion")?))
    };
    (0..16).filter_map(card).collect()
}

/// What Windows noted about a crash.
struct Noted {
    time: DateTime<Utc>,
    code: u32,
    at: String,
}

/// Looks for the end of this process in the event log. Windows keeps it for every program, also
/// where its error reports are turned off.
fn from_windows(pid: u32, began: DateTime<Utc>) -> Option<Noted> {
    use windows::core::HSTRING;
    use windows_sys::Win32::System::EventLog::{EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRender, EvtRenderEventXml};
    let own = std::env::current_exe().ok()?;
    let own = own.file_name()?.to_string_lossy();
    let query = format!("*[System[Provider[@Name='Application Error'] and EventID=1000 and TimeCreated[@SystemTime>='{}']]]", began.format("%Y-%m-%dT%H:%M:%S.000Z"));
    let (log, query) = (HSTRING::from("Application"), HSTRING::from(query));
    // SAFETY: the texts end in zero, and each event is closed after it was read.
    unsafe {
        let found = EvtQuery(Default::default(), log.as_ptr(), query.as_ptr(), EvtQueryChannelPath | EvtQueryReverseDirection);
        let mut noted = None;
        // Other programs crash too, but not that often.
        for _ in 0..200 {
            let (mut event, mut count) = (0, 0);
            if noted.is_some() || EvtNext(found, 1, &mut event, 1000, 0, &mut count) == 0 {
                break;
            }
            let (mut text, mut used, mut parts) = (vec![0u16; 16 << 10], 0, 0);
            if EvtRender(Default::default(), event as _, EvtRenderEventXml, 2 * text.len() as u32, text.as_mut_ptr().cast(), &mut used, &mut parts) != 0 {
                noted = read_event(&String::from_utf16_lossy(&text[..used as usize / 2]), pid, &own);
            }
            EvtClose(event as _);
        }
        EvtClose(found);
        noted
    }
}

/// The parts of the event are always in this order. Only newer versions of Windows also name them.
fn read_event(xml: &str, pid: u32, own: &str) -> Option<Noted> {
    let parts: Vec<_> = xml.split("<Data").skip(1).map(|part| part.split_once('>').map_or("", |(_, text)| text.split('<').next().unwrap_or_default())).collect();
    let [app, _, _, module, _, _, code, offset, process, ..] = parts[..] else { return None };
    let hex = |text: &str| u64::from_str_radix(text.trim_start_matches("0x"), 16).ok();
    if hex(process)? != u64::from(pid) || !app.eq_ignore_ascii_case(own) {
        return None;
    }
    let time = xml.split_once("SystemTime=")?.1[1..].split(['\'', '"']).next()?;
    let module = if module.eq_ignore_ascii_case(own) { APP } else { module };
    Some(Noted { time: DateTime::parse_from_rfc3339(time).ok()?.to_utc(), code: hex(code)? as u32, at: format!("{module}+0x{:x}", hex(offset)?) })
}

/// Which function is where in the app: a line for each, `<distance from the start> <name>`, sorted.
/// The release script packs them behind the program (see build-support/names.rs). A program may
/// have anything there, and a zip file is read from its end.
fn functions() -> Option<String> {
    let mut text = String::new();
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(File::open(std::env::current_exe().ok()?).ok()?)).ok()?;
    std::io::Read::read_to_string(&mut zip.by_name("functions.txt").ok()?, &mut text).ok()?;
    Some(text)
}

fn by_place(list: &str) -> Vec<(u32, &str)> {
    list.lines().filter_map(|line| line.split_once(' ')).filter_map(|(at, name)| Some((u32::from_str_radix(at, 16).ok()?, name))).collect()
}

fn function_at<'a>(list: &[(u32, &'a str)], place: u32) -> Option<&'a str> {
    list[..list.partition_point(|(at, _)| *at <= place)].last().map(|(_, name)| *name)
}

/// `--smoke-crash <how> [text]`: crashes on purpose, in a data folder of its own. `look` then makes
/// the report as the next start does, and prints it.
pub(crate) fn smoke(app: &'static AppSpec, mut args: impl Iterator<Item = std::ffi::OsString>) -> anyhow::Result<()> {
    anyhow::ensure!(app.data_dir_override().is_some(), "Set {} to an empty folder", app.data_dir_env);
    let how = args.next().unwrap_or_default();
    // A build without any compiler tricks can't know what this is.
    let private = args.next().unwrap_or_default().to_string_lossy().into_owned();
    if how == "look" {
        drop(watch(app));
        let report = unanswered().ok_or_else(|| anyhow::anyhow!("There is no crash report"))?;
        println!("{}", fs::read_to_string(report)?);
        return Ok(());
    }
    if how == "close" {
        /// Runs only if the libraries get their usual clean-up.
        extern "C" fn cleaned_up() {
            speech_core::program::leave(9)
        }
        unsafe extern "C" {
            fn atexit(then: extern "C" fn()) -> i32;
        }
        // SAFETY: the function fits, and nothing is unloaded before it runs.
        anyhow::ensure!(unsafe { atexit(cleaned_up) } == 0, "Nothing can be done at the end");
        return Ok(());
    }
    let _watch = watch(app);
    let work = std::thread::Builder::new().name("crash check".into()).spawn(move || {
        let task = doing(format!("Transcribing with {}", model(crate::models::AsrBackend::WhisperCpp, "whisper-large-v3-turbo", true)));
        task.step("chunk 2/7");
        crash_on_purpose(how.to_str().unwrap_or_default(), &private);
    })?;
    let _ = work.join();
    Ok(())
}

#[inline(never)]
fn crash_on_purpose(how: &str, private: &str) {
    unsafe extern "C" {
        fn ggml_abort(file: *const c_char, line: i32, format: *const c_char, ...) -> !;
    }
    unsafe extern "C-unwind" {
        /// Throws `std::out_of_range`.
        #[link_name = "?_Xout_of_range@std@@YAXPEBD@Z"]
        fn throw(what: *const c_char);
    }
    fn deeper(n: u64) -> u64 {
        let here = std::hint::black_box([n; 64]);
        if n == u64::MAX { 0 } else { deeper(n + 1) + here[7] }
    }
    // SAFETY: none. That is the point.
    match how {
        "panic" => panic!("The crash check could not open {private} in track 7"),
        "error" => drop(File::open(Path::new(private).join("missing.wav")).expect("The crash check needs this file")),
        "native" => unsafe { _ = std::ptr::read_volatile(std::ptr::without_provenance::<u8>(8)) },
        "whisper" => unsafe { ggml_abort(c"/build/out/whisper.cpp/ggml/src/ggml.c".as_ptr(), 12, c"GGML_ASSERT(%s) failed".as_ptr(), c"n > 0".as_ptr()) },
        "overflow" => _ = std::hint::black_box(deeper(0)),
        "c++" => unsafe { throw(c"private".as_ptr()) },
        // So that only Windows sees it.
        _ => unsafe {
            SetUnhandledExceptionFilter(None);
            std::ptr::read_volatile(std::ptr::without_provenance::<u8>(8));
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_the_program_says_itself_is_kept() {
        let program = b"\0byte index  is out of bounds of ` but the index is \nindex out of bounds: the len is Could not open Anna\nmeeting\nCould not find it";
        for (message, kept) in [
            ("Could not find it", "Could not find it"),
            ("index out of bounds: the len is 3 but the index is 12", "index out of bounds: the len is 3 but the index is 12"),
            ("byte index 5 is out of bounds of `we meet at noon`", "byte index 5 is out of bounds of `…"),
            // What follows is in the program too, by chance.
            ("Could not open Anton.wav", "Could not open …"),
            ("Could not open 2026 meeting", "Could not open 2026…"),
            ("meeting", "…"),
            ("Anna said: hello", "…"),
            ("Café fermé", "…"),
            ("", ""),
        ] {
            assert_eq!(own_words(message, program), kept);
        }
        // This program's own texts are found.
        let texts = own_image().unwrap().texts();
        assert_eq!(own_words("Set this to an empty folder", texts), "Set this to an empty folder");
    }

    #[test]
    fn places_are_short_and_name_no_user() {
        for (file, place) in [
            (r"apps\verbatim\src\ui\mod.rs", "apps/verbatim/src/ui/mod.rs"),
            ("/build/.cargo/registry/src/index.crates.io-1949/egui-0.38.0/src/context.rs", "egui-0.38.0/src/context.rs"),
            (r"C:\Windows\.cargo\git\checkouts\speech-core-1f\854fd8c\src\compute.rs", "speech-core-1f/854fd8c/src/compute.rs"),
            (r"/rustc/4fe83d837/library\core\src\option.rs", "library/core/src/option.rs"),
            (r"C:\Windows\src\speech-core\src\audio\wav.rs", "speech-core/src/audio/wav.rs"),
            (r"\Projects\out\whisper.cpp\ggml\src\ggml-vulkan\ggml-vulkan.cpp:1234", "ggml/src/ggml-vulkan/ggml-vulkan.cpp:1234"),
            (r"C:\Windows\main.rs", "main.rs"),
        ] {
            assert_eq!(short_place(file), place);
        }
    }

    #[test]
    fn what_windows_noted_is_read_in_its_old_and_new_form() {
        let head = "<Event><System><EventID>1000</EventID><TimeCreated SystemTime='2026-12-24T23:49:26.4373760Z'/></System><EventData>";
        let new = format!("{head}<Data Name='AppName'>Verbatim.exe</Data><Data Name='AppVersion'>0.0.0.0</Data><Data Name='AppTimeStamp'>6af4d7d6</Data><Data Name='ModuleName'>nvoglv64.dll</Data><Data Name='ModuleVersion'>32.0</Data><Data Name='ModuleTimeStamp'>6af4d7d6</Data><Data Name='ExceptionCode'>c0000005</Data><Data Name='FaultingOffset'>0000000006336720</Data><Data Name='ProcessId'>0x6ca8</Data></EventData></Event>");
        let old = format!("{head}<Data>Verbatim.exe</Data><Data>0.0.0.0</Data><Data>6af4d7d6</Data><Data>Verbatim.exe</Data><Data>32.0</Data><Data>6af4d7d6</Data><Data>c0000409</Data><Data>0000000000001234</Data><Data>6ca8</Data><Data>01dd</Data></EventData></Event>");
        let noted = read_event(&new, 0x6ca8, "verbatim.exe").unwrap();
        assert_eq!((noted.code, noted.at.as_str(), noted.time.timestamp()), (ACCESS_VIOLATION, "nvoglv64.dll+0x6336720", 1_798_156_166));
        let noted = read_event(&old, 0x6ca8, "verbatim.exe").unwrap();
        assert_eq!((noted.code, noted.at.as_str()), (0xC000_0409, "app+0x1234"));
        assert!(read_event(&new, 1, "verbatim.exe").is_none() && read_event(&new, 0x6ca8, "other.exe").is_none());
    }

    #[test]
    fn functions_are_found_by_where_they_are() {
        let functions = by_place("1000 first\n1040 second\n2000 third\n");
        assert_eq!([0x10, 0x1000, 0x103f, 0x1040, 0x9000].map(|at| function_at(&functions, at)), [None, Some("first"), Some("first"), Some("second"), Some("third")]);
        assert_eq!(class(".?AVDeviceLostError@vk@@"), "vk::DeviceLostError");
    }

    #[test]
    fn only_a_few_reports_stay() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("other.txt"), "").unwrap();
        let mut crash = Crash {
            version: "1.2.3".into(), time: Local::now(), what: "Panic".into(), message: String::new(), place: String::new(), thread: "main".into(),
            calls: vec!["app+0x10".into()], thrown: None, doing: vec![], other_build: true,
        };
        for _ in 0..KEPT + 3 {
            crash.time += chrono::Duration::seconds(1);
            crash.save(dir.path()).unwrap();
        }
        let kept = reports(dir.path());
        assert_eq!(kept.len(), KEPT);
        assert!(kept[KEPT - 1].to_string_lossy().contains(&crash.time.format("%H%M%S").to_string()), "the newest stays");
        assert!(dir.path().join("other.txt").exists());
    }

    /// Neither a power cut nor the Task Manager is a crash.
    #[test]
    fn an_end_that_windows_did_not_note_is_no_crash() {
        let mut notes = vec![0; END as usize];
        assert!(Crash::from_notes(&notes, Local::now(), |_, _| panic!("nothing to ask for")).is_none());
        notes[..17].copy_from_slice(b"77 1798156100 0 9");
        assert!(Crash::from_notes(&notes, Local::now(), |pid, began| { assert_eq!((pid, began.timestamp()), (77, 1_798_156_100)); None }).is_none());
        let crash = Crash::from_notes(&notes, Local::now(), |_, _| Some(Noted { time: Utc::now(), code: 0xC000_0374, at: "ntdll.dll+0x10".into() })).unwrap();
        assert!(crash.text("Studio").contains("Damaged memory (heap) (0xC0000374), as noted by Windows"), "{}", crash.text("Studio"));
        // Only what Rust says itself counts, not what else went to stderr.
        notes.extend(b"NVIDIA GPU pack: Priya\nmemory allocation of 77 bytes failed\n");
        let text = Crash::from_notes(&notes, Local::now(), |_, _| panic!("nothing to ask for")).unwrap().text("Studio");
        assert!(text.contains("Rust stopped the app\n") && !text.contains("Priya"), "{text}");
    }
}
