//! When a recording was made, read once from the source file while it is still there.
//! Projects keep the answer, because their own audio files are new copies.
use chrono::{DateTime, Datelike, FixedOffset, Local, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordedFrom {
    /// The creation time stored in the media file.
    Container,
    /// A date in the file name, as recorders like OBS write it.
    FileName,
    /// The file's modified time. Copying keeps it, editing the file doesn't.
    FileModified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recorded {
    pub at: DateTime<FixedOffset>,
    pub from: RecordedFrom,
}

/// Where the date of a project came from, most trusted first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Someone set it, in an app where that is possible: see
    /// [`CorrectedDates`](crate::spec::CorrectedDates).
    Corrected,
    Container,
    FileName,
    FileModified,
    /// The project was made without noting a date, but its title has one.
    Title,
    /// When the project was made, which can be long after the recording.
    ProjectMade,
}

impl Source {
    /// Follows "Recorded <date>" on a page.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Corrected => "set by you",
            Self::Container => "from the recording",
            Self::FileName => "from the file name",
            Self::FileModified => "from the file's modified time",
            Self::Title => "from the project title",
            Self::ProjectMade => "when the project was made",
        }
    }
}

/// When the recording of a project was made, and how that is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct When {
    pub at: DateTime<FixedOffset>,
    pub source: Source,
}

impl When {
    /// The date and time on this PC's clock.
    pub fn local(&self) -> NaiveDateTime {
        self.at.with_timezone(&Local).naive_local()
    }
}

/// When a project's recording was made. `noted` is the project's own `recorded` field. Reads
/// no file. `None` when nothing says.
pub fn when(project: &Path, title: &str, noted: Option<&Recorded>) -> Option<When> {
    let of = |at, source| When { at, source };
    let name = project.file_name().unwrap_or_default().to_string_lossy();
    noted
        .map(|n| of(n.at, match n.from {
            RecordedFrom::Container => Source::Container,
            RecordedFrom::FileName => Source::FileName,
            RecordedFrom::FileModified => Source::FileModified,
        }))
        .or_else(|| Some(of(local(written_date(title).or_else(|| written_date(&name))?)?, Source::Title)))
        .or_else(|| Some(of(made(project)?, Source::ProjectMade)))
}

/// Project folders start with the time they were made, in UTC.
fn made(project: &Path) -> Option<DateTime<FixedOffset>> {
    let stamp = project.parent()?.file_name()?.to_str()?.get(..15)?;
    let made = NaiveDateTime::parse_from_str(stamp, "%Y%m%d-%H%M%S").ok()?;
    Some(made.and_utc().with_timezone(&Local).fixed_offset())
}

/// The date of a source recording: from the container, then the file name, then the
/// modified time. A file fetched from a link was modified when it was downloaded, so for
/// those the last step is skipped.
pub fn of_recording(path: &Path, ffmpeg_override: &str) -> Option<Recorded> {
    from_parts(
        crate::audio::container_creation_time(path, ffmpeg_override).as_deref(),
        &path.file_stem()?.to_string_lossy(),
        path.metadata().and_then(|m| m.modified()).ok()
            .filter(|_| !path.starts_with(crate::spec::spec().url_import_dir()))
            .map(|t| DateTime::<Local>::from(t).fixed_offset()),
    )
}

fn from_parts(container: Option<&str>, name: &str, modified: Option<DateTime<FixedOffset>>) -> Option<Recorded> {
    let recorded = |at, from| Recorded { at, from };
    // A clock can run wrong, and some write their local time as if it were UTC. More than a
    // day ahead is no recording.
    let past = |t: &DateTime<FixedOffset>| *t <= Local::now() + chrono::Duration::days(1);
    // Some writers leave the container's clock at its zero, in 1904 or 1970.
    let container = container
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .filter(|t| t.year() >= 1990 && past(t))
        .map(|t| recorded(t.with_timezone(&Local).fixed_offset(), RecordedFrom::Container));
    container
        .or_else(|| Some(recorded(written(name)?.moment()?, RecordedFrom::FileName)))
        .or_else(|| Some(recorded(modified.filter(past)?, RecordedFrom::FileModified)))
}

