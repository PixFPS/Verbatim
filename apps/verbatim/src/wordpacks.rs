//! The word pack files in Verbatim's data folder, which all apps built on this crate use. Each
//! pack is one JSON file, so packs can be made in any editor and shared.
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
    let dir = crate::spec::spec().word_packs_dir();
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn read(path: &Path) -> Result<WordPack> {
    WordPack::from_json(&text_of(path)?)
}

/// The text of a pack. Notepad and PowerShell can also save it as UTF-16, with a mark at its start.
fn text_of(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("Could not read {}", path.display()))?;
    let utf_16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes.chunks_exact(2).map(|b| unit([b[0], b[1]])).collect();
        String::from_utf16(&units).ok().filter(|_| bytes.len().is_multiple_of(2))
    };
    let text = match bytes.as_slice() {
        [0xFF, 0xFE, rest @ ..] => utf_16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf_16(rest, u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] | rest => String::from_utf8(rest.to_vec()).ok(),
    };
    // Every other character of UTF-16 without its mark is a zero.
    text.filter(|text| !text.contains('\0')).context("The file is not stored as UTF-8 text. Save it again as UTF-8, for example with Notepad")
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

/// Copies a pack into the data folder. An older version of it, which has the same file name
/// and pack name, goes to the Recycle Bin. Returns the pack's id and name.
pub fn import(src: &Path) -> Result<(String, String)> {
    import_into(&packs_dir(), src)
}

fn import_into(dir: &Path, src: &Path) -> Result<(String, String)> {
    let raw = text_of(src)?;
    let pack = WordPack::from_json(&raw)?;
    let stem = crate::worker::file_stem_for(src.file_stem().and_then(|s| s.to_str()).unwrap_or(&pack.name));
    // Different file names can become the same one here, so the pack's own name decides.
    let other_pack = |path: &Path| read(path).is_ok_and(|p| p.name.trim() != pack.name.trim());
    let (id, dest) = (1..)
        .map(|n| if n == 1 { stem.clone() } else { format!("{stem}_{n}") })
        .map(|id| { let dest = dir.join(format!("{id}.json")); (id, dest) })
        .find(|(_, dest)| !dest.exists() || same_file::is_same_file(src, dest).unwrap_or(false) || !other_pack(dest))
        .unwrap();
    if dest.exists() && same_file::is_same_file(src, &dest)? {
        return Ok((id, pack.name));
    }
    // The old one only goes once the new one is on the drive.
    let part = dir.join(format!("{id}.json.part"));
    let stored = std::fs::write(&part, raw).map_err(Into::into).and_then(|()| {
        if dest.exists() {
            crate::project::move_to_recycle_bin(&dest)?;
        }
        Ok(std::fs::rename(&part, &dest)?)
    });
    if stored.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    stored.map(|()| (id, pack.name))
}

/// Both of these are stored as `my_pack`.
#[test]
fn a_different_pack_with_the_same_short_name_is_kept() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let packs = dir.path().join("packs");
    std::fs::create_dir_all(&packs)?;
    let import = |file: &str, name: &str| {
        let src = dir.path().join(file);
        std::fs::write(&src, EXAMPLE.replace("Example Pack", name))?;
        import_into(&packs, &src)
    };
    assert_eq!(import("my pack.json", "One")?.0, "my_pack");
    assert_eq!(import("my_pack.json", "Two")?.0, "my_pack_2");
    assert_eq!(import("my-pack.json", "Three").map(|p| p.0)?, "my-pack");
    let names: Vec<_> = list_in(&packs).iter().map(|p| p.name().to_string()).collect();
    assert_eq!(names, ["One", "Three", "Two"]);
    // The same one again goes where it was.
    assert_eq!(import_into(&packs, &packs.join("my_pack_2.json"))?.0, "my_pack_2");
    assert_eq!(list_in(&packs).len(), 3);
    Ok(())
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

    // Another pack whose file name is stored the same way doesn't replace it.
    let other = dir.path().join("my.pack.json");
    std::fs::write(&other, EXAMPLE.replace("Example Pack", "Other Pack"))?;
    assert_eq!(import_into(&packs, &other)?, ("my_pack_2".to_string(), "Other Pack".to_string()));
    assert_eq!(read(&packs.join("my_pack.json"))?.name, "Example Pack");
    std::fs::remove_file(packs.join("my_pack_2.json"))?;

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

/// `>` in Windows PowerShell and "Unicode" in Notepad save as UTF-16. The reason shown has to be one
/// that somebody who isn't a programmer can use.
#[test]
fn a_pack_saved_as_utf_16_is_read_or_refused_in_plain_words() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("pack.json");
    let bytes: Vec<u8> = format!("\u{FEFF}{EXAMPLE}").encode_utf16().flat_map(u16::to_le_bytes).collect();
    std::fs::write(&src, bytes).unwrap();
    if let Err(e) = import_into(dir.path(), &src) {
        let shown = format!("{e:#}");
        assert!(!shown.contains("stream did not contain"), "the app shows: {shown}");
    }
}

#[test]
fn a_pack_is_stored_as_utf_8_or_refused() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("pack.json");
    let utf_16 = |text: &str, bytes: fn(u16) -> [u8; 2]| text.encode_utf16().flat_map(bytes).collect::<Vec<u8>>();
    let marked = format!("\u{FEFF}{EXAMPLE}");
    for bytes in [utf_16(&marked, u16::to_le_bytes), utf_16(&marked, u16::to_be_bytes), marked.clone().into_bytes()] {
        std::fs::write(&src, bytes).unwrap();
        let packs = tempfile::tempdir().unwrap();
        let (id, name) = import_into(packs.path(), &src).unwrap();
        assert_eq!(name, "Example Pack");
        assert_eq!(std::fs::read_to_string(packs.path().join(format!("{id}.json"))).unwrap(), EXAMPLE);
    }
    let mut cut_off = utf_16(&marked, u16::to_le_bytes);
    cut_off.pop();
    for bytes in [utf_16(EXAMPLE, u16::to_le_bytes), utf_16(EXAMPLE, u16::to_be_bytes), b"{\"name\": \"Caf\xE9\"}".to_vec(), cut_off] {
        std::fs::write(&src, bytes).unwrap();
        let error = format!("{:#}", import_into(dir.path(), &src).unwrap_err());
        assert!(error.contains("Save it again as UTF-8"), "{error}");
        // The same words for one that was put into the folder by hand.
        assert!(list_in(dir.path())[0].pack.as_ref().unwrap_err().contains("Save it again as UTF-8"));
    }
}
