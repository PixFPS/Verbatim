use crate::project::{
    format_srt_timestamp, format_timestamp, format_vtt_timestamp, Project, TranscriptRow,
};
use crate::theme::speaker_hex;
use anyhow::Result;
use serde::Serialize;
use std::fs::File;
use std::io::Write;
use std::path::Path;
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
        let backup = source.with_extension("previous");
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
    pending.persist(path)?;
    Ok(())
}

/// A watched folder has no overwrite confirmation. Keep any existing file,
/// including one created by another job while this export was rendering.
pub fn export_new(project: &Project, path: &Path, opts: &ExportOptions) -> Result<()> {
    let pending = render_export(project, path, opts)?;
    pending.persist_noclobber(path)?;
    Ok(())
}

fn render_export(
    project: &Project,
    path: &Path,
    opts: &ExportOptions,
) -> Result<tempfile::NamedTempFile> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut pending = tempfile::NamedTempFile::new_in(dir)?;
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

    match opts.format {
        ExportFormat::Txt => {
            let mut out = String::from("\u{FEFF}");
            for row in &rows {
                let mut line = String::new();
                if opts.include_timestamps {
                    line.push_str(&format!("[{}] ", format_timestamp(row.start)));
                }
                if opts.include_speakers {
                    line.push_str(&format!("{}: ", project.speaker_label(row.speaker)));
                }
                line.push_str(&row.text);
                out.push_str(&line);
                out.push('\n');
            }
            file.write_all(out.as_bytes())?;
        }
        ExportFormat::Srt | ExportFormat::Vtt => {
            file.write_all(render_subtitles(project, &rows, opts).as_bytes())?;
        }
        ExportFormat::Json => {
            #[derive(Serialize)]
            struct JsonRow {
                start: f64,
                end: f64,
                speaker: String,
                text: String,
                check: bool,
                source: String,
            }
            let exported: Vec<JsonRow> = rows
                .iter()
                .map(|r| JsonRow {
                    start: r.start,
                    end: r.end,
                    speaker: project.speaker_label(r.speaker),
                    text: r.text.clone(),
                    check: r.needs_review,
                    source: r.source.clone(),
                })
                .collect();
            serde_json::to_writer_pretty(&mut *file, &exported)?;
        }
        ExportFormat::Csv => {
            // The BOM makes Excel read names and text as UTF-8 instead of the ANSI code page.
            let mut out = String::from("\u{FEFF}");
            if opts.include_timestamps {
                out.push_str("start,end,timestamp,");
            }
            if opts.include_speakers {
                out.push_str("speaker,");
            }
            out.push_str("text,needs_review\n");
            for r in &rows {
                if opts.include_timestamps {
                    out.push_str(&format!("{:.3},{:.3},{},", r.start, r.end, format_timestamp(r.start)));
                }
                if opts.include_speakers {
                    out.push_str(&csv_escape(&project.speaker_label(r.speaker)));
                    out.push(',');
                }
                out.push_str(&format!("{},{}\n", csv_escape(&r.text), r.needs_review));
            }
            file.write_all(out.as_bytes())?;
        }
        ExportFormat::Markdown => {
            file.write_all(render_markdown(project, &rows, opts).as_bytes())?;
        }
        ExportFormat::Docx => {
            write_docx(project, &rows, file, opts)?;
        }
    }
    file.sync_all()?;
    Ok(pending)
}