/// A clock reading on this PC as a moment in time.
pub fn local(at: NaiveDateTime) -> Option<DateTime<FixedOffset>> {
    // Clocks going forward skip an hour, which then has no moment of its own.
    let hour = chrono::Duration::hours(1);
    at.and_local_timezone(Local).earliest()
        .or_else(|| (at + hour).and_local_timezone(Local).earliest())
        .map(|t| t.fixed_offset())
}

/// A date and time in a name.
#[derive(Clone, Copy)]
struct Written {
    at: NaiveDateTime,
    /// Phones by Google and Zoom write the time of Greenwich.
    utc: bool,
}

impl Written {
    fn moment(self) -> Option<DateTime<FixedOffset>> {
        if self.utc { Some(self.at.and_utc().with_timezone(&Local).fixed_offset()) } else { local(self.at) }
    }
}

/// `201503` or `2015`.
fn clock(s: &str) -> Option<NaiveTime> {
    let number = |s: &str| s.parse().ok();
    NaiveTime::from_hms_opt(number(&s[..2])?, number(&s[2..4])?, s.get(4..6).and_then(number).unwrap_or(0))
}

/// The time right after a date, like ` 20-15-03`, `_201503`, ` 8-15 PM` or `T20h15`. What
/// belongs to the picture or the sound, like `1440p60`, `1920x1080` or `30 fps`, is no time.
fn written_time(text: &str) -> Option<NaiveTime> {
    // The next number, if it is close: its digits and what follows it.
    fn number(text: &str) -> Option<(&str, &str)> {
        let start = text.find(|c: char| c.is_ascii_digit()).filter(|&at| at <= 3)?;
        let text = &text[start..];
        let end = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
        Some(text.split_at(end))
    }
    fn letters(text: &str) -> String {
        text.chars().take_while(|c| c.is_alphabetic()).collect::<String>().to_lowercase()
    }
    fn gap(text: &str) -> &str {
        // macOS puts a narrow space before PM.
        text.strip_prefix([' ', '_', '-', '.', '\u{202f}', '\u{a0}']).unwrap_or(text)
    }
    let is_size = |digits: &str, after: &str| {
        let unit = |w: &str| matches!(w, "fps" | "hz" | "khz" | "kbps" | "mbps");
        let next = letters(after);
        // A number like 1440 with a frame rate behind it.
        let rate = matches!(digits, "1440" | "1200" | "1600") && number(after).is_some_and(|(n, rest)| n.len() <= 3 && (unit(&letters(rest)) || unit(&letters(gap(rest)))));
        matches!(next.as_str(), "p" | "i" | "k" | "x" | "bit" | "mb" | "gb" | "ch") && !after.to_lowercase().starts_with("p.m") || unit(&next) || unit(&letters(gap(after))) || letters(gap(after)) == "x" || rate
    };
    // Whether "PM" or "AM" follows.
    let half = |after: &str| -> Option<bool> {
        let rest = gap(after);
        let small = rest.to_lowercase();
        let (pm, len) = [("a.m.", false), ("p.m.", true), ("am", false), ("pm", true)].iter().find(|(w, _)| small.starts_with(w)).map(|(w, pm)| (*pm, w.len()))?;
        let end = small[len..].chars().next();
        if end.is_some_and(char::is_alphanumeric) {
            return None;
        }
        // "12-30 am Sonntag" is German for "on Sunday".
        let german = !pm && rest.starts_with("am") && rest.len() < after.len() && small[len..].starts_with(' ') && small[len..].trim_start().starts_with(char::is_alphabetic);
        (!german).then_some(pm)
    };
    let on_the_clock = |hour: u32, pm: Option<bool>| match pm {
        Some(true) if hour < 12 => hour + 12,
        Some(false) if hour == 12 => 0,
        _ => hour,
    };

    let (first, after) = number(text)?;
    // In "AUD-20261220-WA0012" it counts the recordings of a day.
    let between = letters(text[..text.len() - after.len() - first.len()].trim_start_matches(|c: char| !c.is_alphabetic()));
    if !matches!(between.as_str(), "" | "t") {
        return None;
    }
    if is_size(first, after) {
        return None;
    }
    if matches!(first.len(), 4 | 6) {
        let time = clock(first)?;
        return time.with_hour(on_the_clock(time.hour(), half(after)));
    }
    if first.len() > 2 {
        return None;
    }
    let hour = first.parse().ok()?;
    // Minutes and seconds, as long as they are two digits and not a frame rate.
    let part = |after| number(after).filter(|(n, rest)| n.len() == 2 && !is_size(n, rest) && half(after).is_none());
    let Some((minute, after)) = part(after) else {
        // An hour alone needs its PM.
        return half(after).filter(|_| (1..=12).contains(&hour)).and_then(|pm| NaiveTime::from_hms_opt(on_the_clock(hour, Some(pm)), 0, 0));
    };
    let (second, after) = part(after).unwrap_or(("0", after));
    let pm = half(after);
    if first.len() == 1 && pm.is_none() {
        return None;
    }
    NaiveTime::from_hms_opt(on_the_clock(hour, pm), minute.parse().ok()?, second.parse().ok()?)
}

