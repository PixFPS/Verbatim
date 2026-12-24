use super::*;
use crate::audio::player::AudioPlayer;
use crate::ui::workbench::WorkbenchState;

fn line(i: usize, text: &str) -> TranscriptRow {
    TranscriptRow { start: i as f64, end: i as f64 + 0.9, text: text.into(), speaker: 0, source: "audio".into(), needs_review: false, words: vec![] }
}

fn project(path: &Path) -> Project {
    let mut p = Project::new_empty("call".into());
    p.rows = vec![line(0, "one"), line(1, "two")];
    p.path = Some(path.into());
    p.save().unwrap();
    p
}

fn bench(path: &Path) -> WorkbenchState {
    let mut wb = WorkbenchState::default();
    wb.load_project(Project::load(path).unwrap(), &mut AudioPlayer::silent());
    wb
}

fn readonly(path: &Path, on: bool) {
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_readonly(on);
    fs::set_permissions(path, perms).unwrap();
}

/// Two apps can have the same project open.
#[test]
fn two_open_copies_never_lose_each_others_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    project(&path);
    let (mut first, mut second) = (bench(&path), bench(&path));
    first.apply_row_changes(&[0], None, Some("an hour of corrections".into()), false);
    assert!(first.save_ok);
    // Naming a voice saves at every key.
    for name in ["B", "Bo", "Bob"] {
        second.project.as_mut().unwrap().names[0] = name.into();
        second.save_project();
    }
    let said = (second.save_ok, second.save_status.clone());
    let on_disk = fs::read_to_string(&path).unwrap();
    let backup = fs::read_to_string(path.with_extension("previous")).unwrap();
    assert!(on_disk.contains("an hour of corrections") || backup.contains("an hour of corrections"),
        "the first copy's saved edit is in neither the project nor its backup; the second copy said {said:?}");
}

/// The file went away (deleted in the other app, unplugged drive), yet Ctrl+S says it is saved.
#[test]
fn saved_means_the_file_exists() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    project(&path);
    let mut wb = bench(&path);
    fs::remove_file(&path).unwrap();
    let ok = wb.save_before_leaving();
    assert!(!ok || path.exists(), "reported {:?} with no file on disk", wb.save_status);
}

/// The backup copies the project's read-only flag, and then can't be replaced.
#[test]
fn a_file_that_was_read_only_once_can_be_saved_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    let mut p = project(&path);
    readonly(&path, true);
    p.rows[0].text = "first".into();
    println!("saving over a read-only project: {:?}", p.save().map_err(|e| e.to_string()));
    if path.exists() { readonly(&path, false); }
    let mut results = vec![];
    for text in ["second", "third"] {
        p.rows[0].text = text.into();
        results.push(p.save().map_err(|e| e.to_string()));
    }
    let backup = path.with_extension("previous");
    let stuck = fs::metadata(&backup).is_ok_and(|m| m.permissions().readonly());
    if backup.exists() { readonly(&backup, false); }
    assert!(results.iter().all(Result::is_ok), "{results:?}, backup read-only: {stuck}");
}

#[test]
fn a_long_file_name_that_opens_also_saves() {
    let dir = tempfile::tempdir().unwrap();
    for len in [200, 214, 215, 240] {
        let path = dir.path().join(format!("{}.json", "n".repeat(len)));
        fs::write(&path, serde_json::to_string(&Project::new_empty("x".into())).unwrap()).unwrap();
        let mut p = Project::load(&path).unwrap();
        p.title = "changed".into();
        let saved = p.save();
        assert!(saved.is_ok(), "{} characters: {:#}", len + 5, saved.unwrap_err());
    }
}