pub fn render_markdown(project: &Project, rows: &[TranscriptRow], opts: &ExportOptions) -> String {
    let mut out = format!("# {}\n\n", project.title);
    if opts.include_speakers {
        let speakers: Vec<String> = (0..project.names.len()).map(|i| project.speaker_label(i)).collect();
        out.push_str(&format!("**Speakers:** {}\n\n---\n\n", speakers.join(" · ")));
    }
    for r in rows {
        if opts.include_timestamps {
            out.push_str(&format!("`{}` ", format_timestamp(r.start)));
        }
        if opts.include_speakers {
            out.push_str(&format!("**{}:** ", project.speaker_label(r.speaker)));
        }
        out.push_str(&r.text);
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
    let rows = rows.iter().filter(|r| !r.text.trim().is_empty());
    for (idx, row) in rows.enumerate() {
        if !vtt {
            writeln!(out, "{}", idx + 1).unwrap();
        }
        // Work in whole milliseconds so a cue never rounds or clamps to zero length.
        let start_ms = (row.start.max(0.0) * 1000.0).round();
        let end_ms = (row.end.max(0.0) * 1000.0).round().max(start_ms + 1.0);
        writeln!(out, "{} --> {}", timestamp(start_ms / 1000.0), timestamp(end_ms / 1000.0)).unwrap();
        if opts.include_speakers {
            let name = project.speaker_label(row.speaker);
            if vtt {
                write!(out, "<v {}>", vtt_escape(&name)).unwrap();
            } else {
                write!(out, "{}: ", srt_text(&name.replace(['\r', '\n'], " "))).unwrap();
            }
        }
        if vtt {
            out.push_str(&vtt_escape(&row.text));
        } else {
            out.push_str(
                &row.text
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(srt_text)
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        out.push_str("\n\n");
    }
    out
}

/// SRT has no escapes, and readers take any line with "-->" for a timing line.
fn srt_text(text: &str) -> String {
    let mut text = text.to_string();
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
    // Spreadsheet readers can evaluate formulas even in quoted CSV fields.
    if s.trim_start().starts_with(['=', '+', '-', '@']) || s.starts_with(['\t', '\r', '\n']) {
        return format!("\"'{}\"", s.replace('"', "\"\""));
    }
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn xml_escape(s: &str) -> String {
    // Control characters are not allowed in XML; Word refuses the whole document.
    s.chars()
        .map(|c| match c {
            '\t' | '\n' | '\r' => c,
            c if c < ' ' || matches!(c, '\u{FFFE}' | '\u{FFFF}') => ' ',
            c => c,
        })
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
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
    body.push_str(&format!(
        r#"<w:p><w:pPr><w:spacing w:after="160"/></w:pPr><w:r><w:rPr><w:b/><w:sz w:val="36"/><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri"/></w:rPr><w:t>{}</w:t></w:r></w:p>"#,
        xml_escape(&project.title)
    ));
    if opts.include_speakers {
        let roster = (0..project.names.len())
            .map(|i| project.speaker_label(i))
            .collect::<Vec<_>>()
            .join("   /   ");
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:spacing w:after="240"/></w:pPr><w:r><w:rPr><w:color w:val="59687B"/><w:sz w:val="20"/></w:rPr><w:t>{}</w:t></w:r></w:p>"#,
            xml_escape(&roster)
        ));
    }

    for row in rows {
        body.push_str(r#"<w:p><w:pPr><w:keepLines/><w:spacing w:after="100"/></w:pPr>"#);
        if opts.include_timestamps {
            body.push_str(&format!(
                r#"<w:r><w:rPr><w:color w:val="59687B"/><w:sz w:val="20"/></w:rPr><w:t xml:space="preserve">{}   </w:t></w:r>"#,
                format_timestamp(row.start)
            ));
        }
        if opts.include_speakers {
            let color = speaker_hex(row.speaker);
            body.push_str(&format!(
                r#"<w:r><w:rPr><w:b/><w:color w:val="{}"/><w:sz w:val="22"/></w:rPr><w:t xml:space="preserve">{}   </w:t></w:r>"#,
                color,
                xml_escape(&project.speaker_label(row.speaker))
            ));
        }
        body.push_str(&format!(
            r#"<w:r><w:rPr><w:sz w:val="22"/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r>"#,
            xml_escape(&row.text)
        ));
        body.push_str("</w:p>");
    }

    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    {body}
    <w:sectPr><w:pgMar w:top="1008" w:right="1224" w:bottom="1008" w:left="1224"/></w:sectPr>
  </w:body>
</w:document>"#
    );

    zip.start_file("word/document.xml", options)?;
    zip.write_all(doc_xml.as_bytes())?;
    zip.finish()?;
    Ok(())
}

/// Splits long transcript rows into subtitle-sized cues based on character budget and max duration.
pub fn resize_rows(rows: &[TranscriptRow], max_chars: usize, max_dur: f64) -> Vec<TranscriptRow> {
    let max_chars = max_chars.max(20);
    let max_dur = max_dur.max(1.0);
    let mut out = Vec::new();
    for row in rows {
        let duration = (row.end - row.start).max(0.001);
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

#[test]
fn csv_quotes_formula_like_text() {
    assert_eq!(csv_escape(" =1+1"), "\"' =1+1\"");
    assert_eq!(csv_escape("Hello, world"), "\"Hello, world\"");
}

#[cfg(test)]
mod export_tests {
    use super::*;
    use std::fs;

    fn sample() -> Project {
        let mut p = Project::new_empty("Sample".into());
        p.names = vec!["A & B >".into()];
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
        export_new(&p, &watched, &opts)?;
        fs::write(&watched, "user edits")?;
        assert!(export_new(&p, &watched, &opts).is_err());
        assert_eq!(fs::read_to_string(&watched)?, "user edits");
        assert_eq!(fs::read_dir(dir.path())?.count(), 4);
        Ok(())
    }

    /// People untick these to share a transcript without names or times.
    #[test]
    fn unticked_content_stays_out_of_every_document() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = sample();
        p.names = vec!["Secretname".into()];
        p.rows[0].start = 3723.0;
        p.rows[0].end = 3725.0;
        for format in [ExportFormat::Txt, ExportFormat::Csv, ExportFormat::Markdown, ExportFormat::Docx, ExportFormat::Srt, ExportFormat::Vtt] {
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
        p.names = vec!["Zoë".into()];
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
        assert!(xml.contains("tab\there vt x"));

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
        let row = TranscriptRow {
            start, end, text: text.clone(), speaker: 0, source: "audio".into(),
            needs_review: false, words: Vec::new(),
        };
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
