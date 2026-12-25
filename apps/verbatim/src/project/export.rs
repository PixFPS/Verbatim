use crate::project::{
    format_srt_timestamp, format_timestamp, format_vtt_timestamp, Project, TranscriptRow,
};
use crate::safe_file::{self, NewFile};
use crate::theme::speaker_hex;
use anyhow::Result;
use serde::Serialize;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use unicode_segmentation::UnicodeSegmentation;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Txt,
    Srt,
    Vtt,
    Json,
    Csv,
    Markdown,
    Docx,
}

impl ExportFormat {
    pub fn extension(&self) -> &'static str {
        match self {
            ExportFormat::Txt => "txt",
            ExportFormat::Srt => "srt",
            ExportFormat::Vtt => "vtt",
            ExportFormat::Json => "json",
            ExportFormat::Csv => "csv",
            ExportFormat::Markdown => "md",
            ExportFormat::Docx => "docx",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            ExportFormat::Txt => "Text Transcript (.txt)",
            ExportFormat::Srt => "SubRip Subtitles (.srt)",
            ExportFormat::Vtt => "WebVTT Subtitles (.vtt)",
            ExportFormat::Json => "Timestamped JSON (.json)",
            ExportFormat::Csv => "CSV Spreadsheet (.csv)",
            ExportFormat::Markdown => "Markdown Document (.md)",
            ExportFormat::Docx => "Word Document (.docx)",
        }
    }

    pub const ALL: &'static [ExportFormat] = &[
        ExportFormat::Txt,
        ExportFormat::Srt,
        ExportFormat::Vtt,
        ExportFormat::Docx,
        ExportFormat::Json,
        ExportFormat::Csv,
        ExportFormat::Markdown,
    ];
}

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub format: ExportFormat,
    pub include_speakers: bool,
    pub include_timestamps: bool,
    /// Optional subtitle resizer (Buzz feature): wrap/split cues to max chars per cue
    pub resize_subtitles: bool,
    pub max_chars_per_cue: usize,
    pub max_cue_duration_secs: f64,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::Txt,
            include_speakers: true,
            include_timestamps: true,
            resize_subtitles: false,
            max_chars_per_cue: 84,
            max_cue_duration_secs: 6.0,
        }
    }
}

pub fn export_project(project: &Project, path: &Path, opts: &ExportOptions) -> Result<()> {
    if let Some(source) = &project.path {
        let backup = super::backup_path(source);
        // A moved project can still contain stale absolute paths. Protect the
        // actual local recordings using the same resolution rules as playback.
        let audio: Vec<_> = project.audio_sources.keys()
            .filter_map(|key| project.resolve_audio_path(key)).collect();
        for protected in [source, &backup].into_iter().chain(audio.iter()) {
            if path == protected
                || (path.try_exists()?
                    && protected.try_exists()?
                    && same_file::is_same_file(path, protected)?)
            {
                anyhow::bail!(
                    "Choose a different filename. This file belongs to the open project."
                );
            }
        }
    }
    let pending = render_export(project, path, opts)?;
    pending.put(path)?;
    clean_folder(path);
    Ok(())
}

/// A name for exports that isn't taken in any of the formats: `call`, `call (2)` and so on.
pub fn free_name(dir: &Path, stem: &str, formats: &[ExportFormat]) -> String {
    let taken = |name: &str| formats.iter().any(|f| dir.join(format!("{name}.{}", f.extension())).symlink_metadata().is_ok());
    (1..).map(|n| numbered(stem, n)).find(|name| !taken(name)).unwrap_or_default()
}

fn numbered(stem: &str, n: usize) -> String {
    if n == 1 { stem.to_string() } else { format!("{stem} ({n})") }
}

