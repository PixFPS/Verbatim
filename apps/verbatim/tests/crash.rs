//! Crashes the real app in a process of its own, with an empty data folder, and reads the report
//! that the next start makes of it.
use std::path::Path;
use std::process::{Command, Output};

/// What someone said and where their files are.
const PRIVATE: &str = r"Someone\Birthday of Priya";

fn app(data: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_verbatim")).env("VERBATIM_DATA_DIR", data).arg("--smoke-crash").args(args).output().unwrap()
}

/// The report about a crash of this kind.
fn report(how: &str) -> String {
    let data = tempfile::tempdir().unwrap();
    let ended = app(data.path(), &[how, PRIVATE]);
    println!("{how}: {}", ended.status);
    let looked = app(data.path(), &["look"]);
    let text = String::from_utf8(looked.stdout).unwrap();
    println!("{text}{}", String::from_utf8_lossy(&looked.stderr));
    assert!(looked.status.success(), "{how} left no report");

    let logs: Vec<_> = std::fs::read_dir(data.path().join("logs")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert!(logs.len() == 1 && logs[0].starts_with("crash-") && logs[0].ends_with(".new.txt"), "{logs:?}");
    for line in [concat!("Version   ", env!("CARGO_PKG_VERSION")), "Doing     Transcribing with Whisper Large v3 Turbo, graphics card allowed: chunk 2/7", "Windows   1"] {
        assert!(text.contains(line), "{how}: {line}");
    }
    let user = std::env::var("USERNAME").unwrap();
    for private in ["Someone", "Birthday", "Priya", user.as_str(), data.path().to_str().unwrap()] {
        assert!(!text.contains(private), "{how}: {private} is in it");
    }
    assert!(text.len() < 20_000 && text.lines().filter(|l| l.contains("app+0x")).count() >= 1, "{how}");
    text
}

fn says(how: &str, lines: &[&str]) {
    let text = report(how);
    lines.iter().for_each(|line| assert!(text.contains(line), "{how}: {line}"));
}

#[test]
fn a_panic_says_where_and_nothing_private() {
    says("panic", &["What      Panic\n", "Message   The crash check could not open …\n", "Place     apps/verbatim/src/crash.rs:", "Thread    crash check\n"]);
    says("error", &["What      Panic after Windows error 3\n", "Message   The crash check needs this …\n"]);
}

#[test]
fn a_crash_in_native_code_leaves_a_report() {
    says("native", &["What      Access violation (0xC0000005), reading at 0x8\n", "crash check\n"]);
    says("overflow", &["What      Stack overflow (0xC00000FD)\n"]);
    says("whisper", &["What      A library stopped the app (abort)\n", "Message   GGML_ASSERT(n > 0) failed\n", "Place     ggml/src/ggml.c:12\n"]);
}

/// Rust ends the app at once when it gets an error of C++, as when Whisper loses the graphics card.
#[test]
fn an_error_of_cpp_that_gets_to_rust_leaves_a_report() {
    says("c++", &["What      Rust stopped the app\n", "Message   fatal runtime error: Rust cannot catch foreign exceptions, aborting\n", "Last error in C++, which may have been harmless: std::out_of_range at ", " crash check\n"]);
}

#[test]
#[ignore = "needs a Windows that notes crashes in its event log"]
fn an_end_that_only_windows_saw_leaves_a_report() {
    says("unseen", &["What      Access violation (0xC0000005), as noted by Windows\n"]);
}

/// The clean-up of the libraries can crash while another thread opens a model.
#[test]
fn the_app_ends_without_cleaning_up_the_libraries() {
    let data = tempfile::tempdir().unwrap();
    assert_eq!(app(data.path(), &["close"]).status.code(), Some(0));
}

/// Closing the app or ending its process is no crash.
#[test]
fn no_crash_leaves_no_report() {
    let data = tempfile::tempdir().unwrap();
    let looked = app(data.path(), &["look"]);
    assert!(!looked.status.success() && String::from_utf8_lossy(&looked.stderr).contains("There is no crash report"));
    assert_eq!(std::fs::read_dir(data.path().join("logs")).unwrap().count(), 0);
}
