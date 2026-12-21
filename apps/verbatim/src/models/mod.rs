//! The model catalog and downloads come from the shared core. Verbatim decides
//! where its data lives.
pub use speech_core::models::*;

use directories::ProjectDirs;
use std::path::PathBuf;

pub fn app_data_dir() -> PathBuf {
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
