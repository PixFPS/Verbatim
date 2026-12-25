//! Puts the names of an app's functions into the app, so that its crash reports can say where it
//! stopped: `cargo run --release -p verbatim-build --example names -- <map file> <exe>`.
//!
//! The map is what the linker writes (see `list_functions`). The names go behind the program as a
//! small zip file, where Windows doesn't look and the app does.
use std::io::Write;

#[link(name = "dbghelp")]
unsafe extern "system" {
    fn UnDecorateSymbolName(name: *const std::ffi::c_char, out: *mut u8, len: u32, flags: u32) -> u32;
}

/// Only the name, without what the function takes and returns.
const NAME_ONLY: u32 = 0x1000;

fn readable(name: &str) -> String {
    if name.starts_with('?') {
        let (raw, mut out) = (std::ffi::CString::new(name).unwrap(), [0; 1024]);
        // SAFETY: the name ends in zero and `out` has that much room.
        let len = unsafe { UnDecorateSymbolName(raw.as_ptr(), out.as_mut_ptr(), 1024, NAME_ONLY) };
        return String::from_utf8_lossy(&out[..len as usize]).into_owned();
    }
    let name = format!("{:#}", rustc_demangle::demangle(name));
    // Long types in a name say little.
    if name.chars().count() > 160 { name.chars().take(160).chain(['…']).collect() } else { name }
}

/// Lines like ` 0001:00001230  some_function  0000000140002230 f  lib:object`, first the names that
/// other files can see and then, after a heading, the others.
fn functions(map: &str) -> Vec<(u64, &str)> {
    let start = map.split_once("Preferred load address is ").and_then(|(_, rest)| u64::from_str_radix(rest.split_whitespace().next()?, 16).ok());
    let start = start.expect("the map says where the program starts");
    let mut found: Vec<_> = map.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        let (_, name, at, kind) = (words.next().filter(|w| w.contains(':'))?, words.next()?, words.next()?, words.next()?);
        (kind == "f" && at.len() == 16).then_some((u64::from_str_radix(at, 16).ok()?.checked_sub(start)?, name))
    }).collect();
    found.sort();
    // Functions with the same code become one.
    found.dedup_by_key(|(at, _)| *at);
    found
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (map, exe) = (args.next().expect("the map"), args.next().expect("the program"));
    let map = String::from_utf8_lossy(&std::fs::read(map).unwrap()).into_owned();
    let functions = functions(&map);
    assert!(functions.len() > 1000, "the map lists only {} functions", functions.len());
    let list: String = functions.iter().map(|(at, name)| format!("{at:x} {}\n", readable(name))).collect();
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(9));
    zip.start_file("functions.txt", options).unwrap();
    zip.write_all(list.as_bytes()).unwrap();
    let packed = zip.finish().unwrap().into_inner();
    std::fs::OpenOptions::new().append(true).open(&exe).unwrap().write_all(&packed).unwrap();
    println!("{} functions, {} KB", functions.len(), packed.len() >> 10);
}
