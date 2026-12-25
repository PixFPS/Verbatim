//! Rules about the source that no compiler knows. Tests read it and list what breaks them.
use std::path::Path;

/// The source below a folder without its tests: name of the file, number of the line, line.
/// Test files are those with `test`, `found` or `look` in their name, or in such a folder.
fn source(folder: &Path) -> Vec<(String, usize, String)> {
    source_but(folder, &[])
}

fn source_but(folder: &Path, apart: &[&str]) -> Vec<(String, usize, String)> {
    let mut lines = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
        if ["test", "found", "look"].iter().any(|t| name.contains(t)) || name == "stage.rs" || name == "rules.rs" || apart.contains(&name.as_str()) {
            continue;
        }
        if path.is_dir() {
            lines.extend(source_but(&path, apart));
        } else if name.ends_with(".rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            // How far a test is indented, while the lines are those of one.
            let mut test: Option<usize> = None;
            for (i, line) in text.lines().enumerate() {
                let code = line.trim();
                let indent = line.len() - line.trim_start().len();
                if test.is_none() && ["#[test]", "#[cfg(test)]"].contains(&code) {
                    test = Some(indent);
                } else if let Some(from) = test {
                    // It ends with its bracket, or is a single line.
                    if indent == from && (code == "}" || code.ends_with([';', ',']) || (code.contains('{') && code.ends_with('}'))) {
                        test = None;
                    }
                } else if !code.starts_with("//") {
                    lines.push((name.clone(), i + 1, code.to_owned()));
                }
            }
        }
    }
    lines
}

/// Texts with a number and a word that is only right for some numbers, like `{n} lines`.
/// `components::count` writes them.
#[doc(hidden)]
pub fn numbers_with_a_fixed_word(folder: &Path) -> Vec<String> {
    // Words that end like a plural, and texts where no number stands before the word.
    const FINE: [&str; 16] = ["closes", "is", "was", "has", "this", "runs", "starts", "seems", "says", "restarts", "stays", "belongs", "needs", "identifies", "ends", "analysis"];
    let wrong = |line: &str| {
        line.match_indices("} ").any(|(at, _)| {
            let mut words = line[at + 2..].split(' ').map(|w| w.trim_end_matches(|c: char| !c.is_alphanumeric()));
            // Also after one more word: `{n} new recordings`.
            let (first, second) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
            // A constant is always the same number.
            let number = line[..at].rsplit('{').next().unwrap_or("");
            let fixed = !number.is_empty() && number.chars().all(|c| c.is_ascii_uppercase() || c == '_');
            let word = if ["new", "other", "more", "different", "short", "selected"].contains(&first) { second } else { first };
            let word = word.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
            !fixed && word.len() > 2 && word.ends_with('s') && !word.ends_with("ss") && word.chars().all(|c| c.is_ascii_lowercase()) && !FINE.contains(&word)
        })
    };
    let said = |line: &str| line.contains('"') && !["println!", "tracing::", "panic!"].iter().any(|log| line.contains(log));
    source(folder).into_iter().filter(|(_, _, line)| said(line) && wrong(line)).map(|(name, i, line)| format!("{name}:{i}: {line}")).collect()
}

/// Lines below a folder that ask a disk, a program or the network for something, which can take
/// seconds, and so must not run on the window's thread. Not those that begin like one of `fine`,
/// written as `file.rs: start of the line`. Those of `fine` that fit no line are in the result too.
/// `also` are more calls that can take long, `apart` files and folders with a check of their own.
#[doc(hidden)]
pub fn waits_on_the_windows_thread(folder: &Path, also: &[&str], apart: &[&str], fine: &[(&str, &[&str])]) -> Vec<String> {
    let slow = [
        "fs::", "File::", ".exists()", ".is_file()", ".is_dir()", ".metadata()", ".canonicalize()", ".read_dir()", "program::", "find_ffmpeg(", "probe", "recycle::", "read_project(",
        "save_project(", "open_folder(", "same_file(", "resolve_audio_path(", "http::", "find_unfinished(", "list_input_devices", ".wait()", ".join()", ".recv()", "sleep(",
    ];
    let mut used = std::collections::BTreeSet::new();
    let mut found = Vec::new();
    for (name, i, line) in source_but(folder, apart) {
        if slow.iter().chain(also).any(|s| line.contains(s)) && !line.starts_with("use ") {
            match fine.iter().flat_map(|(_, lines)| *lines).find(|fine| format!("{name}: {line}").starts_with(**fine)) {
                Some(fine) => { used.insert(*fine); }
                None => found.push(format!("{name}:{i}: {line}")),
            }
        }
    }
    let gone = fine.iter().flat_map(|(_, lines)| *lines).filter(|&fine| !used.contains(fine));
    found.extend(gone.map(|fine| format!("gone, so it is no exception any more: {fine}")));
    found
}