/// The first date written in a text, like `2026-12-20 20-15-03`, `20261220_201503`,
/// `2026.12.20`, `20.12.2026` or `20.12.26`. Without a time it is midnight. A date that could
/// be two days, like `05-06-2026`, is passed over. By this PC's clock.
pub fn written_date(all: &str) -> Option<NaiveDateTime> {
    let found = written(all)?;
    if found.utc { Some(found.moment()?.naive_local()) } else { Some(found.at) }
}

fn written(all: &str) -> Option<Written> {
    let mut runs: Vec<(&str, usize)> = Vec::new();
    for part in all.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()) {
        runs.push((part, part.as_ptr() as usize - all.as_ptr() as usize));
    }
    let end = |i: usize| runs[i].1 + runs[i].0.len();
    let year_first = |i: usize| {
        let [y, m, d] = [i, i + 1, i + 2].map(|i| runs.get(i).map_or("", |r| r.0));
        let written = y.len() == 4 && [m, d].iter().all(|s| (1..=2).contains(&s.len())) && [i, i + 1].iter().all(|&i| runs[i + 1].1 - end(i) <= 3);
        written.then(|| NaiveDate::from_ymd_opt(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?)).flatten().filter(believable)
    };
    let mut i = 0;
    while i < runs.len() {
        let text = runs[i].0;
        let (day, next) = if text.len() == 8 || text.len() == 14 {
            (NaiveDate::parse_from_str(&text[..8], "%Y%m%d").ok().filter(believable), i + 1)
        } else if text.len() == 4 {
            (year_first(i), i + 3)
        } else if let Some((day, sign)) = runs.get(i..i + 3).and_then(|r| year_last(all, r)) {
            // "clip_3_12_2026-12-20": the year belongs to what follows it.
            let other = sign == '_' && all[end(i + 2)..].starts_with(['-', '.']) && year_first(i + 2).is_some();
            if other {
                i += 2;
                continue;
            }
            if day.is_none() {
                i += 3;
                continue;
            }
            (day, i + 3)
        } else {
            (None, i + 1)
        };
        let Some(day) = day else {
            i += 1;
            continue;
        };
        let before = all[..runs[i].1].to_ascii_uppercase();
        // "PXL_20261220_201503123" has thousandths too.
        let utc = before.ends_with("GMT") || before.ends_with("PXL_");
        let exact = runs.get(next).filter(|r| utc && matches!(r.0.len(), 6 | 9) && r.1 == end(next - 1) + 1).and_then(|r| clock(&r.0[..6]));
        if let Some(time) = exact {
            return Some(Written { at: day.and_time(time), utc });
        }
        let time = if text.len() == 14 {
            clock(&text[8..])
        } else {
            let after = &all[end(next - 1)..];
            written_time([" um", " at"].iter().find_map(|word| after.strip_prefix(word)).unwrap_or(after))
        };
        return Some(Written { at: day.and_time(time.unwrap_or_default()), utc: false });
    }
    None
}

