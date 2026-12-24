//! Every export format in every option, read back with strict parsers written for this test.
use std::collections::HashSet;
use verbatim::project::export::*;
use verbatim::project::{Project, TranscriptRow, WordTiming};

fn rnd(seed: &mut u64, n: usize) -> usize { *seed ^= *seed << 13; *seed ^= *seed >> 7; *seed ^= *seed << 17; (*seed % n as u64) as usize }

const BITS: [&str; 44] = ["hello", "it's", "-->", "<i>", "</b>", "{\\an8}", "&amp;", "&", "a<b", "x>y", "\"q\"", "=1+1", "+3", "-4", "@you", "1.", "2)", "#", "# x", "*b*", "_i_",
    "[l](u)", "|", "`c`", "東京", "タワー", "です。", "שלום", "مرحبا", "👩‍👩‍👧", "e\u{301}", "\u{0}", "\u{1b}[31m", "\u{fffe}", "a\nb", "a\n\n1\n00:00:01,000 --> 00:00:02,000\nc", "\r", "\t", "NOTE", "WEBVTT",
    "]]>", "<!--", "C:\\x", "---"];

fn project(seed: &mut u64) -> Project {
    let mut p = Project::new_empty(BITS[rnd(seed, BITS.len())].replace(['\n', '\r'], " "));
    p.names = (0..4).map(|_| (0..rnd(seed, 3)).map(|_| BITS[rnd(seed, BITS.len())].replace(['\n', '\r'], " ")).collect::<Vec<_>>().join(" ").trim_end_matches("--").to_string()).collect();
    let mut t = 0.0;
    for _ in 0..rnd(seed, 12) {
        let text = (0..rnd(seed, 30)).map(|_| BITS[rnd(seed, BITS.len())]).collect::<Vec<_>>().join(" ");
        t += rnd(seed, 30_000) as f64 / 1000.0;
        let end = t + rnd(seed, 40_000) as f64 / 1000.0;
        let words = if rnd(seed, 2) == 0 { speech_core::engines::whisper::estimate_word_timings(&text, t, end) } else { Vec::<WordTiming>::new() };
        p.rows.push(TranscriptRow { start: t, end, text, speaker: rnd(seed, 4), source: "audio".into(), needs_review: rnd(seed, 2) == 0, words });
        if rnd(seed, 2) == 0 { t = end; }
    }
    p
}

/// What the text formats keep of a line: every break as `\n`, and a space for other control characters.
fn plain(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n").replace(['\u{0}', '\u{1b}', '\u{fffe}'], " ")
}

fn stamp(s: &str, sep: char) -> u64 {
    let (hms, ms) = s.split_once(sep).unwrap_or_else(|| panic!("time {s:?}"));
    let p: Vec<&str> = hms.split(':').collect();
    assert!(p.len() == 3 && ms.len() == 3 && p.iter().all(|x| x.len() >= 2) && s.chars().all(|c| c.is_ascii_digit() || c == ':' || c == sep), "time {s:?}");
    let n: Vec<u64> = p.iter().map(|x| x.parse().unwrap()).collect();
    assert!(n[1] < 60 && n[2] < 60);
    (n[0] * 3600 + n[1] * 60 + n[2]) * 1000 + ms.parse::<u64>().unwrap()
}

/// Cues as (start, end, text lines).
fn cues(raw: &str, vtt: bool) -> Vec<(u64, u64, Vec<String>)> {
    let mut body = raw;
    if vtt { body = raw.strip_prefix("WEBVTT\n\n").expect("header"); }
    let mut out = vec![];
    for block in body.split("\n\n").filter(|b| !b.is_empty()) {
        let mut l = block.split('\n');
        if !vtt { assert_eq!(l.next().unwrap(), (out.len() + 1).to_string(), "numbering in {block:?}"); }
        let (a, b) = l.next().unwrap().split_once(" --> ").unwrap_or_else(|| panic!("no timing line in {block:?}"));
        let sep = if vtt { '.' } else { ',' };
        let (a, b) = (stamp(a, sep), stamp(b, sep));
        assert!(b > a, "{block:?}");
        let text: Vec<String> = l.map(String::from).collect();
        assert!(!text.is_empty() && text.iter().all(|t| !t.trim().is_empty() && !t.contains("-->")), "{block:?}");
        out.push((a, b, text));
    }
    out
}

fn csv(raw: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell, mut quoted, mut it) = (vec![], vec![], String::new(), false, raw.chars().peekable());
    while let Some(c) = it.next() {
        match c {
            '"' if quoted && it.peek() == Some(&'"') => { cell.push('"'); it.next(); }
            '"' if quoted => { quoted = false; assert!(matches!(it.peek(), None | Some(',' | '\n')), "text after a closing quote"); }
            '"' => { assert!(cell.is_empty(), "quote inside an open cell: {cell:?}"); quoted = true; }
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\n' if !quoted => { row.push(std::mem::take(&mut cell)); rows.push(std::mem::take(&mut row)); }
            c => { assert!(quoted || c != '\r'); cell.push(c); }
        }
    }
    assert!(!quoted && cell.is_empty() && row.is_empty());
    rows
}