/// Places in the files of a repository that name something in the root of a drive, tests and
/// scripts included. Whoever builds or tests this wants nothing there. A test names its files
/// with `stage::example`. In Rust only a text that begins with such a path counts.
#[doc(hidden)]
pub fn paths_in_a_drives_root(repository: &Path, fine: &[&str]) -> Vec<String> {
    const THERE_ANYWAY: [&str; 5] = ["Windows", "Users", "Program Files", "Program Files (x86)", "VulkanSDK"];
    fn look(folder: &Path, top: bool, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
            if path.is_dir() {
                // What Git ignores or keeps for itself.
                if !["target", "dist", ".git"].contains(&name.as_str()) && !(top && ["models", "projects", "data"].contains(&name.as_str())) {
                    look(&path, false, found);
                }
                continue;
            }
            let rust = name.ends_with(".rs");
            if !rust && ![".ps1", ".yml", ".iss", ".cmake", ".toml", ".md"].iter().any(|end| name.ends_with(end)) {
                continue;
            }
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                let there = line.match_indices(':').any(|(at, _)| {
                    let mut before = line[..at].chars().rev();
                    let drive = before.next().is_some_and(|c| c.is_ascii_alphabetic());
                    let begins = before.next().is_none_or(|c| if rust { c == '"' } else { !c.is_alphanumeric() });
                    let after = &line[at + 1..];
                    let rest = after.trim_start_matches(['\\', '/']);
                    let known = THERE_ANYWAY.iter().any(|known| rest.strip_prefix(known).is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric())));
                    drive && begins && rest.len() < after.len() && !after.starts_with("//") && rest.starts_with(|c: char| c.is_alphanumeric() || "{_$".contains(c)) && !known
                });
                if there {
                    found.push(format!("{name}: {}", line.trim()));
                }
            }
        }
    }
    let mut found = Vec::new();
    look(repository, true, &mut found);
    let gone: Vec<_> = fine.iter().filter(|fine| !found.iter().any(|line| line.starts_with(**fine))).map(|fine| format!("gone, so it is no exception any more: {fine}")).collect();
    found.retain(|line| !fine.iter().any(|fine| line.starts_with(fine)));
    found.extend(gone);
    found
}

