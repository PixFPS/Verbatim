//! The word pack files in Verbatim's data folder. Each pack is one JSON file, so
//! packs can be made in any editor and shared.
use crate::models::app_data_dir;
use anyhow::{Context, Result};
use speech_core::wordpacks::{Vocabulary, WordPack};
use std::path::{Path, PathBuf};

/// A small pack showing every field, for writing one elsewhere.
pub const EXAMPLE: &str = r#"{
  "name": "Example Pack",
  "description": "Names from our book club",
  "words": [
    {
      "word": "Priya",
      "sounds_like": ["pree-yuh"],
      "heard_as": ["Pria"],
      "maybe": ["prayer"],
      "near": ["book", "ask _", "_ said"],
      "context": "Runs the book club"
    },
    {
      "word": "Kitchen Table Radio",
      "heard_as": ["kitchen cable radio"],
      "context": "The podcast we record"
    }
  ]
}
"#;

#[derive(Debug, Clone)]
pub struct PackFile {
    /// The file name without `.json`, which settings and jobs refer to.
    pub id: String,
    pub path: PathBuf,
    pub pack: Result<WordPack, String>,
}

impl PackFile {
    pub fn name(&self) -> &str {
        self.pack.as_ref().map_or(&self.id, |p| &p.name)
    }
}

pub fn packs_dir() -> PathBuf {
    let dir = app_data_dir().join("wordpacks");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn read(path: &Path) -> Result<WordPack> {
    WordPack::from_json(&std::fs::read_to_string(path)?)
}

/// Every pack file, unreadable ones included, sorted by name.
pub fn list() -> Vec<PackFile> {
    list_in(&packs_dir())
}

fn list_in(dir: &Path) -> Vec<PackFile> {
    let mut packs: Vec<PackFile> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")))
        .filter_map(|path| {
            let id = path.file_stem()?.to_str()?.to_string();
            let pack = read(&path).map_err(|e| format!("{e:#}"));
            Some(PackFile { id, path, pack })
        })
        .collect();
    packs.sort_by_key(|p| p.name().to_lowercase());
    packs
}

/// Combines the chosen packs. A missing or broken pack is reported, not fatal:
/// the transcript is still worth having.
pub fn load_vocabulary(ids: &[String]) -> (Vocabulary, Vec<String>) {
    load_from(&packs_dir(), ids)
}

fn load_from(dir: &Path, ids: &[String]) -> (Vocabulary, Vec<String>) {
    let (mut packs, mut problems) = (Vec::new(), Vec::new());
    for id in ids {
        let path = dir.join(format!("{id}.json"));
        if !path.is_file() {
            problems.push(format!("{id}: not found"));
            continue;
        }
        match read(&path) {
            Ok(pack) => packs.push(pack),
            Err(e) => problems.push(format!("{id}: {e:#}")),
        }
    }
    (Vocabulary::new(&packs), problems)
}

/// Copies a pack into the data folder. A pack with the same file name is an older
/// version of it and goes to the Recycle Bin. Returns the pack's id and name.
pub fn import(src: &Path) -> Result<(String, String)> {
    import_into(&packs_dir(), src)
}

fn import_into(dir: &Path, src: &Path) -> Result<(String, String)> {
    let raw = std::fs::read_to_string(src).with_context(|| format!("Could not read {}", src.display()))?;
    let pack = WordPack::from_json(&raw)?;
    let id = crate::worker::file_stem_for(src.file_stem().and_then(|s| s.to_str()).unwrap_or(&pack.name));
    let dest = dir.join(format!("{id}.json"));
    if dest.exists() {
        if same_file::is_same_file(src, &dest)? {
            return Ok((id, pack.name));
        }
        crate::project::move_to_recycle_bin(&dest)?;
    }
    std::fs::write(&dest, raw)?;
    Ok((id, pack.name))
}

#[test]
fn the_example_is_a_valid_pack() {
    assert_eq!(WordPack::from_json(EXAMPLE).unwrap().words.len(), 2);
}

#[test]
fn packs_are_imported_listed_and_combined() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (packs, elsewhere) = (dir.path().join("packs"), dir.path().join("my pack.json"));
    std::fs::create_dir_all(&packs)?;
    std::fs::write(&elsewhere, EXAMPLE)?;
    let (id, name) = import_into(&packs, &elsewhere)?;
    assert_eq!((id.as_str(), name.as_str()), ("my_pack", "Example Pack"));
    // Picking the stored copy itself must not delete it.
    import_into(&packs, &packs.join("my_pack.json"))?;

    std::fs::write(packs.join("broken.json"), "{")?;
    std::fs::write(&elsewhere, "{")?;
    assert!(import_into(&packs, &elsewhere).is_err());
    let listed = list_in(&packs);
    assert_eq!(listed.iter().map(|p| p.pack.is_ok()).collect::<Vec<_>>(), [false, true]);

    let (vocabulary, problems) = load_from(&packs, &["my_pack".into(), "broken".into(), "gone".into()]);
    assert!(!vocabulary.is_empty());
    assert_eq!(problems.len(), 2, "{problems:?}");
    Ok(())
}
