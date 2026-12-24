//! No test may put anything in the Recycle Bin of the PC it runs on. Only `verbatim::run`, which
//! is the app itself, gets that bin.
use std::path::{Path, PathBuf};
use verbatim::recycle;

/// One test function, because a stand-in stays for the rest of the process.
#[test]
fn only_the_app_reaches_the_real_bin() {
    let dir = tempfile::tempdir().unwrap();
    let (file, other) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
    for f in [&file, &other] {
        std::fs::write(f, "x").unwrap();
    }
    assert!(recycle::recycle(&[file.clone()]).is_err());
    assert!(file.exists() && recycle::taken(&file).is_none());
    recycle::stand_in();
    recycle::recycle(&[file.clone(), other.clone()]).unwrap();
    assert!(!file.exists() && !other.exists());
    assert_eq!(recycle::taken(&file).unwrap(), ["a.txt"]);
    assert_eq!(recycle::taken(&other).unwrap(), ["b.txt"]);

    let mut files = Vec::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    ["src", "tests"].iter().for_each(|d| sources(&root.join(d), &mut files));
    assert!(files.len() > 50);
    // Written in two parts, so that this file doesn't find itself.
    for (word, allowed) in [
        (concat!("use_windows", "_bin"), &["src/lib.rs", "src/recycle.rs"][..]),
        (concat!("IFile", "Operation"), &["src/recycle.rs"]),
        (concat!("SHFile", "Operation"), &[]),
        // A recording that was deleted is recognized by its path. One ignored test uses the bin.
        (concat!("Recycle", ".Bin"), &["src/recycle.rs", "src/worker/recording.rs"]),
        (concat!("verbatim::", "run("), &["src/main.rs", "src/spec.rs"]),
    ] {
        let found: Vec<_> = files.iter().filter(|f| std::fs::read_to_string(f).unwrap().contains(word))
            .map(|f| f.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")).collect();
        assert!(found.iter().all(|f| allowed.contains(&f.as_str())), "{word}: {found:?}");
        assert_eq!(found.len(), allowed.len(), "{word}: {found:?}");
    }
}

fn sources(dir: &Path, files: &mut Vec<PathBuf>) {
    for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
        if path.is_dir() {
            sources(&path, files);
        } else if path.extension().is_some_and(|e| e == "rs") {
            files.push(path);
        }
    }
}