/// A watched folder has no overwrite confirmation. Keep any existing file, including one
/// created by another job while this export was rendering, and take the next free name.
pub fn export_new(project: &Project, dir: &Path, stem: &str, opts: &ExportOptions) -> Result<PathBuf> {
    let name = |n| dir.join(format!("{}.{}", numbered(stem, n), opts.format.extension()));
    let mut pending = render_export(project, &name(1), opts)?;
    for n in 1.. {
        match pending.put_new(&name(n)) {
            Ok(()) => {
                clean_folder(&name(n));
                return Ok(name(n));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    unreachable!()
}

/// An export that was cut off left the transcript beside where it was going.
fn clean_folder(exported: &Path) {
    if let Some(folder) = exported.parent() {
        safe_file::clean(folder, safe_file::ABANDONED, safe_file::is_name);
    }
}

fn render_export(
    project: &Project,
    path: &Path,
    opts: &ExportOptions,
) -> Result<NewFile> {
    let mut pending = NewFile::beside(path)?;
    let file = pending.as_file_mut();
    let rows =
        if opts.resize_subtitles && matches!(opts.format, ExportFormat::Srt | ExportFormat::Vtt) {
            resize_rows(
                &project.rows,
                opts.max_chars_per_cue,
                opts.max_cue_duration_secs,
            )
        } else {
            project.rows.clone()
        };

    // The BOM makes Excel read names and text as UTF-8 instead of the ANSI code page.
    if matches!(opts.format, ExportFormat::Txt | ExportFormat::Csv) {
        file.write_all("\u{FEFF}".as_bytes())?;
    }
    match opts.format {
        ExportFormat::Docx => write_docx(project, &rows, file, opts)?,
        _ => file.write_all(render_text(project, &rows, opts).as_bytes())?,
    }
    file.sync_all()?;
    Ok(pending)
}

/// The text with every kind of line break as `\n`, and no control characters besides that and tabs,
/// which spreadsheets, players and Word would trip over.
fn plain(text: &str) -> String {
    // Hardly any line needs it. What does starts with one of these bytes in UTF-8.
    if !text.bytes().any(|b| (b < b' ' && !matches!(b, b'\n' | b'\t')) || matches!(b, 0x7F | 0xC2 | 0xE2 | 0xEF)) {
        return text.to_string();
    }
    let tidy = |c| match c {
        '\r' | '\u{B}' | '\u{C}' | '\u{85}' | '\u{2028}' | '\u{2029}' => '\n',
        '\t' | '\n' => c,
        c if c.is_control() || matches!(c, '\u{FFFE}' | '\u{FFFF}') => ' ',
        c => c,
    };
    text.replace("\r\n", "\n").chars().map(tidy).collect()
}

/// For names and the title. A break would tear their line apart.
fn one_line(text: &str) -> String {
    plain(text).replace(['\n', '\t'], " ")
}

/// The text of an export, for the file and for the preview. A Word document is shown as
/// its plain text.
pub fn render_text(project: &Project, rows: &[TranscriptRow], opts: &ExportOptions) -> String {
    let mut out = String::new();
    match opts.format {
        ExportFormat::Txt | ExportFormat::Docx => {
            if opts.format == ExportFormat::Docx {
                out = format!("{}\n", one_line(&project.title));
                if opts.include_speakers {
                    let names: Vec<String> = (0..project.names.len()).map(|i| one_line(&project.speaker_label(i))).collect();
                    out.push_str(&format!("{}\n", names.join("   /   ")));
                }
                out.push('\n');
            }
            for row in rows {
                if opts.include_timestamps {
                    out.push_str(&format!("[{}] ", format_timestamp(row.start)));
                }
                if opts.include_speakers {
                    out.push_str(&format!("{}: ", one_line(&project.speaker_label(row.speaker))));
                }
                out.push_str(&plain(&row.text));
                out.push('\n');
            }
        }
        ExportFormat::Srt | ExportFormat::Vtt => out = render_subtitles(project, rows, opts),
        ExportFormat::Json => {
            #[derive(Serialize)]
            struct JsonRow {
                #[serde(skip_serializing_if = "Option::is_none")]
                start: Option<f64>,
                #[serde(skip_serializing_if = "Option::is_none")]
                end: Option<f64>,
                #[serde(skip_serializing_if = "Option::is_none")]
                speaker: Option<String>,
                text: String,
                check: bool,
                source: String,
            }
            let exported: Vec<JsonRow> = rows
                .iter()
                .map(|r| JsonRow {
                    start: opts.include_timestamps.then_some(r.start),
                    end: opts.include_timestamps.then_some(r.end),
                    speaker: opts.include_speakers.then(|| project.speaker_label(r.speaker)),
                    text: r.text.clone(),
                    check: r.needs_review,
                    source: r.source.clone(),
                })
                .collect();
            out = serde_json::to_string_pretty(&exported).unwrap_or_default();
        }
        ExportFormat::Csv => {
            if opts.include_timestamps {
                out.push_str("start,end,timestamp,");
            }
            if opts.include_speakers {
                out.push_str("speaker,");
            }
            out.push_str("text,needs_review\n");
            for r in rows {
                if opts.include_timestamps {
                    out.push_str(&format!("{:.3},{:.3},{},", r.start, r.end, format_timestamp(r.start)));
                }
                if opts.include_speakers {
                    out.push_str(&csv_escape(&one_line(&project.speaker_label(r.speaker))));
                    out.push(',');
                }
                out.push_str(&format!("{},{}\n", csv_escape(&plain(&r.text)), r.needs_review));
            }
        }
        ExportFormat::Markdown => out = render_markdown(project, rows, opts),
    }
    out
}

/// Text that a Markdown viewer shows exactly as it was said.
fn md_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.lines().map(str::trim_end).enumerate() {
        if i > 0 {
            // Without the two spaces a viewer joins the lines.
            out.push_str("  \n");
        }
        // Four spaces at the start would make a code block.
        let line = line.trim_start();
        let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        for (at, c) in line.char_indices() {
            let special = match c {
                '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '~' | '|' => true,
                // A viewer hides the last # of a heading.
                '#' => at == 0 || line[at..].trim_end().chars().all(|c| c == '#'),
                '+' | '-' | '=' => at == 0,
                '.' | ')' => at > 0 && at == digits,
                '&' => line[at + 1..].starts_with(|c: char| c == '#' || c.is_ascii_alphabetic()),
                _ => false,
            };
            if special {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out
}

pub fn render_markdown(project: &Project, rows: &[TranscriptRow], opts: &ExportOptions) -> String {
    let mut out = format!("# {}\n\n", md_escape(&one_line(&project.title)));
    if opts.include_speakers {
        let speakers: Vec<String> = (0..project.names.len()).map(|i| md_escape(&one_line(&project.speaker_label(i)))).collect();
        out.push_str(&format!("**Speakers:** {}\n\n---\n\n", speakers.join(" · ")));
    }
    for r in rows {
        if opts.include_timestamps {
            out.push_str(&format!("`{}` ", format_timestamp(r.start)));
        }
        if opts.include_speakers {
            out.push_str(&format!("**{}:** ", md_escape(&one_line(&project.speaker_label(r.speaker)))));
        }
        out.push_str(&md_escape(&plain(&r.text)));
        out.push_str("\n\n");
    }
    out
}

pub fn render_subtitles(project: &Project, rows: &[TranscriptRow], opts: &ExportOptions) -> String {
    use std::fmt::Write as _;
    let vtt = opts.format == ExportFormat::Vtt;
    let timestamp = if vtt {
        format_vtt_timestamp
    } else {
        format_srt_timestamp
    };
    let mut out = if vtt {
        String::from("WEBVTT\n\n")
    } else {
        String::new()
    };
    // A cleared line would make an empty cue, which some players reject.
    let rows = rows.iter().map(|r| (r, plain(&r.text))).filter(|(_, text)| !text.trim().is_empty());
    for (idx, (row, text)) in rows.enumerate() {
        if !vtt {
            writeln!(out, "{}", idx + 1).unwrap();
        }
        // Work in whole milliseconds so a cue never rounds or clamps to zero length.
        let start_ms = (row.start.max(0.0) * 1000.0).round();
        let end_ms = (row.end.max(0.0) * 1000.0).round().max(start_ms + 1.0);
        writeln!(out, "{} --> {}", timestamp(start_ms / 1000.0), timestamp(end_ms / 1000.0)).unwrap();
        if opts.include_speakers {
            let name = one_line(&project.speaker_label(row.speaker));
            if vtt {
                // "Ann --" and the end of the tag would make an arrow.
                let end = if name.trim_end().ends_with('-') { " " } else { "" };
                write!(out, "<v {}{end}>", vtt_escape(&name)).unwrap();
            } else {
                write!(out, "{}: ", srt_text(&name)).unwrap();
            }
        }
        // An empty line would end the cue.
        let lines: Vec<String> = text.lines().filter(|l| !l.trim().is_empty()).map(if vtt { vtt_escape } else { srt_text }).collect();
        out.push_str(&lines.join("\n"));
        out.push_str("\n\n");
    }
    out
}

/// SRT has no escapes. Readers take any line with "-->" for a timing line, and many
/// players hide `<enter>` and `{note}` because they look like formatting.
fn srt_text(text: &str) -> String {
    let mut text = text.replace('{', "(").replace('}', ")");
    for (at, _) in text.clone().rmatch_indices('<') {
        let rest = &text[at + 1..];
        if rest.contains('>') && !rest.starts_with(char::is_whitespace) {
            text.insert(at + 1, ' ');
        }
    }
    while text.contains("-->") {
        text = text.replace("-->", "->");
    }
    text
}

fn vtt_escape(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn csv_escape(s: &str) -> String {
    // Spreadsheet readers can evaluate formulas even in quoted CSV fields. Some take the wide
    // signs of Chinese and Japanese keyboards for the usual ones.
    if s.trim_start().starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠']) || s.starts_with(['\t', '\r', '\n']) {
        return format!("\"'{}\"", s.replace('"', "\"\""));
    }
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// For text from `plain`. Control characters are not allowed in XML; Word refuses the whole document.
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Whether this is a letter of a script written from right to left, such as Hebrew or
/// Arabic. None if it is no letter.
fn direction(c: char) -> Option<bool> {
    c.is_alphabetic().then(|| {
        matches!(c, '\u{590}'..='\u{8FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}' | '\u{10800}'..='\u{10FFF}' | '\u{1E800}'..='\u{1EFFF}')
    })
}

/// Whether a line is read from right to left. One that only starts with a Latin name is too.
fn is_right_to_left(text: &str) -> bool {
    let first = text.chars().find_map(direction).unwrap_or_default();
    let (right, left): (Vec<bool>, Vec<bool>) = text.chars().filter_map(direction).partition(|right| *right);
    first || right.len() > left.len()
}

/// The parts of a text in one direction each. A number belongs to the word before it, as in
/// "Nova 5". What else is between two parts goes with the direction of the whole.
fn by_direction(text: &str) -> Vec<(&str, bool)> {
    let whole = is_right_to_left(text);
    let mut parts: Vec<(&str, bool)> = Vec::new();
    // Where the part starts, its direction, and where its last letter ends.
    let (mut start, mut now, mut end) = (0, None, 0);
    for (at, c) in text.char_indices() {
        let Some(next) = direction(c).or(now.filter(|_| c.is_numeric())) else { continue };
        if let Some(now) = now.filter(|now| *now != next) {
            let cut = if now == whole { at } else { end };
            parts.push((&text[start..cut], now));
            start = cut;
        }
        (now, end) = (Some(next), at + c.len_utf8());
    }
    let now = now.unwrap_or(whole);
    if now != whole && end < text.len() {
        parts.push((&text[start..end], now));
        parts.push((&text[end..], whole));
    } else {
        parts.push((&text[start..], now));
    }
    parts
}

/// Text in a Word document. Word needs a mark on every part that is read from right to left,
/// and none on the Latin words between them.
fn docx_run(text: &str, color: Option<&str>, size: u32, bold: bool) -> String {
    by_direction(text).into_iter().map(|(part, rtl)| docx_part(part, rtl, color, size, bold)).collect()
}

/// Word styles right to left text by the "Cs" properties.
fn docx_part(text: &str, rtl: bool, color: Option<&str>, size: u32, bold: bool) -> String {
    let (bold, cs_bold) = if bold { ("<w:b/>", "<w:bCs/>") } else { ("", "") };
    // Word shows a plain break or tab as a space.
    let text = xml_escape(&plain(text))
        .replace('\n', r#"</w:t><w:br/><w:t xml:space="preserve">"#)
        .replace('\t', r#"</w:t><w:tab/><w:t xml:space="preserve">"#);
    let color = color.map(|c| format!(r#"<w:color w:val="{c}"/>"#)).unwrap_or_default();
    let (cs_size, rtl) = if rtl { (format!(r#"<w:szCs w:val="{size}"/>"#), "<w:rtl/>") } else { (String::new(), "") };
    let cs_bold = if rtl.is_empty() { "" } else { cs_bold };
    format!(
        r#"<w:r><w:rPr>{bold}{cs_bold}{color}<w:sz w:val="{size}"/>{cs_size}{rtl}</w:rPr><w:t xml:space="preserve">{text}</w:t></w:r>"#
    )
}

/// Pure-Rust minimal valid OOXML `.docx` writer with styled heading and color-coded speakers.
fn write_docx(
    project: &Project,
    rows: &[TranscriptRow],
    file: &mut File,
    opts: &ExportOptions,
) -> Result<()> {
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    zip.start_file("[Content_Types].xml", options)?;
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#,
    )?;

    zip.start_file("_rels/.rels", options)?;
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
    )?;

    let mut body = String::new();
    // Title
    let title = one_line(&project.title);
    let bidi = |text: &str| if is_right_to_left(text) { "<w:bidi/>" } else { "" };
    body.push_str(&format!(
        r#"<w:p><w:pPr>{}<w:spacing w:after="160"/></w:pPr>{}</w:p>"#,
        bidi(&title),
        docx_run(&title, None, 36, true).replace("<w:rPr>", r#"<w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri"/>"#)
    ));
    if opts.include_speakers {
        let names: Vec<String> = (0..project.names.len()).map(|i| one_line(&project.speaker_label(i))).collect();
        let roster: Vec<String> = names.iter().map(|n| docx_run(n, Some("59687B"), 20, false)).collect();
        body.push_str(&format!(
            r#"<w:p><w:pPr>{}<w:spacing w:after="240"/></w:pPr>{}</w:p>"#,
            bidi(&names.join(" ")),
            roster.join(&docx_run("   /   ", Some("59687B"), 20, false))
        ));
    }

    for row in rows {
        // In a line from right to left, a Latin name and a Latin word after it would be read
        // together, from left to right. The mark in the gap keeps them apart.
        let gap = if is_right_to_left(&row.text) { docx_part("\u{200F}   ", true, None, 20, false) } else { String::new() };
        let after = if gap.is_empty() { "   " } else { "" };
        body.push_str(&format!(r#"<w:p><w:pPr><w:keepLines/>{}<w:spacing w:after="100"/></w:pPr>"#, bidi(&row.text)));
        if opts.include_timestamps {
            body.push_str(&docx_run(&format!("{}{after}", format_timestamp(row.start)), Some("59687B"), 20, false));
            body.push_str(&gap);
        }
        if opts.include_speakers {
            let color = speaker_hex(row.speaker).to_string();
            body.push_str(&docx_run(&format!("{}{after}", one_line(&project.speaker_label(row.speaker))), Some(&color), 22, true));
            body.push_str(&gap);
        }
        body.push_str(&docx_run(&row.text, None, 22, false));
        body.push_str("</w:p>");
    }

    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    {body}
    <w:sectPr><w:pgMar w:top="1008" w:right="1224" w:bottom="1008" w:left="1224" w:header="708" w:footer="708" w:gutter="0"/></w:sectPr>
  </w:body>
</w:document>"#
    );

    zip.start_file("word/document.xml", options)?;
    zip.write_all(doc_xml.as_bytes())?;
    zip.finish()?;
    Ok(())
}

/// A piece of a line that stays in one cue, with the time it was said.
struct Said<'a> {
    text: &'a str,
    after_space: bool,
    start: f64,
    end: f64,
}

/// The words of a line with their times, or nothing if they are not exactly its text.
fn said_words(row: &TranscriptRow, max_chars: usize) -> Option<Vec<Said<'_>>> {
    let visible = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    if row.words.is_empty() || row.words.iter().map(|w| visible(&w.text)).collect::<String>() != visible(&row.text) {
        return None;
    }
    let mut said: Vec<Said> = Vec::with_capacity(row.words.len());
    let (mut rest, mut before) = (row.text.as_str(), row.start);
    for word in &row.words {
        let letters = word.text.chars().filter(|c| !c.is_whitespace()).count();
        if letters == 0 {
            continue;
        }
        let text = rest.trim_start();
        let after_space = text.len() < rest.len();
        // A word can hold a space itself, such as a name from a word pack.
        let last = text.char_indices().filter(|(_, c)| !c.is_whitespace()).nth(letters - 1)?;
        let (text, after) = text.split_at(last.0 + last.1.len_utf8());
        rest = after;
        let start = word.start.clamp(before, row.end.max(before));
        let end = word.end.clamp(start, row.end.max(start));
        before = start;
        let glued = !after_space && !text.starts_with(speech_core::types::is_spaceless);
        if let Some(last) = said.last_mut().filter(|_| glued) {
            // "well" and "-known" belong together.
            let from = row.text.len() - rest.len() - text.len() - last.text.len();
            last.text = &row.text[from..row.text.len() - rest.len()];
            last.end = end;
        } else {
            said.push(Said { text, after_space, start, end });
        }
    }
    // Only a word wider than a whole cue is taken apart.
    Some(said.into_iter().flat_map(|w| {
        let width = w.text.graphemes(true).count();
        if width <= max_chars {
            return vec![w];
        }
        let at = |i: usize| w.start + (w.end - w.start) * i as f64 / width as f64;
        w.text.graphemes(true).enumerate()
            .map(|(i, text)| Said { text, after_space: i == 0 && w.after_space, start: at(i), end: at(i + 1) })
            .collect()
    }).collect())
}

/// Splits a line into cues at the times its words were said.
fn cues_from_words(row: &TranscriptRow, max_chars: usize, max_dur: f64) -> Option<Vec<TranscriptRow>> {
    /// How long a cue stays after its last word when nothing follows.
    const LINGER: f64 = 1.0;
    let said = said_words(row, max_chars)?;
    let mut cues: Vec<(String, usize, f64, f64)> = Vec::new();
    for word in &said {
        let len = word.text.graphemes(true).count();
        match cues.last_mut() {
            Some((text, width, start, end))
                if *width + usize::from(word.after_space) + len <= max_chars && word.end - *start <= max_dur =>
            {
                if word.after_space {
                    text.push(' ');
                    *width += 1;
                }
                text.push_str(word.text);
                *width += len;
                *end = word.end;
            }
            _ => cues.push((word.text.to_string(), len, word.start, word.end)),
        }
    }
    let starts: Vec<f64> = cues.iter().map(|c| c.2).collect();
    Some(cues.into_iter().enumerate().map(|(i, (text, _, start, end))| {
        let next = starts.get(i + 1).copied().unwrap_or(row.end);
        let end = (end + LINGER).min(next).min(start + max_dur).min(row.end).max(start + 0.001);
        TranscriptRow { start, end, text, words: Vec::new(), ..row.clone() }
    }).collect())
}

/// Splits long transcript rows into subtitle-sized cues based on character budget and max duration.
pub fn resize_rows(rows: &[TranscriptRow], max_chars: usize, max_dur: f64) -> Vec<TranscriptRow> {
    let max_chars = max_chars.max(20);
    let max_dur = max_dur.max(1.0);
    let mut out = Vec::new();
    for row in rows {
        let duration = (row.end - row.start).max(0.001);
        let fits = duration <= max_dur && row.text.graphemes(true).count() <= max_chars;
        if let Some(cues) = (!fits).then(|| cues_from_words(row, max_chars, max_dur)).flatten() {
            out.extend(cues);
            continue;
        }
        // Zero-length or reversed lines get a tiny span so cues never end before they start.
        let row_end = row.start + duration;
        let mut chunks = Vec::new();
        let mut line = String::new();
        let mut width = 0;
        for word in row.text.split_whitespace() {
            let len = word.graphemes(true).count();
            if width > 0 && width + 1 + len > max_chars {
                chunks.push(std::mem::take(&mut line));
                width = 0;
            }
            if width > 0 {
                line.push(' ');
                width += 1;
            }
            for grapheme in word.graphemes(true) {
                if width == max_chars {
                    chunks.push(std::mem::take(&mut line));
                    width = 0;
                }
                line.push_str(grapheme);
                width += 1;
            }
        }
        if !line.is_empty() {
            chunks.push(line);
        }
        // Subdivide existing lines so a timing split cannot undo the width limit.
        let needed = (duration / max_dur).ceil() as usize;
        while chunks.len() < needed {
            let Some((index, count)) = chunks
                .iter()
                .enumerate()
                .map(|(i, c)| (i, c.split_whitespace().count()))
                .filter(|&(_, n)| n > 1)
                .max_by_key(|&(_, n)| n)
            else {
                break;
            };
            let split = chunks[index]
                .match_indices(' ')
                .nth(count / 2 - 1)
                .unwrap()
                .0;
            let right = chunks[index].split_off(split + 1);
            chunks[index].pop();
            chunks.insert(index + 1, right);
        }
        let total_chars: usize = chunks.iter().map(|c| c.graphemes(true).count()).sum();
        let count = chunks.len() as f64;
        let mut t = row.start;
        for (i, chunk) in chunks.into_iter().enumerate() {
            let next = if duration > max_dur {
                row.start + duration * (i + 1) as f64 / count
            } else {
                t + duration * chunk.graphemes(true).count() as f64 / total_chars as f64
            };
            // A single word may span longer than the cap. Don't duplicate it.
            let seg_end = next.min(t + max_dur).min(row_end);
            out.push(TranscriptRow {
                start: t,
                end: seg_end,
                text: chunk,
                speaker: row.speaker,
                source: row.source.clone(),
                needs_review: row.needs_review,
                words: Vec::new(),
            });
            t = next;
        }
    }
    out
}

#[test]
fn resize_respects_the_cue_duration_limit() {
    let row = TranscriptRow {
        start: 10.0,
        end: 22.0,
        text: "one two three four five six".into(),
        speaker: 0,
        source: "audio".into(),
        needs_review: false,
        words: Vec::new(),
    };
    let cues = resize_rows(&[row.clone()], 84, 3.0);
    assert_eq!(cues.len(), 4);
    assert!(cues.iter().all(|c| c.end - c.start <= 3.0 + 1e-9));
    assert_eq!(
        cues.iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        row.text
    );
    assert_eq!((cues[0].start, cues[3].end), (10.0, 22.0));
    // A single word cannot be split further.
    let one = TranscriptRow {
        text: "hello".into(),
        ..row
    };
    assert_eq!(resize_rows(&[one], 84, 3.0).len(), 1);
}

/// Someone says three words, pauses, then finishes. The words' times are known.
#[test]
fn split_cues_follow_the_word_times() {
    let word = |start: f64, text: &str| crate::project::WordTiming { start, end: start + 0.3, text: text.into(), probability: None };
    let mut row = TranscriptRow {
        start: 0.0, end: 20.0, text: "one two three four five six".into(), speaker: 0,
        source: "audio".into(), needs_review: false, words: Vec::new(),
    };
    let said = [(0.0, "one"), (0.3, "two"), (0.6, "three"), (18.0, "four"), (18.5, "five"), (19.0, "six")];
    row.words = said.iter().map(|&(t, w)| word(t, w)).collect();
    let cues = resize_rows(&[row.clone()], 84, 6.0);
    for (t, w) in said {
        let cue = cues.iter().find(|c| c.text.split(' ').any(|x| x == w)).unwrap();
        assert!(cue.start <= t + 1.0 && t <= cue.end + 1.0, "{w} was said at {t}: {cues:?}");
    }
    // Text without spaces, a glued ending and a word wider than a cue.
    let long = "x".repeat(30);
    row.text = format!("今日は well-known {long} 元気");
    row.words = [(1.0, "今日"), (2.0, "は"), (3.0, "well"), (4.0, "-known"), (10.0, long.as_str()), (12.0, "元気")].map(|(t, w)| word(t, w)).into();
    let cues = resize_rows(&[row.clone()], 20, 6.0);
    let texts: Vec<_> = cues.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(texts, ["今日は well-known", &long[..20], &format!("{} 元気", &long[20..])]);
    assert_eq!((cues[0].start, cues[0].end, cues[1].start), (1.0, 5.3, 10.0));
    // Edited text no longer matches its words, so the time is shared out again.
    row.text = "one two three four five seven".into();
    assert_eq!(resize_rows(&[row], 84, 6.0).len(), 4);
}

#[test]
fn csv_quotes_formula_like_text() {
    assert_eq!(csv_escape(" =1+1"), "\"' =1+1\"");
    assert_eq!(csv_escape("Hello, world"), "\"Hello, world\"");
}

#[cfg(test)]
mod export_tests {
    use super::*;
    use std::fs;

    fn project(text: &str) -> Project {
        let mut p = Project::new_empty("Call".into());
        p.names = vec!["Ann".into()].into();
        p.rows.push(TranscriptRow { start: 0.0, end: 20.0, text: text.into(), speaker: 0, source: "audio".into(), needs_review: false, words: vec![] });
        p
    }

    #[test]
    fn players_show_every_word_of_a_subtitle() {
        for (text, shown) in [
            ("press <enter> now", "press < enter> now"), ("a <b> c </b>", "a < b> c < /b>"), ("say {quietly} hi", "say (quietly) hi"),
            ("1 < 2, I <3 you", "1 < 2, I <3 you"), ("<<a> --> b", "< < a> -> b"),
        ] {
            assert_eq!(srt_text(text), shown);
        }
    }

    #[test]
    fn exports_agree_with_the_project() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = project("");
        p.names = vec!["Ann, \"A\"".into(), "".into(), "שרה".into()].into();
        p.rows.clear();
        let texts = ["he said \"hi\", ok", "a & b <c>", "שלום", "👩‍💻 é", "tab\tx", "end.", "x"];
        for (i, start) in [0.0, 0.0, 59.9996, 3599.9999, 3600.0, 86_399.9996, 90_061.5].into_iter().enumerate() {
            p.rows.push(TranscriptRow { start, end: start + if i == 1 { 0.0 } else { 1.25 }, text: texts[i].into(), speaker: i % 3, source: "audio".into(), needs_review: i % 2 == 0, words: vec![] });
        }
        p.rows.push(TranscriptRow { text: "w ".repeat(50_000).trim().into(), start: 90_070.0, end: 95_000.0, speaker: 1, source: "audio".into(), needs_review: false, words: vec![] });
        let json = dir.path().join("a.json");
        export_project(&p, &json, &ExportOptions { format: ExportFormat::Json, ..Default::default() })?;
        let back = Project::open_or_import(&json)?;
        assert_eq!(p.rows.len(), back.rows.len());
        for (a, b) in p.rows.iter().zip(&back.rows) {
            assert_eq!((a.start, a.end, &a.text, p.speaker_label(a.speaker), a.needs_review), (b.start, b.end, &b.text, back.speaker_label(b.speaker), b.needs_review));
        }
        let srt = render_subtitles(&p, &p.rows, &ExportOptions { format: ExportFormat::Srt, ..Default::default() });
        let times: Vec<_> = srt.lines().filter(|l| l.contains(" --> ")).collect();
        assert_eq!(times, ["00:00:00,000 --> 00:00:01,250", "00:00:00,000 --> 00:00:00,001", "00:01:00,000 --> 00:01:01,250", "01:00:00,000 --> 01:00:01,250",
            "01:00:00,000 --> 01:00:01,250", "24:00:00,000 --> 24:00:01,250", "25:01:01,500 --> 25:01:02,750", "25:01:10,000 --> 26:23:20,000"]);
        for (row, block) in p.rows.iter().zip(srt.split("\n\n")) {
            assert_eq!(block.lines().nth(2).unwrap(), format!("{}: {}", p.speaker_label(row.speaker), row.text.replace("<c>", "< c>")));
        }
        Ok(())
    }

    #[test]
    fn markdown_escapes_what_was_said() {
        for text in ["2 * 3 * 4", "call __init__ now", "type <enter> twice"] {
            let p = project(text);
            let out = render_markdown(&p, &p.rows, &ExportOptions { format: ExportFormat::Markdown, ..Default::default() });
            assert!(!out.contains(text), "unescaped, so a Markdown viewer changes it: {out}");
        }
        for (text, escaped) in [
            ("costs 1.5, not -2", "costs 1.5, not -2"), ("1. first\n   # two", "1\\. first  \n\\# two"), ("- yes", "\\- yes"),
            ("R&D &amp; x & y", "R\\&D \\&amp; x & y"), ("[a](b) `c` 1) d", "\\[a\\](b) \\`c\\` 1) d"), ("2024", "2024"),
        ] {
            assert_eq!(md_escape(text), escaped);
        }
    }

    /// Hebrew and Arabic paragraphs need w:bidi and their runs w:rtl.
    #[test]
    fn word_marks_right_to_left_lines() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("a.docx");
        let document = |text: &str| -> Result<String> {
            export_project(&project(text), &path, &ExportOptions { format: ExportFormat::Docx, ..Default::default() })?;
            Ok(std::io::read_to_string(zip::ZipArchive::new(File::open(&path)?)?.by_name("word/document.xml")?)?)
        };
        let xml = document("שלום, מה שלומך?")?;
        // Only the line itself, not the title or the name.
        // The two gaps before the line have the mark too.
        assert_eq!((xml.matches("<w:bidi/>").count(), xml.matches("<w:rtl/>").count()), (1, 3), "{xml}");
        // The line stays left to right, and only the Hebrew word has the mark.
        let xml = document("hello שלום")?;
        assert!(!xml.contains("<w:bidi/>"), "{xml}");
        let marked = |xml: &str| xml.split("<w:rtl/></w:rPr>").skip(1).map(|t| t.split_once('>').unwrap().1.split('<').next().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(marked(&xml), ["שלום"]);
        // A Latin name at the start doesn't turn the line around.
        let xml = document("Nova אמרה שהפגישה ב-12:30.")?;
        assert_eq!(xml.matches("<w:bidi/>").count(), 1, "{xml}");
        assert_eq!(marked(&xml), ["\u{200F}   ", "\u{200F}   ", " אמרה שהפגישה ב-12:30."]);
        for (text, parts) in [
            ("", vec![("", false)]), ("12:30", vec![("12:30", false)]), ("hi 5.", vec![("hi 5.", false)]),
            ("שלום Nova 5", vec![("שלום ", true), ("Nova 5", false)]),
            ("hello 5 שלום 7", vec![("hello 5 ", false), ("שלום 7", true)]),
        ] {
            assert_eq!(by_direction(text), parts);
        }
        Ok(())
    }

    #[test]
    fn markdown_without_names_and_times_is_still_text() {
        let p = project("# 1 fan");
        let out = render_markdown(&p, &p.rows, &ExportOptions { format: ExportFormat::Markdown, include_speakers: false, include_timestamps: false, ..Default::default() });
        assert!(!out.contains("\n# 1 fan"), "becomes a heading: {out}");
    }

    fn sample() -> Project {
        let mut p = Project::new_empty("Sample".into());
        p.names = vec!["A & B >".into()].into();
        p.rows.push(TranscriptRow {
            start: 0.0,
            end: 2.0,
            text: "2 < 3 & 4 > 1".into(),
            speaker: 0,
            source: "mic".into(),
            needs_review: false,
            words: vec![],
        });
        p
    }

    #[test]
    fn protected_files_and_existing_watched_exports_survive() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = sample();
        let path = dir.path().join("project.json");
        p.path = Some(path.clone());
        p.save()?;
        let opts = ExportOptions::default();
        let alias = dir.path().join("alias.json");
        fs::hard_link(&path, &alias)?;
        for dest in [&path, &alias, &path.with_extension("previous")] {
            assert!(export_project(&p, dest, &opts).is_err());
        }
        let audio = dir.path().join("audio.wav");
        fs::write(&audio, "audio")?;
        p.audio_sources.insert("mic".into(), audio.clone());
        assert!(export_project(&p, &audio, &opts).is_err());
        p.audio_sources.insert("mic".into(), dir.path().join("old-folder/audio.wav"));
        assert!(export_project(&p, &audio, &opts).is_err());
        assert_eq!(fs::read_to_string(audio)?, "audio");
        assert_eq!(Project::load(&path)?.title, p.title);
        let watched = dir.path().join("result.txt");
        assert_eq!(export_new(&p, dir.path(), "result", &opts)?, watched);
        fs::write(&watched, "user edits")?;
        // The name is taken, so it gets a number.
        for number in [2, 3] {
            assert_eq!(export_new(&p, dir.path(), "result", &opts)?, dir.path().join(format!("result ({number}).txt")));
        }
        assert_eq!(fs::read_to_string(&watched)?, "user edits");
        assert_eq!(fs::read_dir(dir.path())?.count(), 6);
        // All formats of one transcript share a number.
        assert_eq!(free_name(dir.path(), "result", &[ExportFormat::Srt, ExportFormat::Txt]), "result (4)");
        assert_eq!(free_name(dir.path(), "result", &[ExportFormat::Srt]), "result");
        Ok(())
    }

    /// Lines with a number and a Latin name, in every format and on the clipboard.
    #[test]
    fn arabic_and_hebrew_lines_keep_every_character() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let lines = [
            "قالت Nova إن الاجتماع الساعة 12:30، أليس كذلك؟", "Nova قالت إن الاجتماع الساعة 12:30.",
            "אמרתי ל-Nova שהפגישה ב-12:30, נכון?", "Nova אמרה שהפגישה ב-12:30.",
        ];
        let mut p = project(lines[0]);
        p.title = "محادثة 7".into();
        p.names = vec!["نورا".to_string(), "Nova".to_string(), "דנה".to_string()].into();
        p.rows = lines.iter().enumerate().map(|(i, line)| TranscriptRow {
            start: i as f64 * 8.0, end: i as f64 * 8.0 + 8.0, text: (*line).into(), speaker: i % 3, ..p.rows[0].clone()
        }).collect();
        for format in ExportFormat::ALL.iter().copied() {
            for resize_subtitles in [false, true] {
                let path = dir.path().join(format!("a.{}", format.extension()));
                export_project(&p, &path, &ExportOptions { format, resize_subtitles, max_chars_per_cue: 20, ..Default::default() })?;
                if let Some(keep) = std::env::var_os("RTL_DIR") {
                    fs::copy(&path, Path::new(&keep).join(path.file_name().unwrap()))?;
                }
                let shown = match format {
                    ExportFormat::Docx => {
                        let xml = std::io::read_to_string(zip::ZipArchive::new(File::open(&path)?)?.by_name("word/document.xml")?)?;
                        let texts = xml.replace("</w:p>", "\n").split('<').filter_map(|t| t.strip_prefix("w:t xml:space=\"preserve\">").map(str::to_string)
                            .or_else(|| t.split_once("\n").map(|_| "\n".into()))).collect::<String>();
                        assert!(texts.contains("محادثة 7"), "{texts}");
                        texts
                    }
                    ExportFormat::Json => serde_json::from_slice::<Vec<serde_json::Value>>(&fs::read(&path)?)?.iter()
                        .map(|r| format!("{} {}\n", r["speaker"].as_str().unwrap(), r["text"].as_str().unwrap())).collect(),
                    _ => fs::read_to_string(&path)?,
                };
                // A line can go over several cues.
                let split = resize_subtitles && matches!(format, ExportFormat::Srt | ExportFormat::Vtt);
                for (i, line) in lines.iter().enumerate() {
                    let words: Vec<_> = if split { line.split_whitespace().collect() } else { vec![line] };
                    let mut rest = shown.as_str();
                    for word in words {
                        rest = rest.split_once(word).unwrap_or_else(|| panic!("{format:?}, {word} of {line} is missing: {shown}")).1;
                    }
                    assert!(shown.contains(&p.names[i % 3]), "{shown}");
                }
                // Nothing is added but the marks in the gaps of a Word document.
                let shown = if format == ExportFormat::Docx { shown.replace("\u{200F}   ", "") } else { shown };
                assert!(!shown.chars().any(|c| matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FFFD}')), "{shown}");
            }
        }
        Ok(())
    }

    /// CT_PageMar in ECMA-376 requires all seven, and the parts in this order.
    #[test]
    fn word_files_have_every_required_margin() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("a.docx");
        export_project(&project("hi"), &path, &ExportOptions { format: ExportFormat::Docx, ..Default::default() })?;
        let xml = std::io::read_to_string(zip::ZipArchive::new(File::open(&path)?)?.by_name("word/document.xml")?)?;
        let margins = xml.split("<w:pgMar").nth(1).and_then(|t| t.split("/>").next()).unwrap();
        for name in ["top", "right", "bottom", "left", "header", "footer", "gutter"] {
            assert!(margins.contains(&format!(" w:{name}=\"")), "{name}: {margins}");
        }
        assert!(xml.trim_end().ends_with("</w:sectPr>\n  </w:body>\n</w:document>"), "{xml}");
        Ok(())
    }

    /// CommonMark drops hash signs at the end of a heading.
    #[test]
    fn a_title_that_ends_in_a_hash_keeps_it_in_markdown() {
        for (title, shown) in [("Take #", "# Take \\#"), ("a ## ", "# a \\#\\#"), ("C# notes", "# C# notes")] {
            let md = render_markdown(&Project::new_empty(title.into()), &[], &ExportOptions { format: ExportFormat::Markdown, include_speakers: false, ..Default::default() });
            assert_eq!(md.lines().next().unwrap().trim_end(), shown);
        }
    }

    /// "Ann--" and the end of the tag make the arrow that starts a cue, so players drop the words.
    #[test]
    fn a_voice_name_that_ends_in_dashes_does_not_break_vtt() {
        let mut p = project("hello");
        for name in ["Ann --", "Ann--", "--"] {
            p.names = vec![name.into()].into();
            let vtt = render_subtitles(&p, &p.rows, &ExportOptions { format: ExportFormat::Vtt, ..Default::default() });
            assert_eq!(vtt.matches("-->").count(), 1, "{vtt}");
            assert!(vtt.contains(&format!("<v {name} >hello")), "{vtt}");
        }
    }

    /// People untick these to share a transcript without names or times.
    #[test]
    fn unticked_content_stays_out_of_every_document() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = sample();
        p.names = vec!["Secretname".into()].into();
        p.rows[0].start = 3723.0;
        p.rows[0].end = 3725.0;
        for format in [ExportFormat::Txt, ExportFormat::Csv, ExportFormat::Markdown, ExportFormat::Docx, ExportFormat::Srt, ExportFormat::Vtt, ExportFormat::Json] {
            let path = dir.path().join(format!("out.{}", format.extension()));
            for (include_speakers, include_timestamps) in [(false, true), (true, false), (false, false), (true, true)] {
                export_project(&p, &path, &ExportOptions { format, include_speakers, include_timestamps, ..Default::default() })?;
                let text = if format == ExportFormat::Docx {
                    std::io::read_to_string(zip::ZipArchive::new(File::open(&path)?)?.by_name("word/document.xml")?)?
                } else {
                    fs::read_to_string(&path)?
                };
                assert_eq!(text.contains("Secretname"), include_speakers, "{format:?}");
                if !matches!(format, ExportFormat::Srt | ExportFormat::Vtt) {
                    assert_eq!(text.contains("01:02:03") || text.contains("3723"), include_timestamps, "{format:?}");
                }
                // The preview is the file.
                let preview = render_text(&p, &p.rows, &ExportOptions { format, include_speakers, include_timestamps, ..Default::default() });
                assert_eq!(preview.contains("Secretname"), include_speakers, "{format:?}");
                if format != ExportFormat::Docx {
                    assert_eq!(text.trim_start_matches('\u{FEFF}'), preview, "{format:?}");
                }
                if format == ExportFormat::Json {
                    assert_eq!(Project::open_or_import(&path).is_ok(), include_timestamps);
                }
                if format == ExportFormat::Csv {
                    let columns: Vec<_> = text.trim().lines().map(|l| l.split(',').count()).collect();
                    assert_eq!(columns[0], columns[1], "{text}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn all_formats_replace_only_the_selected_output() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let p = sample();
        for &format in ExportFormat::ALL {
            let path = dir.path().join(format!("sample.{}", format.extension()));
            fs::write(&path, "old")?;
            export_project(
                &p,
                &path,
                &ExportOptions {
                    format,
                    ..Default::default()
                },
            )?;
            assert!(fs::metadata(&path)?.len() > 3);
            match format {
                ExportFormat::Docx => {
                    let mut zip = zip::ZipArchive::new(File::open(&path)?)?;
                    assert!(zip.by_name("word/document.xml")?.size() > 0);
                }
                ExportFormat::Vtt => {
                    let text = fs::read_to_string(&path)?;
                    assert!(text.contains("<v A &amp; B &gt;>2 &lt; 3 &amp; 4 &gt; 1"));
                }
                ExportFormat::Json => {
                    assert_eq!(Project::open_or_import(&path)?.rows[0].text, p.rows[0].text)
                }
                _ => {}
            }
        }
        Ok(())
    }

    #[test]
    fn cue_width_counts_visible_characters_and_survives_timing_splits() {
        let mut p = sample();
        let unit = "e\u{301}👩‍💻漢";
        p.rows[0].text = unit.repeat(23);
        let cues = resize_rows(&p.rows, 24, 3.0);
        assert_eq!(cues.len(), 3);
        assert_eq!(
            cues.iter().map(|c| c.text.as_str()).collect::<String>(),
            p.rows[0].text
        );
        assert_eq!(cues[0].text, unit.repeat(8));
        p.rows[0].text = "a b c d e f g h abcdefghijklmnopqrstuvwx".into();
        p.rows[0].end = 12.0;
        let cues = resize_rows(&p.rows, 24, 3.0);
        assert!(cues
            .iter()
            .all(|c| c.text.graphemes(true).count() <= 24 && c.end - c.start <= 3.0));
        assert_eq!(
            cues.iter()
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            p.rows[0].text
        );
        p.rows[0].text = "hello".into();
        assert_eq!(resize_rows(&p.rows, 24, 3.0)[0].end, 3.0);
    }

    #[test]
    fn exports_open_cleanly_in_word_excel_and_players() -> Result<()> {
        use std::io::Read as _;
        let dir = tempfile::tempdir()?;
        let mut p = sample();
        p.names = vec!["Zoë".into()].into();
        p.rows[0].text = "tab\there\u{b}vt\u{1}x".into();
        let mut blank = p.rows[0].clone();
        blank.text = "  ".into();
        blank.start = 2.0;
        let mut last = p.rows[0].clone();
        last.text = "end".into();
        last.start = 3.0;
        last.end = 4.0;
        p.rows.extend([blank, last]);
        let out = |format, name: &str| -> Result<std::path::PathBuf> {
            let path = dir.path().join(name);
            export_project(&p, &path, &ExportOptions { format, ..Default::default() })?;
            Ok(path)
        };

        let csv = fs::read(out(ExportFormat::Csv, "t.csv")?)?;
        assert!(csv.starts_with("\u{FEFF}start,end".as_bytes()));
        assert!(String::from_utf8(csv)?.contains("Zoë"));

        let mut xml = String::new();
        zip::ZipArchive::new(File::open(out(ExportFormat::Docx, "t.docx")?)?)?
            .by_name("word/document.xml")?
            .read_to_string(&mut xml)?;
        assert!(!xml.chars().any(|c| c < ' ' && !matches!(c, '\t' | '\n' | '\r')));
        assert!(xml.contains(r#">tab</w:t><w:tab/><w:t xml:space="preserve">here</w:t><w:br/><w:t xml:space="preserve">vt x<"#));

        let srt = fs::read_to_string(out(ExportFormat::Srt, "t.srt")?)?;
        assert!(srt.contains("\n\n2\n00:00:03,000 --> 00:00:04,000\nZoë: end\n"), "{srt}");
        assert!(!srt.contains("\n3\n"));
        let vtt = fs::read_to_string(out(ExportFormat::Vtt, "t.vtt")?)?;
        assert_eq!(vtt.matches(" --> ").count(), 2);

        // Exported JSON resaved by an editor that adds a BOM still imports.
        let json = out(ExportFormat::Json, "t.json")?;
        let body = fs::read_to_string(&json)?;
        fs::write(&json, format!("\u{FEFF}{body}"))?;
        assert_eq!(Project::open_or_import(&json)?.rows.len(), 3);
        let mut saved = sample();
        saved.path = Some(dir.path().join("bom.verbatim.json"));
        saved.save()?;
        let path = saved.path.clone().unwrap();
        let body = fs::read_to_string(&path)?;
        fs::write(&path, format!("\u{FEFF}{body}"))?;
        assert_eq!(Project::load(&path)?.rows.len(), 1);
        assert_eq!(Project::open_or_import(&path)?.rows.len(), 1);
        Ok(())
    }
}

/// Seeded property test: random rows, widths and durations must always give
/// valid, in-order cues that keep every character and respect the limits.
#[test]
fn resized_subtitles_hold_their_limits_for_random_rows() {
    use unicode_segmentation::UnicodeSegmentation;
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let tokens = ["hi", "okay,", "Zürich", "👍🏽", "a\"b", "supercalifragilisticexpialidocious-and-then-some",
        "\n", "  ", "x", "東京", "-->", "<v>", "&"];
    for case in 0..3000 {
        let n_words = (next() % 25) as usize;
        let text: String = (0..n_words)
            .map(|_| tokens[(next() % tokens.len() as u64) as usize])
            .collect::<Vec<_>>()
            .join(" ");
        let start = ((next() % 100_000) as f64 - 2_000.0) / 1000.0;
        let end = start + ((next() % 40_000) as f64 - 2_000.0) / 1000.0;
        let max_chars = (next() % 120) as usize;
        let max_dur = (next() % 12_000) as f64 / 1000.0;
        let mut row = TranscriptRow {
            start, end, text: text.clone(), speaker: 0, source: "audio".into(),
            needs_review: false, words: Vec::new(),
        };
        if case % 2 == 0 {
            let words: Vec<_> = text.split_whitespace().collect();
            let step = (end - start).max(0.0) / words.len().max(1) as f64;
            row.words = words.iter().enumerate().map(|(i, w)| crate::project::WordTiming {
                start: start + step * i as f64, end: start + step * (i + 1) as f64, text: w.to_string(), probability: None,
            }).collect();
        }
        let cues = resize_rows(&[row], max_chars, max_dur);
        let squash = |s: &str| s.split_whitespace().collect::<String>();
        let joined: String = cues.iter().map(|c| squash(&c.text)).collect();
        assert_eq!(joined, squash(&text), "case {case}: text changed");
        let mut last = f64::MIN;
        for c in &cues {
            let ctx = format!("case {case}: {c:?} from {start}..{end} chars {max_chars} dur {max_dur}");
            assert!(c.text.graphemes(true).count() <= max_chars.max(20), "{ctx}: too wide");
            assert!(!c.text.trim().is_empty(), "{ctx}: empty cue");
            assert!(c.start >= last - 1e-9, "{ctx}: out of order");
            assert!(c.start >= start - 1e-9, "{ctx}: starts before the line");
            assert!(c.end > c.start, "{ctx}: ends before it starts");
            if end > start {
                assert!(c.end <= end + 1e-9, "{ctx}: ends after the line");
                assert!(c.end - c.start <= max_dur.max(1.0) + 1e-6, "{ctx}: too long");
            }
            last = c.start;
        }
        let mut project = Project::new_empty("p".into());
        project.rows = cues.clone();
        for format in [ExportFormat::Srt, ExportFormat::Vtt] {
            let opts = ExportOptions { format, ..ExportOptions::default() };
            let out = render_subtitles(&project, &cues, &opts);
            let blocks: Vec<&str> = out.trim_start_matches("WEBVTT\n\n").split("\n\n").filter(|b| !b.is_empty()).collect();
            assert_eq!(blocks.len(), cues.len(), "case {case} {format:?}: cue count\n{out}");
            for (i, b) in blocks.iter().enumerate() {
                let mut lines = b.lines();
                if format == ExportFormat::Srt {
                    assert_eq!(lines.next(), Some((i + 1).to_string().as_str()), "case {case}");
                }
                let timing = lines.next().unwrap();
                let (a, z) = timing.split_once(" --> ").unwrap();
                assert!(a < z, "case {case} {format:?}: empty or reversed cue {timing}");
                let body: Vec<&str> = lines.collect();
                assert!(!body.is_empty() && body.iter().all(|l| !l.trim().is_empty()), "case {case} {format:?}: bad body {b:?}");
                assert!(body.iter().all(|l| !l.contains("-->")), "case {case} {format:?}: arrow in text {b:?}");
            }
        }
    }
}

/// A line of an opened project can hold a break. Subtitles and Markdown keep it, and the preview of the
/// Word document shows it. Word shows a raw break inside `<w:t>` as a space.
#[test]
fn a_line_break_stays_one_in_word() {
    let mut p = Project::new_empty("Call".into());
    p.names = vec!["Ann".into()].into();
    p.rows.push(TranscriptRow { start: 0.0, end: 2.0, text: "first\nsecond".into(), speaker: 0, source: "audio".into(), needs_review: false, words: vec![] });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.docx");
    export_project(&p, &path, &ExportOptions { format: ExportFormat::Docx, ..Default::default() }).unwrap();
    let mut doc = String::new();
    std::io::Read::read_to_string(&mut zip::ZipArchive::new(File::open(&path).unwrap()).unwrap().by_name("word/document.xml").unwrap(), &mut doc).unwrap();
    assert!(doc.contains("<w:br/>") && !doc.contains("first\nsecond"), "the break is written as a plain character");
}

/// Breaks, tabs and control characters, in lines, names and the title. Each format has its own way
/// to hold a break, and a name that breaks would tear its line apart.
#[test]
fn breaks_tabs_and_control_characters_fit_every_format() {
    let mut p = Project::new_empty("Call\r\none".into());
    p.names = vec!["Ann\nLee\u{2028}X".into()].into();
    let text = "one\r\ntwo\rthree\u{2028}four\u{85}five\ta\u{0}b\u{1b}c";
    p.rows.push(TranscriptRow { start: 0.0, end: 2.0, text: text.into(), speaker: 0, source: "audio".into(), needs_review: false, words: vec![] });
    let dir = tempfile::tempdir().unwrap();
    for format in [ExportFormat::Txt, ExportFormat::Srt, ExportFormat::Vtt, ExportFormat::Csv, ExportFormat::Markdown, ExportFormat::Docx] {
        let opts = ExportOptions { format, resize_subtitles: false, include_speakers: true, ..Default::default() };
        let path = dir.path().join(format!("a.{}", format.extension()));
        export_project(&p, &path, &opts).unwrap();
        let (file, brk) = match format {
            ExportFormat::Docx => (std::io::read_to_string(zip::ZipArchive::new(File::open(&path).unwrap()).unwrap().by_name("word/document.xml").unwrap()).unwrap(), "</w:t><w:br/><w:t xml:space=\"preserve\">"),
            ExportFormat::Markdown => (std::fs::read_to_string(&path).unwrap(), "  \n"),
            _ => (std::fs::read_to_string(&path).unwrap(), "\n"),
        };
        assert!(file.contains(&["one", "two", "three", "four", "five"].join(brk)), "{format:?}: {file:?}");
        assert!(file.contains("Ann Lee X") && !file.chars().any(|c| c != '\n' && c != '\t' && (c.is_control() || c == '\u{2028}')), "{format:?}: {file:?}");
        assert_eq!(file.contains("five<w:tab/>") || file.contains("</w:t><w:tab/><w:t"), format == ExportFormat::Docx, "{format:?}");
        if matches!(format, ExportFormat::Markdown | ExportFormat::Docx) {
            assert!(file.contains("Call one"), "{format:?}: {file:?}");
        }
        assert_eq!(file.trim_start_matches('\u{FEFF}').replace("\r\n", "\n"), if format == ExportFormat::Docx { file.clone() } else { render_text(&p, &p.rows, &opts) }, "the preview differs");
    }
    // JSON has escapes for all of them, so it keeps the text as it is.
    let path = dir.path().join("a.json");
    export_project(&p, &path, &ExportOptions { format: ExportFormat::Json, ..Default::default() }).unwrap();
    let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(json[0]["text"], text);
}

/// Excel takes the wide forms for the usual ones where people write Japanese or Chinese.
#[test]
fn csv_guards_the_wide_signs_too() {
    for sign in ['=', '+', '-', '@', '＝', '＋', '－', '＠'] {
        assert_eq!(csv_escape(&format!(" {sign}1+1")), format!("\"' {sign}1+1\""));
    }
}

/// Each format with 20,000 lines, the middle of 15 times.
#[test]
#[ignore = "a measurement"]
fn time_of_every_export_with_20_000_lines() {
    let mut p = Project::new_empty("Long".into());
    p.names = (0..6).map(|i| format!("P{i}")).collect::<Vec<_>>().into();
    p.rows = (0..20_000).map(|i| TranscriptRow {
        start: i as f64 * 2.0, end: i as f64 * 2.0 + 1.5, text: format!("Line {i} says hello to everyone in the room, and that's it."), speaker: i % 6,
        source: "audio".into(), needs_review: i % 9 == 0, words: vec![],
    }).collect();
    let dir = tempfile::tempdir().unwrap();
    for format in [ExportFormat::Txt, ExportFormat::Srt, ExportFormat::Vtt, ExportFormat::Json, ExportFormat::Csv, ExportFormat::Markdown, ExportFormat::Docx] {
        let opts = ExportOptions { format, ..Default::default() };
        let mut times: Vec<_> = (0..15).map(|_| {
            let started = std::time::Instant::now();
            if format == ExportFormat::Docx {
                export_project(&p, &dir.path().join("a.docx"), &opts).unwrap();
            } else {
                assert!(render_text(&p, &p.rows, &opts).len() > 1_000_000);
            }
            started.elapsed().as_secs_f64() * 1e3
        }).collect();
        times.sort_by(f64::total_cmp);
        println!("{format:?}: {:.2} ms", times[7]);
    }
}

/// Most lines are taken as they are, without a look at each letter.
#[test]
fn text_is_tidied_exactly_where_it_has_to_be() {
    for c in '\0'..=char::MAX {
        let odd = c.is_control() && !matches!(c, '\n' | '\t') || matches!(c, '\u{2028}' | '\u{2029}' | '\u{FFFE}' | '\u{FFFF}');
        let text = format!("a{c}b");
        let tidy = plain(&text);
        assert_eq!(tidy != text, odd, "{c:?}");
        assert!(!odd || matches!(&*tidy, "a b" | "a\nb"), "{c:?}: {tidy:?}");
    }
}
