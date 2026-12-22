//! The model catalog and downloads come from the shared core. Verbatim decides
//! where its data lives.
pub use speech_core::models::*;

use directories::ProjectDirs;
use std::path::PathBuf;

/// Points a copy of Verbatim at its own data folder (settings, queue, projects,
/// models, logs), so a side-by-side test build never touches the everyday one.
pub const DATA_DIR_ENV: &str = "VERBATIM_DATA_DIR";

pub fn data_dir_override() -> Option<PathBuf> {
    std::env::var_os(DATA_DIR_ENV)
        .filter(|v| !v.is_empty())
        .map(|v| std::path::absolute(PathBuf::from(&v)).unwrap_or_else(|_| v.into()))
}

pub fn app_data_dir() -> PathBuf {
    if let Some(dir) = data_dir_override() {
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    if let Some(proj) = ProjectDirs::from("io", "verbatim", "Verbatim") {
        let dir = proj.data_local_dir().to_path_buf();
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    let fallback = PathBuf::from(".verbatim_data");
    let _ = std::fs::create_dir_all(&fallback);
    fallback
}

pub fn projects_dir() -> PathBuf {
    let dir = app_data_dir().join("projects");
    let _ = std::fs::create_dir_all(&dir);
    dir
}