/// Where the engine's source is: beside the apps in a shared workspace, or where Cargo keeps the
/// pinned commit.
#[cfg(test)]
pub(crate) fn engine_source() -> &'static Path {
    static FOUND: std::sync::LazyLock<std::path::PathBuf> = std::sync::LazyLock::new(|| {
        let mut cargo = speech_core::program::command(Path::new(env!("CARGO")), "").unwrap();
        cargo.args(["metadata", "--offline", "--locked", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-msvc"]);
        cargo.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")));
        let said = speech_core::program::output(&mut cargo).unwrap();
        assert!(said.status.success(), "{}", String::from_utf8_lossy(&said.stderr));
        let all: serde_json::Value = serde_json::from_slice(&said.stdout).unwrap();
        let engine = all["packages"].as_array().unwrap().iter().find(|p| p["name"] == "speech-core").unwrap();
        Path::new(engine["manifest_path"].as_str().unwrap()).with_file_name("src")
    });
    &FOUND
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
    }

    /// "1 lines" was in seven places.
    #[test]
    fn a_number_never_stands_before_a_word_that_is_wrong_for_one() {
        // Those with no number in front.
        let fine = ["{app} projects", "{} stops recognizing", "{} deletes the voiceprint", "a {} voices file", "{other} files need", "{} counts the speakers itself", "Only {name} moves", "{} tries again after", "{} kbps", "[TIMING]", "did not answer within {} seconds", "did nothing for {} seconds"];
        let mut found = numbers_with_a_fixed_word(&src());
        found.extend(numbers_with_a_fixed_word(engine_source()));
        found.retain(|line| !fine.iter().any(|f| line.contains(f)));
        assert_eq!(found, [""; 0], "use components::count");
    }

    /// The release script built in a folder in the root of C:, and window tests saved there.
    #[test]
    fn nothing_is_put_in_the_root_of_a_drive() {
        // Only read as text: no file has these names.
        let fine = [
            "lib.rs: let args = [\"--tab=review\"", "lib.rs: assert_eq!(launch_paths(args", "lib.rs: std::fs::write(&file, \"C:\\\\", "lib.rs: Ok(mut f) => { f.write_all(format!(",
            "file.rs: \"words\":[{", "spec.rs: let a = VERBATIM.mutex_name_for", "spec.rs: let b = VERBATIM.mutex_name_for", "spec.rs: assert_eq!(a, VERBATIM.mutex_name_for",
            "mod.rs: let old = fs::read_to_string(&path).unwrap().replace(", "mod.rs: assert_eq!(loaded.audio_sources[\"audio\"]", "settings_tests.rs: s.folder_watch.input_dir =",
            "settings_tests.rs: s.folder_watch.output_dir =", "settings_tests.rs: assert_eq!((s.folder_watch.enabled", "exports.rs: \"]]>\", \"<!--\"",
            "rules.rs: (\"c.rs\", \"let a", "rules.rs: (\"target/d.rs\"", "rules.rs: \"c.rs: let a",
            // On GitHub's own machine, which is thrown away after each build.
            "release.yml: Install-VerifiedTool 'https://github.com/jrsoftware/", "release.yml: ./apps/verbatim/installer/release.ps1 -SkipTests -Compiler ",
        ];
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert_eq!(paths_in_a_drives_root(&repository, &fine), [""; 0], "use a temporary folder, or stage::example in a test");
        assert_eq!(paths_in_a_drives_root(engine_source(), &["errors.rs: for start in"]), [""; 0], "use a temporary folder");
        // What it was written for, and what it lets through.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("target")).unwrap();
        for (name, text) in [
            ("a.ps1", "[string]$TargetDir = 'C:\\build-here',\n$env:SDK = 'C:\\VulkanSDK\\1.4'\n$x = \"$env:TEMP\\a\"\nGet-Item HKCU:\\Software"),
            ("b.yml", "run: tool /DIR=D:\\tool\nurl: https://example.com/a"),
            ("c.rs", "let a = \"C:\\\\Example\\\\a.wav\";\nlet b = r\"D:\\x\";\nlet c = format!(\"C:/{n}\");\nlet d = r\"C:\\Windows\\Fonts\";\nlet e = \"Can't reach C:\\\\Example.\";"),
            ("target/d.rs", "\"C:\\\\built\""),
        ] {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let mut found = paths_in_a_drives_root(dir.path(), &[]);
        found.sort();
        assert_eq!(found, [
            "a.ps1: [string]$TargetDir = 'C:\\build-here',", "b.yml: run: tool /DIR=D:\\tool",
            "c.rs: let a = \"C:\\\\Example\\\\a.wav\";", "c.rs: let b = r\"D:\\x\";", "c.rs: let c = format!(\"C:/{n}\");",
        ]);
    }

    /// The window draws nothing while one of these waits for a drive or a program.
    #[test]
    fn nothing_waits_for_a_disk_a_program_or_the_network_on_the_windows_thread() {
        let also = [
            "is_missing(", "own_file::look", "own_file::glance", "Lock::take(", "insist(", "= read(", "= stamp(", "clean(&", "follow.changed(", "voices::load(", "recv_timeout(",
        ];
        // Each with the lines it is about.
        let fine: [(&str, &[&str]); 9] = [
            ("runs behind the window, in a function that `Later`, `behind` or `write_behind` calls", &[
                "add_audio.rs: let exists = path.exists()", "closing.rs: let bytes = std::fs::metadata(wav)", "deleting.rs: let is_open =", "deleting.rs: let gone =", "deleting.rs: job_id ==",
                "deleting.rs: let last =", "deleting.rs: if path.is_dir()", "deleting.rs: let mut files:", "deleting.rs: files.iter()", "deleting.rs: std::fs::remove_dir(path)",
                "deleting.rs: std::fs::remove_file(path)", "deleting.rs: Some(file) if file.exists()", "dialogs.rs: let ffmpeg = find_ffmpeg", "dialogs.rs: Found {", "dialogs.rs: find_ffmpeg(&ffmpeg)",
                "search_view.rs: let missing =", "search_view.rs: let ordered =", "search_view.rs: match orders.recv_timeout(", "search_view.rs: let mut next = orders.recv()", "search_view.rs: next = orders.recv()", "search_view.rs: let files = tracks.into_iter()",
                "mod.rs: std::fs::create_dir_all(dest_dir)", "mod.rs: let same_name =", "mod.rs: if dest.exists()", "mod.rs: let copied =", "mod.rs: let mut perms =", "mod.rs: std::fs::set_permissions",
                "mod.rs: std::fs::OpenOptions", "mod.rs: std::fs::rename(&part", "mod.rs: let _ = std::fs::remove_file(&part)", "mod.rs: (_, [one]) if !one.exists()", "mod.rs: (0, [one]) if one.is_dir()",
                "mod.rs: let file = file.filter(|p| job_id.is_none()", "mod.rs: folder: paths.first()", "mod.rs: self.delete_files(file, paths, job_id, crate::recycle::recycle", "mod.rs: if !job.recording.as_ref()",
                "mod.rs: let stored = projects.iter()", "mod.rs: let (media, skipped)", "opening.rs: if how == How::AtStart", "opening.rs: Ok(project) => Read::Project", "opening.rs: self.behind(move || same_file",
                "recovery.rs: self.write_behind(move || file.map_or(", "settings_view.rs: move || match find_ffmpeg", "settings_view.rs: Some(found) if speech_core::program::check", "setup.rs: let mut looking = Later::start(",
                "tracks.rs: ", "follow.rs: match fs::metadata(file)", "follow.rs: Err(_) if own_file::is_missing(file)", "follow.rs: let stamp = stamp(&file)", "follow.rs: let same =", "versions.rs: let Ok(meta) =", "versions.rs: if let Ok(file) =", "saving.rs: anyhow::ensure!(project.path", "saving.rs: let _ = std::thread::Builder::new().spawn(move || std::fs::remove_file(kept))", "damaged.rs: (path.is_file()",
            ]),
            ("runs behind the window, in the job that forgets someone or a `Later`", &[
                "forget.rs: match own_file::look::<places::Places>(&note)", "forget.rs: if gone(insist_shortly(", "forget.rs: let listed:", "forget.rs: if !own_file::is_missing(&place)", "forget.rs: if (here ||",
                "forget.rs: match own_file::look::<Names>(project)", "forget.rs: todo.extend(listed", "forget.rs: let _held =", "forget.rs: let was = match own_file::look", "forget.rs: gone(insist_shortly(|| fs::remove_file(&file)))",
                "known_voices.rs: let now = match open.filter(", "known_voices.rs: None => match own_file::glance_project(",
                "places.rs: match fs::read_dir(folder)", "places.rs: Err(_) if own_file::is_missing(folder)", "places.rs: fs::create_dir_all(folder)?", "places.rs: let _held =", "places.rs: let was = match own_file::look",
                "places.rs: now.projects.retain(",
            ]),
            ("the app's own folder in this PC, and only a few small things in it", &[
                "forget.rs: own_file::glance(&data_dir.join(FILE))", "known_voices.rs: if !self.follow.changed(", "known_voices.rs: match own_file::glance(&self.file)", "known_voices.rs: fs::create_dir_all(self.dir())",
                "known_voices.rs: let _held =", "known_voices.rs: let mut next = voices::load(",
                "deleting.rs: let result = RecordingFile::claim", "deleting.rs: Doomed::WordPack(path) => std::fs::remove_file", "dialogs.rs: if !crate::models::resolve_separator()",
                "models_view.rs: if let Ok(meta) = path.metadata()", "recovery.rs: self.samples.is_some()", "recovery.rs: for source in find_unfinished", "recovery.rs: found: find_unfinished",
                "recovery.rs: self.found = find_unfinished", "recovery.rs: if Path::new(job_source).is_file()", "recovery.rs: if let Some(Err(e)) = file.map(RecordingFile::delete)",
                "recovery.rs: RowAction::Recover => match RecordingFile::claim", "recovery.rs: RowAction::Discard => match RecordingFile::claim",
            ]),
            ("once, before there is a window. Later on it runs behind the window", &["mod.rs: crate::safe_file::clean(&data", "recorder_view.rs: let devices = list_input_devices()", "recorder_view.rs: self.looking = Some(Later::start(list_input_devices))"]),
            ("Windows opens the folder in its own time", &["known_voices.rs: if let Err(e) = crate::open_folder", "models_view.rs: let _ = crate::open_folder", "wordpacks_view.rs: if let Err(e) = crate::open_folder"]),
            ("asks or sets something in this process, not on a disk", &["deleting.rs: if crate::recycle::cant_recycle", "mod.rs: speech_core::program::no_error_windows()", "mod.rs: crate::recycle::stand_in()"]),
            ("is the waiting itself, for at most the time it is given, when the app closes", &["opening.rs: std::thread::sleep", "mod.rs: std::thread::sleep(later::SOON)", "search_view.rs: std::thread::sleep", "later.rs: let at_once = match result.recv_timeout(", "saving.rs: let done = match running.recv_timeout(", "known_voices.rs: let _ = c.ended.recv_timeout("]),
            ("the project has to be on the disk before it goes on: when it is closed or changes places, or after the app put two versions together", &[
                "workbench.rs: pub fn save_project", "workbench.rs: if unchanged && !path.exists()", "saving.rs: self.save_project()", "saving.rs: Err(_) => { self.save_project()",
            ]),
            ("until the save that is running is done, for the same reason", &["saving.rs: if self.wait()", "saving.rs: self.wait()", "saving.rs: let done = self.saver.running"]),
        ];
        assert_eq!(waits_on_the_windows_thread(&src().join("ui"), &also, &[], &fine), [""; 0], "use later::Later, or say here why it can't take long");
    }
}
