//! The model catalog and downloads come from the shared core. The app's spec
//! decides where its data lives.
pub use speech_core::models::*;

use crate::spec::spec;
use std::path::PathBuf;

/// The folder named by the spec's `data_dir_env` (`VERBATIM_DATA_DIR` for Verbatim):
/// settings, queue, projects, models and logs of a side-by-side test build, so it never
/// touches the everyday one.
pub fn data_dir_override() -> Option<PathBuf> {
    spec().data_dir_override()
}

pub fn app_data_dir() -> PathBuf {
    let dir = spec().data_dir();
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn projects_dir() -> PathBuf {
    let dir = app_data_dir().join("projects");
    let _ = std::fs::create_dir_all(&dir);
    dir
}