#[test]
fn two_projects_side_by_side_keep_their_own_backups() {
    let dir = tempfile::tempdir().unwrap();
    let (json, vdesk) = (dir.path().join("call.json"), dir.path().join("call.vdesk"));
    let mut a = project(&json);
    fs::write(&vdesk, r#"{"title":"Other","names":["Z"],"rows":[[0,1,"other",0,"audio",false]]}"#).unwrap();
    a.rows[0].text = "edit".into();
    a.save().unwrap();
    let mut b = Project::load(&vdesk).unwrap();
    b.rows[0].text = "edit".into();
    b.save().unwrap();
    let backup = fs::read_to_string(json.with_extension("previous")).unwrap();
    assert!(backup.contains("\"one\""), "call.json's backup now holds call.vdesk's old contents");
}

/// Whatever opens and is then saved must open again.
#[test]
fn a_saved_project_always_reopens() {
    let dir = tempfile::tempdir().unwrap();
    for (name, body) in [
        ("a.vdesk", r#"{"title":"t","names":["A"],"rows":[[0,1e306,"hi",0,"audio",false]]}"#),
        ("b.vdesk", r#"{"title":"t","names":["A"],"rows":[[-5,-1,"hi",0,"audio",false]]}"#),
        ("c.json", r#"{"title":"t","expected_speakers":1,"names":[],"rows":[{"start":0,"end":1e308,"text":"\u0000\ud83d\ude00","speaker":0,"source":"audio","needs_review":false,"words":[]}]}"#),
    ] {
        let path = dir.path().join(name);
        fs::write(&path, body).unwrap();
        let mut p = Project::load(&path).unwrap();
        p.names[0] = "Edited".into();
        p.save().unwrap();
        let again = Project::load(&path);
        assert!(again.is_ok(), "{name}: {:#}", again.unwrap_err());
    }
}

#[test]
fn long_and_odd_paths_save_and_load() {
    let dir = tempfile::tempdir().unwrap();
    let deep = (0..8).fold(dir.path().to_path_buf(), |d, i| d.join(format!("{i}{}", "é会👍".repeat(9))));
    for (i, name) in ["call.verbatim.json", "e\u{301} \u{202E}x.verbatim.json", "COM¹.verbatim.json", "NUL.verbatim.json", " lead.verbatim.json"].iter().enumerate() {
        // Older versions of Windows, such as Server 2022, keep some of these names for devices.
        let plain = fs::File::create_new(dir.path().join(name)).is_ok() && fs::remove_file(dir.path().join(name)).is_ok();
        if !plain {
            assert!(name.starts_with("COM") || name.starts_with("NUL"), "{name} is no device anywhere");
            continue;
        }
        for base in [dir.path(), deep.as_path()] {
            let path = base.join(name);
            let mut p = Project::new_empty("x".into());
            p.path = Some(path.clone());
            for text in ["a", "b"] {
                p.title = format!("{i}{text}");
                p.save().unwrap_or_else(|e| panic!("{name} ({}): {e:#}", path.as_os_str().len()));
                assert_eq!(Project::load(&path).unwrap().title, p.title);
            }
            assert!(fs::read_dir(base).unwrap().flatten().any(|e| e.file_name().to_string_lossy() == *name), "{name} is not in its folder");
        }
    }
}

/// Leftovers of a killed save make Delete keep the folder, and the audio, forever.
#[test]
fn a_killed_save_does_not_stop_the_folder_from_being_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let own = dir.path().join("20261221-010203_call_Abc12345");
    fs::create_dir_all(&own).unwrap();
    let path = own.join("call.verbatim.json");
    let mut p = project(&path);
    p.audio_sources.insert("audio".into(), own.join("audio.wav"));
    p.save().unwrap();
    fs::write(own.join("audio.wav"), []).unwrap();
    assert_eq!(deletion_target(&path, dir.path()).unwrap(), own);
    fs::write(path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4())), "{").unwrap();
    assert_eq!(deletion_target(&path, dir.path()).unwrap(), own);
}

/// A name typed after merging two voices is not part of the merge.
#[test]
fn undoing_a_merge_keeps_names_typed_since() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    let mut p = project(&path);
    p.names = vec!["Ann".into(), "ann".into(), "".into()].into();
    p.save().unwrap();
    let mut wb = bench(&path);
    wb.merge_duplicate_speaker(1, 0).unwrap();
    wb.project.as_mut().unwrap().names[1] = "Typed Afterwards".into();
    wb.save_project();
    wb.undo();
    let names = Project::load(&path).unwrap().names;
    assert!(names.iter().any(|n| n == "Typed Afterwards"), "{names:?}");
}

/// Deletes one tiny synthetic file and says whether the app's claim is true.
#[cfg(windows)]
fn recycle_is_honest(dir: &Path) {
    crate::recycle::stand_in();
    let path = dir.join("call.verbatim.json");
    fs::write(&path, "{}").unwrap();
    let said = move_to_recycle_bin(&path).map_err(|e| e.to_string());
    let taken = crate::recycle::taken(&path).is_some();
    assert!(path.exists() != taken && said.is_ok() == taken, "said {said:?}, but in the Recycle Bin: {taken}");
}

#[cfg(windows)]
#[test]
fn control_recycle_on_a_normal_path() {
    recycle_is_honest(tempfile::tempdir().unwrap().path());
}