fn believable(day: &NaiveDate) -> bool {
    (1990..2100).contains(&day.year())
}

/// A date with the year at the end, and the sign between its parts. `Some((None, _))` means
/// that it can't be told which day it is. With dots the day comes first, as in German.
/// Otherwise the month may too, so only one of the two may be possible.
fn year_last(all: &str, runs: &[(&str, usize)]) -> Option<(Option<NaiveDate>, char)> {
    let &[(a, _), (b, from), (year, at)] = runs else { return None };
    let between = |end: usize, start: usize| {
        let gap = &all[end..start];
        // "20. 12. 2026"
        let sign = gap.strip_suffix(' ').filter(|s| *s == ".").unwrap_or(gap);
        matches!(sign, "." | "-" | "_" | "/").then(|| sign.chars().next()).flatten()
    };
    let sign = between(runs[0].1 + a.len(), from)?;
    if between(from + b.len(), at)? != sign || a.len() > 2 || b.len() > 2 {
        return None;
    }
    let this_year = Local::now().year();
    let y: i32 = year.parse().ok()?;
    let y = match year.len() {
        4 => y,
        // Two digits could be anything, a time or a version. Only "20.12.26" from the last
        // years is a date.
        2 if sign == '.' && a.len() == 2 && b.len() == 2 && (this_year - 10..=this_year).contains(&(2000 + y)) => 2000 + y,
        _ => return None,
    };
    let (a, b) = (a.parse().ok()?, b.parse().ok()?);
    let of = |month, day| NaiveDate::from_ymd_opt(y, month, day).filter(believable);
    match (of(b, a), of(a, b)) {
        (Some(day), Some(other)) if day != other && sign != '.' => Some((None, sign)),
        (None, None) => None,
        (day, other) => Some((day.or(other), sign)),
    }
}

#[test]
fn reads_dates_the_way_recorders_write_them() {
    let at = |s: &str| written_date(s).map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string());
    assert_eq!(at("2026-12-20 20-15-03").as_deref(), Some("2026-12-20 20:15:03"));
    assert_eq!(at("Replay 2026-12-20_20-15-03").as_deref(), Some("2026-12-20 20:15:03"));
    assert_eq!(at("Panel 20261220_201503").as_deref(), Some("2026-12-20 20:15:03"));
    assert_eq!(at("vs Team 2026.12.20").as_deref(), Some("2026-12-20 00:00:00"));
    assert_eq!(at("20261220201503").as_deref(), Some("2026-12-20 20:15:03"));
    assert_eq!(at("2026-13-45, season 2026"), None);
    assert_eq!(at("game 3 of 5"), None);
}

#[test]
fn reads_dates_with_the_year_last() {
    let at = |s: &str| written_date(s).map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default();
    for (name, wanted) in [
        ("Panel 20.12.2026 10-11-12", "2026-12-20 10:11:12"), ("20.12.2026_09.05.00", "2026-12-20 09:05:00"), ("20-12-2026 10-11", "2026-12-20 10:11:00"),
        ("Training 20.12.26", "2026-12-20 00:00:00"), ("20.12.26 20-15", "2026-12-20 20:15:00"), ("20.12.26_201503", "2026-12-20 20:15:03"), ("20_12_2026_20_15", "2026-12-20 20:15:00"),
        ("20.12.2026 um 20.15 Uhr", "2026-12-20 20:15:00"), ("20. 12. 2026", "2026-12-20 00:00:00"), ("5.6.2026", "2026-06-05 00:00:00"), ("05.06.2026 18-30", "2026-06-05 18:30:00"),
        // The month comes first only where nothing else fits.
        ("12-20-2026 20-15", "2026-12-20 20:15:00"), ("12.20.2026", "2026-12-20 00:00:00"), ("06-06-2026", "2026-06-06 00:00:00"),
        // Two days fit, so this says nothing, and neither do the numbers in it.
        ("05-06-2026 10-11-12", ""), ("5/6/2026", ""), ("05-06-2026, made 2026-06-07", "2026-06-07 00:00:00"),
        // Something else.
        ("31.02.2026", ""), ("version 1.2.26", ""), ("20-12-26", ""), ("20.15.03", ""), ("10.11.99", ""), ("map 3 12 2026", ""),
        // As before.
        ("clip_3_12_2026-12-20", "2026-12-20 00:00:00"), ("Round 3 2026-12-20 20-15", "2026-12-20 20:15:00"), ("3 12 2026-12-20", "2026-12-20 00:00:00"),
    ] {
        assert_eq!(at(name), wanted, "{name}");
    }
    let modified = DateTime::parse_from_rfc3339("2026-06-07T09:00:00+02:00").unwrap();
    assert_eq!(from_parts(None, "05-06-2026", Some(modified)).unwrap().from, RecordedFrom::FileModified);
}

