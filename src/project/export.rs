use crate::project::{format_srt_timestamp, format_timestamp, format_vtt_timestamp, Project, TranscriptRow};
use crate::theme::speaker_hex;
use anyhow::Result;
use serde::Serialize;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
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
    let rows = if opts.resize_subtitles
        && matches!(opts.format, ExportFormat::Srt | ExportFormat::Vtt)
    {
        resize_rows(&project.rows, opts.max_chars_per_cue, opts.max_cue_duration_secs)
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
            fs::write(path, out)?;
        }
        ExportFormat::Srt => {
            let mut out = String::new();
            for (idx, row) in rows.iter().enumerate() {
                out.push_str(&format!(
                    "{}\n{} --> {}\n",
                    idx + 1,
                    format_srt_timestamp(row.start),
                    format_srt_timestamp(row.end.max(row.start + 0.1))
                ));
                if opts.include_speakers {
                    out.push_str(&format!("{}: ", project.speaker_label(row.speaker)));
                }
                out.push_str(&row.text);
                out.push_str("\n\n");
            }
            fs::write(path, out)?;
        }
        ExportFormat::Vtt => {
            let mut out = String::from("WEBVTT\n\n");
            for row in &rows {
                out.push_str(&format!(
                    "{} --> {}\n",
                    format_vtt_timestamp(row.start),
                    format_vtt_timestamp(row.end.max(row.start + 0.1))
                ));
                if opts.include_speakers {
                    out.push_str(&format!("<v {}>", project.speaker_label(row.speaker)));
                }
                out.push_str(&row.text);
                out.push_str("\n\n");
            }
            fs::write(path, out)?;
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
            fs::write(path, serde_json::to_string_pretty(&exported)?)?;
        }
        ExportFormat::Csv => {
            let mut out = String::from("start,end,timestamp,speaker,text,needs_review\n");
            for r in &rows {
                let spk = csv_escape(&project.speaker_label(r.speaker));
                let txt = csv_escape(&r.text);
                out.push_str(&format!(
                    "{:.3},{:.3},{},{},{},{}\n",
                    r.start,
                    r.end,
                    format_timestamp(r.start),
                    spk,
                    txt,
                    r.needs_review
                ));
            }
            fs::write(path, out)?;
        }
        ExportFormat::Markdown => {
            let mut out = format!("# {}\n\n", project.title);
            let speakers: Vec<String> = (0..project.names.len())
                .map(|i| project.speaker_label(i))
                .collect();
            out.push_str(&format!("**Speakers:** {}\n\n---\n\n", speakers.join(" · ")));
            for r in &rows {
                if opts.include_timestamps {
                    out.push_str(&format!("`{}` ", format_timestamp(r.start)));
                }
                if opts.include_speakers {
                    out.push_str(&format!("**{}:** ", project.speaker_label(r.speaker)));
                }
                out.push_str(&r.text);
                out.push_str("\n\n");
            }
            fs::write(path, out)?;
        }
        ExportFormat::Docx => {
            write_docx(project, &rows, path, opts)?;
        }
    }
    Ok(())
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
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Pure-Rust minimal valid OOXML `.docx` writer with styled heading and color-coded speakers.
fn write_docx(
    project: &Project,
    rows: &[TranscriptRow],
    path: &Path,
    opts: &ExportOptions,
) -> Result<()> {
    let file = File::create(path)?;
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
    // Speaker roster line
    let roster = (0..project.names.len())
        .map(|i| project.speaker_label(i))
        .collect::<Vec<_>>()
        .join("   /   ");
    body.push_str(&format!(
        r#"<w:p><w:pPr><w:spacing w:after="240"/></w:pPr><w:r><w:rPr><w:color w:val="59687B"/><w:sz w:val="20"/></w:rPr><w:t>{}</w:t></w:r></w:p>"#,
        xml_escape(&roster)
    ));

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
        if row.text.len() <= max_chars && (row.end - row.start) <= max_dur {
            out.push(row.clone());
            continue;
        }
        let words: Vec<&str> = row.text.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        let mut chunks: Vec<String> = Vec::new();
        let mut cur = String::new();
        for w in words {
            if !cur.is_empty() && cur.len() + 1 + w.len() > max_chars {
                chunks.push(cur);
                cur = w.to_string();
            } else {
                if !cur.is_empty() {
                    cur.push(' ');
                }
                cur.push_str(w);
            }
        }
        if !cur.is_empty() {
            chunks.push(cur);
        }
        let total_chars: usize = chunks.iter().map(|c| c.len().max(1)).sum();
        let total_dur = (row.end - row.start).max(0.2);
        let mut t = row.start;
        for chunk in chunks {
            let frac = chunk.len().max(1) as f64 / total_chars as f64;
            let seg_end = (t + total_dur * frac).min(row.end);
            out.push(TranscriptRow {
                start: t,
                end: seg_end,
                text: chunk,
                speaker: row.speaker,
                source: row.source.clone(),
                needs_review: row.needs_review,
                words: Vec::new(),
            });
            t = seg_end;
        }
    }
    out
}

#[test]
fn csv_quotes_formula_like_text() {
    assert_eq!(csv_escape(" =1+1"), "\"' =1+1\"");
    assert_eq!(csv_escape("Hello, world"), "\"Hello, world\"");
}
