//! An app where people can correct the date of a recording, for the tests.
use super::*;
use crate::own_file;
use chrono::{DateTime, FixedOffset};

pub const DATES: CorrectedDates = CorrectedDates { suffix: ".app-date.json", read: |file| own_file::look(file).known().ok().flatten() };

pub fn open(data_dir: &Path) -> Result<Index> {
    Index::open_with(data_dir, Some(DATES))
}
pub fn correction_file(project: &Path) -> PathBuf {
    DATES.file(project)
}
pub fn correct(project: &Path, at: Option<DateTime<FixedOffset>>) -> Result<()> {
    let file = correction_file(project);
    match at {
        Some(at) => own_file::save(&file, &at),
        None if file.exists() => Ok(fs::remove_file(file)?),
        None => Ok(()),
    }
}
/// `2026-12-20 20:15` on this PC's clock.
pub fn typed(text: &str) -> Option<DateTime<FixedOffset>> {
    recorded::local(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").ok()?)
}