/// This PC's own C: through its admin share, the same as a NAS to the shell. Needs an administrator.
#[cfg(windows)]
#[test]
fn recycle_on_a_network_path() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().to_string_lossy().into_owned();
    recycle_is_honest(Path::new(&format!(r"\\localhost\{}${}", &local[..1], &local[2..])));
}

#[cfg(windows)]
#[test]
fn recycle_on_a_long_path() {
    let dir = tempfile::tempdir().unwrap();
    let deep = (0..6).fold(dir.path().to_path_buf(), |d, i| d.join(format!("{i}{}", "a".repeat(50))));
    fs::create_dir_all(&deep).unwrap();
    recycle_is_honest(&deep);
}

/// Renames the user's copy, says so, and stays there for later saves.
#[test]
fn a_file_changed_elsewhere_gets_a_second_version() {
    let dir = tempfile::tempdir().unwrap();
    let own = dir.path().join("20261221-010203_call_Abc12345");
    let path = own.join("call.verbatim.json");
    let mut p = Project::new_empty("call".into());
    p.audio_sources.insert("audio".into(), own.join("audio.wav"));
    p.path = Some(path.clone());
    p.save().unwrap();
    let mut other = Project::load(&path).unwrap();
    other.title = "theirs".into();
    other.save().unwrap();
    for title in ["mine", "mine again"] {
        p.title = title.into();
        p.save().unwrap();
    }
    let mine = own.join("call.version-2.verbatim.json");
    assert_eq!((p.path.as_ref(), p.other_version.as_ref()), (Some(&mine), Some(&path)));
    assert_eq!(Project::load(&path).unwrap().title, "theirs");
    assert_eq!(Project::load(&mine).unwrap().title, "mine again");
    // Deleting one leaves the other and the audio. Deleting the last takes the folder.
    for (gone, left) in [(&path, &mine), (&mine, &path)] {
        assert_eq!(&deletion_target(gone, dir.path()).unwrap(), gone);
        let backups = [backup_path(gone), backup_path(left)].map(|b| (fs::read(&b).unwrap_or_default(), b));
        let content = fs::read(gone).unwrap();
        owned_files(gone, gone).iter().for_each(|f| fs::remove_file(f).unwrap());
        assert_eq!(deletion_target(left, dir.path()).unwrap(), own);
        fs::write(gone, content).unwrap();
        backups.iter().for_each(|(b, p)| fs::write(p, b).unwrap());
    }
}

#[test]
fn a_backup_opens_as_a_new_file_and_a_damaged_project_is_deleted_whole() {
    let dir = tempfile::tempdir().unwrap();
    let own = dir.path().join("20261221-010203_call_Abc12345");
    let path = own.join("call.verbatim.json");
    let mut p = Project::new_empty("first".into());
    p.audio_sources.insert("audio".into(), own.join("audio.wav"));
    p.path = Some(path.clone());
    p.save().unwrap();
    p.title = "second".into();
    p.save().unwrap();
    fs::write(&path, "{\"title\"").unwrap();
    assert!(Project::load(&path).is_err());
    assert_eq!(deletion_target(&path, dir.path()).unwrap(), own);
    let opened = Project::open_backup(&path).unwrap();
    assert_eq!((opened.title.as_str(), opened.path.clone().unwrap()), ("first", own.join("call.version-2.verbatim.json")));
    assert_eq!(fs::read_to_string(&path).unwrap(), "{\"title\"");
}

#[test]
fn a_merge_is_undone_and_redone_with_names_added_since() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    let mut p = project(&path);
    p.names = vec!["Ann".into(), "ann".into(), "Cy".into()].into();
    p.rows = (0..6).map(|i| TranscriptRow { speaker: i % 3, ..line(i, "x") }).collect();
    p.save().unwrap();
    let mut wb = bench(&path);
    let speakers = |wb: &WorkbenchState| wb.project.as_ref().unwrap().rows.iter().map(|r| r.speaker).collect::<Vec<_>>();
    wb.merge_duplicate_speaker(1, 0).unwrap();
    assert_eq!(speakers(&wb), [0, 0, 1, 0, 0, 1]);
    wb.project.as_mut().unwrap().add_speaker("Dee".into());
    wb.undo();
    assert_eq!(speakers(&wb), [0, 1, 2, 0, 1, 2]);
    assert_eq!(wb.project.as_ref().unwrap().names, ["Ann", "ann", "Cy", "Dee"]);
    wb.redo();
    assert_eq!(speakers(&wb), [0, 0, 1, 0, 0, 1]);
    assert_eq!(wb.project.as_ref().unwrap().names, ["Ann", "Cy", "Dee"]);
}
