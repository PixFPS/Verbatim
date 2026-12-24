//! Reads what search needs from a project file: no word timings, so it is several times
//! faster than opening the project. Accepts what `crate::project::Project` accepts.
use anyhow::{Context, Result, ensure};
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::{collections::BTreeMap, fmt, path::Path};

#[derive(Debug, Default, serde::Deserialize)]
pub(super) struct Saved {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub names: Vec<Option<String>>,
    pub rows: Vec<Row>,
    /// Track name to audio file.
    #[serde(default)]
    pub audio_sources: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "readable")]
    pub recorded: Option<crate::recorded::Recorded>,
}

fn readable<'de, D: Deserializer<'de>>(d: D) -> Result<Option<crate::recorded::Recorded>, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).ok())
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Row {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub speaker: usize,
    pub source: String,
}

impl Saved {
    pub fn parse(raw: &[u8]) -> Result<Self> {
        // Notepad may add a byte order mark.
        let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
        let saved: Self = serde_json::from_slice(raw).context("Not a readable project")?;
        // The same limit as opening a project.
        ensure!(saved.rows.iter().all(|r| r.speaker < 1000), "Invalid speaker number");
        Ok(saved)
    }

    /// The name Review shows for a voice.
    pub fn speaker(&self, index: usize) -> String {
        match self.names.get(index).and_then(|n| n.as_deref()).map(str::trim) {
            Some(name) if !name.is_empty() => name.to_string(),
            _ => format!("Voice {:02}", index + 1),
        }
    }
}

/// A line is an object, or in older VoiceDesk projects `[start, end, text, speaker, source, check]`.
impl<'de> Deserialize<'de> for Row {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(field_identifier, rename_all = "snake_case")]
        enum Field {
            Start,
            End,
            Text,
            Speaker,
            Source,
            #[serde(other)]
            Other,
        }
        struct Line;
        impl<'de> Visitor<'de> for Line {
            type Value = Row;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a transcript line")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Row, A::Error> {
                let (mut start, mut end, mut text, mut speaker, mut source) = (None, None, None, None, None);
                while let Some(key) = map.next_key()? {
                    match key {
                        Field::Start => start = Some(map.next_value()?),
                        Field::End => end = Some(map.next_value()?),
                        Field::Text => text = Some(map.next_value()?),
                        Field::Speaker => speaker = Some(map.next_value()?),
                        Field::Source => source = Some(map.next_value()?),
                        Field::Other => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                let missing = serde::de::Error::missing_field;
                Ok(Row {
                    start: start.ok_or_else(|| missing("start"))?,
                    end: end.ok_or_else(|| missing("end"))?,
                    text: text.ok_or_else(|| missing("text"))?,
                    speaker: speaker.ok_or_else(|| missing("speaker"))?,
                    source: source.unwrap_or_default(),
                })
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Row, A::Error> {
                let short = || serde::de::Error::custom("a transcript line is incomplete");
                let row = Row {
                    start: seq.next_element()?.ok_or_else(short)?,
                    end: seq.next_element()?.ok_or_else(short)?,
                    text: seq.next_element()?.ok_or_else(short)?,
                    speaker: seq.next_element()?.ok_or_else(short)?,
                    source: seq.next_element()?.ok_or_else(short)?,
                };
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(row)
            }
        }
        d.deserialize_any(Line)
    }
}

pub(super) fn is_project(name: &str) -> bool {
    let name = name.to_lowercase();
    name.ends_with(".verbatim.json") || name.ends_with(".vdesk")
}

pub(super) fn stem(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let end = name.to_lowercase().rfind(".verbatim.json").or_else(|| name.rfind('.')).unwrap_or(name.len());
    name.get(..end).unwrap_or(&name).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_current_and_older_projects() {
        let now = br#"{"title":"Call","expected_speakers":2,"names":["Ann",""],"rows":[
            {"start":1.5,"end":2,"text":"hi","speaker":1,"source":"mic","needs_review":false,
             "words":[{"start":1.5,"end":2.0,"text":"hi"}]}],"audio_sources":{"mic":"C:\\a\\mic.wav"},"later":{"x":[1]}}"#;
        let p = Saved::parse(now).unwrap();
        assert_eq!(p.rows, [Row { start: 1.5, end: 2., text: "hi".into(), speaker: 1, source: "mic".into() }]);
        assert_eq!((p.speaker(0), p.speaker(1), p.speaker(7)), ("Ann".into(), "Voice 02".into(), "Voice 08".into()));
        let old = "\u{feff}{\"title\":\"Old\",\"expected\":1,\"names\":[\"A\"],\"rows\":[[0,1,\"ok\",0,\"mic\",false]]}";
        assert_eq!(Saved::parse(old.as_bytes()).unwrap().rows[0].text, "ok");
        for bad in ["", "{", "{}", "[]", r#"{"rows":[{"text":"x"}]}"#, r#"{"rows":[[0,1]]}"#, r#"{"rows":[[0,1,"a",5000,"m",false]]}"#] {
            assert!(Saved::parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_the_noted_date() {
        let saved = |recorded: &str| Saved::parse(format!(r#"{{"rows":[],"recorded":{recorded}}}"#).as_bytes()).unwrap().recorded;
        let noted = saved(r#"{"at":"2026-12-20T20:15:03+01:00","from":"container"}"#).unwrap();
        assert_eq!((noted.at.to_rfc3339().as_str(), noted.from), ("2026-12-20T20:15:03+01:00", crate::recorded::RecordedFrom::Container));
        // A date that makes no sense doesn't hide the words.
        for bad in ["null", "7", r#"{"at":"soon","from":"container"}"#, r#"{"at":"2026-12-20T20:15:03+01:00","from":"later"}"#] {
            assert!(saved(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn knows_a_project_by_its_name() {
        assert_eq!(stem(Path::new("projects/x/call.verbatim.json")), "call");
        assert_eq!(stem(Path::new("a.b.vdesk")), "a.b");
        assert!(is_project("X.Verbatim.JSON") && !is_project("x.verbatim.previous") && !is_project("x.verbatim.1.tmp"));
        assert!(!is_project("call.app-date.json"));
    }
}