#[test]
fn a_time_in_a_name_is_told_from_everything_else() {
    let at = |s: &str| written_date(&format!("Clip 2026-12-20{s}")).unwrap().format("%H:%M:%S").to_string();
    for (name, time) in [
        (" 08-15-03 PM", "20:15:03"), ("_08-15-03_pm", "20:15:03"), (" 8-15 PM", "20:15:00"), (" 8.15.03 p.m.", "20:15:03"), (" 12-05-00 AM", "00:05:00"),
        (" 12-05-00 PM", "12:05:00"), (" 081503PM", "20:15:03"), (" 0815 pm", "20:15:00"), (" 8pm", "20:00:00"), (" 20-15 PM", "20:15:00"),
        (" 10-30 am Sonntag", "10:30:00"), (" 12-30 am Sonntag", "12:30:00"), (" 12-30 AM panel", "00:30:00"), (" 20-15 amber", "20:15:00"),
        (" 20h15m03s", "20:15:03"), ("T20:15:03Z", "20:15:03"), (" 2015", "20:15:00"), (" 20-15-03 1440p60", "20:15:03"), (" 20-15 60fps", "20:15:00"), (" 20-15 30 fps", "20:15:00"),
        (" 1440p60", "00:00:00"), (" 1440p", "00:00:00"), (" 1440 60fps", "00:00:00"), (" 1920x1080", "00:00:00"), (" 1600x900", "00:00:00"), (" 2160p", "00:00:00"),
        (" 1200P", "00:00:00"), (" 10 30fps", "00:00:00"), (" 24fps", "00:00:00"), (" 8", "00:00:00"), (" 1920 x 1080", "00:00:00"), ("", "00:00:00"),
        (" äöü 2015", "00:00:00"), (" (2)", "00:00:00"),
    ] {
        assert_eq!(at(name), time, "{name}");
    }
}

#[test]
fn the_date_says_where_it_came_from() {
    let clock = |r: &Recorded| r.at.naive_local().to_string();
    let modified = DateTime::parse_from_rfc3339("2026-12-22T09:00:00+01:00").unwrap();
    let all = from_parts(Some("2026-12-20T19:15:03.000000Z"), "2026-12-19 10-00-00", Some(modified)).unwrap();
    assert_eq!(all.from, RecordedFrom::Container);
    assert_eq!(all.at, DateTime::parse_from_rfc3339("2026-12-20T19:15:03Z").unwrap());
    for unset in [None, Some("1970-01-01T00:00:00Z"), Some("1904-01-01T00:00:00Z"), Some("soon")] {
        let named = from_parts(unset, "2026-12-19 10-00-00", Some(modified)).unwrap();
        assert_eq!((named.from, clock(&named).as_str()), (RecordedFrom::FileName, "2026-12-19 10:00:00"));
    }
    let dated = from_parts(None, "panel", Some(modified)).unwrap();
    assert_eq!((dated.from, dated.at), (RecordedFrom::FileModified, modified));
    assert_eq!(from_parts(None, "panel", None), None);
}