#[test]
fn every_format_in_every_option_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    for case in 0..15 {
        let p = project(&mut seed);
        for &format in ExportFormat::ALL { for opt in 0..8 {
            let opts = ExportOptions { format, include_speakers: opt & 1 > 0, include_timestamps: opt & 2 > 0, resize_subtitles: opt & 4 > 0,
                max_chars_per_cue: 24 + rnd(&mut seed, 60), max_cue_duration_secs: 1.5 + rnd(&mut seed, 60) as f64 / 10.0 };
            let path = dir.path().join(format!("x.{}", format.extension()));
            export_project(&p, &path, &opts).unwrap();
            let bytes = std::fs::read(&path).unwrap();
            let n = p.rows.iter().filter(|r| !plain(&r.text).trim().is_empty()).count();
            match format {
                ExportFormat::Srt | ExportFormat::Vtt => {
                    let raw = String::from_utf8(bytes).unwrap();
                    let vtt = format == ExportFormat::Vtt;
                    let c = cues(&raw, vtt);
                    if !opts.resize_subtitles { assert_eq!(c.len(), n, "case {case}"); } else { assert!(c.len() >= n); }
                    for (_, _, t) in &c { if vtt { let t = t.join("\n"); let t = if opts.include_speakers { t.strip_prefix("<v ").unwrap().split_once('>').unwrap().1.to_string() } else { t };
                        assert!(!t.contains(['<', '>'])); for part in t.split('&').skip(1) { assert!(["amp;", "lt;", "gt;"].iter().any(|e| part.starts_with(e))); }
                        if !opts.include_speakers && !opts.resize_subtitles { continue; } } }
                    if vtt && !opts.include_speakers {
                        let all = c.iter().map(|c| c.2.join("")).collect::<String>().replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
                        assert_eq!(squash(&all), squash(&p.rows.iter().map(|r| plain(&r.text)).collect::<String>()), "case {case}: text lost");
                    }
                }
                ExportFormat::Csv => {
                    let raw = String::from_utf8(bytes).unwrap();
                    let rows = csv(raw.strip_prefix('\u{feff}').unwrap());
                    let width = 2 + usize::from(opts.include_speakers) + 3 * usize::from(opts.include_timestamps);
                    assert_eq!(rows.len(), p.rows.len() + 1);
                    assert!(rows.iter().all(|r| r.len() == width));
                    for (r, row) in rows[1..].iter().zip(&p.rows) {
                        let t = &r[width - 2];
                        let text = plain(&row.text);
                        assert!(*t == text || *t == format!("'{text}"));
                        assert!(!r.iter().any(|c| c.trim_start().starts_with(['=', '+', '-', '@'])), "{r:?}");
                    }
                }
                ExportFormat::Json => {
                    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    let v = v.as_array().unwrap();
                    assert_eq!(v.len(), p.rows.len());
                    for (v, r) in v.iter().zip(&p.rows) { assert_eq!(v["text"], r.text); assert_eq!(v.get("start").is_some(), opts.include_timestamps); assert_eq!(v.get("speaker").is_some(), opts.include_speakers); }
                    if opts.include_timestamps && !p.rows.is_empty() {
                        let back = Project::open_or_import(&path).unwrap();
                        assert!(back.rows.len() == p.rows.len() && back.rows.iter().zip(&p.rows).all(|(a, b)| a.text == b.text && (a.start - b.start).abs() < 1e-6 && (a.end - b.end).abs() < 1e-6));
                    }
                }
                ExportFormat::Docx => {
                    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
                    let names: HashSet<String> = zip.file_names().map(|n| n.unwrap().to_string()).collect();
                    assert_eq!(names.len(), 3);
                    let mut doc = String::new();
                    std::io::Read::read_to_string(&mut zip.by_name("word/document.xml").unwrap(), &mut doc).unwrap();
                    assert!(doc.chars().all(|c| matches!(c, '\t' | '\n' | '\r' | ' '..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)));
                    if let Some(keep) = std::env::var_os("FOUND_DOCX_DIR").filter(|_| case < 40) { std::fs::write(std::path::Path::new(&keep).join(format!("{case}-{opt}.docx")), &bytes).unwrap(); }
                }
                ExportFormat::Txt => assert!(String::from_utf8(bytes).unwrap().starts_with('\u{feff}')),
                ExportFormat::Markdown => drop(String::from_utf8(bytes).unwrap()),
            }
        } }
    }
}

/// Cues that were split stay within both limits, in order, inside their line.
#[test]
fn split_cues_keep_to_the_limits() {
    let mut seed = 77u64;
    let mut worst = (0.0f64, 0usize);
    for case in 0..3000 {
        let p = project(&mut seed);
        let (chars, secs) = (24 + rnd(&mut seed, 60), 1.5 + rnd(&mut seed, 60) as f64 / 10.0);
        for r in p.rows.iter().filter(|r| r.end - r.start > 3.0) {
            let out = resize_rows(std::slice::from_ref(r), chars, secs);
            for c in &out {
                use unicode_segmentation::UnicodeSegmentation;
                let w = c.text.graphemes(true).count();
                assert!(w <= chars, "case {case}: {w} > {chars}: {:?}", c.text);
                worst = (worst.0.max(c.end - c.start - secs), worst.1.max(w));
                assert!(c.end - c.start <= secs + 0.002, "case {case}: {} s > {secs}: {:?} of {:?}", c.end - c.start, c.text, r);
                assert!(c.start >= r.start - 1e-6 && c.end <= r.end.max(r.start) + 0.002);
            }
            assert!(out.windows(2).all(|w| w[0].end <= w[1].start + 1e-6 && w[0].start <= w[1].start), "case {case}: {out:?}");
        }
    }
}