#[test]
fn a_date_in_the_future_is_not_believed() {
    let modified = DateTime::parse_from_rfc3339("2026-12-22T09:00:00+01:00").unwrap();
    let wrong = Some("2089-01-01T00:00:00Z");
    let named = from_parts(wrong, "2026-12-20 20-15-03", Some(modified)).unwrap();
    assert_eq!((named.from, named.at.naive_local().to_string().as_str()), (RecordedFrom::FileName, "2026-12-20 20:15:03"));
    assert_eq!(from_parts(wrong, "panel", Some(modified)).unwrap().from, RecordedFrom::FileModified);
    assert_eq!(from_parts(None, "panel", Some(modified + chrono::Duration::days(23_000))), None);
    // Some recorders write their own clock's time as if it were UTC.
    let ahead = (Local::now() + chrono::Duration::hours(13)).to_rfc3339();
    assert_eq!(from_parts(Some(&ahead), "panel", Some(modified)).unwrap().from, RecordedFrom::Container);
}

#[test]
fn a_downloaded_file_has_no_modified_date() {
    let downloads = crate::spec::spec().url_import_dir();
    std::fs::create_dir_all(&downloads).unwrap();
    let dir = tempfile::tempdir_in(&downloads).unwrap();
    let file = dir.path().join("clip.bin");
    std::fs::write(&file, "not media").unwrap();
    let found = of_recording(&file, "");
    assert_eq!(found, None);
    let elsewhere = tempfile::Builder::new().prefix("clip").tempfile().unwrap();
    assert_eq!(of_recording(elsewhere.path(), "").unwrap().from, RecordedFrom::FileModified);
}

/// Third test round: names as WhatsApp and macOS write them.
#[test]
fn a_time_behind_at_is_read() {
    let at = |s: &str| written_date(s).map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default();
    for name in ["WhatsApp Audio 2026-12-20 at 20.15.03", "WhatsApp Ptt 2026-12-20 at 8.15.03 PM", "Screen Recording 2026-12-20 at 20.15.03", "Screen Recording 2026-12-20 at 8.15.03 PM"] {
        assert_eq!(at(name), "2026-12-20 20:15:03", "{name}");
    }
    for (name, wanted) in [
        ("Screen Recording 2026-12-20 at 8.15.03\u{202f}PM", "2026-12-20 20:15:03"), ("WhatsApp Audio 2026-12-20 at 12.05.00 AM (2)", "2026-12-20 00:05:00"),
        ("Bildschirmaufnahme 2026-12-20 um 20.15.03", "2026-12-20 20:15:03"), ("2026-12-20 at home", "2026-12-20 00:00:00"), ("2026-12-20 attempt 2015", "2026-12-20 00:00:00"),
        ("AUD-20261220-WA0012", "2026-12-20 00:00:00"), ("PTT-20261220-WA2015", "2026-12-20 00:00:00"),
    ] {
        assert_eq!(at(name), wanted, "{name}");
    }
}

/// Google's phones and Zoom write what the clock in Greenwich shows.
#[test]
fn names_in_greenwich_time_become_local_time() {
    let moment = DateTime::parse_from_rfc3339("2026-12-20T20:15:03Z").unwrap();
    for name in ["PXL_20261220_201503123", "PXL_20261220_201503123.TS", "PXL_20261220_201503123~2", "GMT20261220-201503_Recording_1920x1080", "GMT20261220-201503"] {
        let found = from_parts(None, name, None).unwrap();
        assert_eq!((found.at, found.from), (moment, RecordedFrom::FileName), "{name}");
        assert_eq!(written_date(name), Some(moment.with_timezone(&Local).naive_local()), "{name}");
    }
    // Others write their own clock's time.
    for name in ["VID_20261220_201503", "20261220_201503", "PXL 2026-12-20 20-15-03"] {
        assert_eq!(from_parts(None, name, None).unwrap().at.naive_local().to_string(), "2026-12-20 20:15:03", "{name}");
    }
    // The hour that comes twice in autumn is no problem.
    let twice = "PXL_20261025_010203000";
    assert_eq!(from_parts(None, twice, None).unwrap().at, DateTime::parse_from_rfc3339("2026-10-25T01:02:03Z").unwrap());
}
