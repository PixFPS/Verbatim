//! What must never happen by itself, and what must happen in every app with the same list.
use super::*;
use crate::audio::player::AudioPlayer;
use crate::ext::HostRequest;
use crate::own_file::save;
use crate::storage::AppSettings;
use serde_json::{json, Value};
use std::os::windows::fs::OpenOptionsExt;

mod found5;

/// One app with a data folder of its own and one project in it.
struct Bench {
    dir: tempfile::TempDir,
    project: Project,
    settings: AppSettings,
    player: AudioPlayer,
    status: String,
    ctx: egui::Context,
}

impl Bench {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("projects/20261221-200000_call_Abc12345");
        fs::create_dir_all(&folder).unwrap();
        let mut project = Project::new_empty("Synthetic call".into());
        project.names = vec!["Ana".into(), String::new()].into();
        project.path = Some(folder.join("call.verbatim.json"));
        project.rows = serde_json::from_value(json!([
            {"start":0.0,"end":2.0,"speaker":0,"source":"mic","text":"You go left.","needs_review":false},
            {"start":1.5,"end":3.0,"speaker":1,"source":"track_2","text":"No, you do.","needs_review":true},
            {"start":4.0,"end":5.0,"speaker":0,"source":"mic","text":"Let's go.","needs_review":false}
        ])).unwrap();
        project.save().unwrap();
        Self { dir, project, settings: Default::default(), player: AudioPlayer::silent(), status: String::new(), ctx: Default::default() }
    }
    fn dir(&self) -> &Path { self.dir.path() }
    fn list(&self) -> PathBuf { self.dir().join("voices.json") }
    fn projects(&self) -> PathBuf { self.dir().join("projects") }
    fn folder(&self) -> PathBuf { self.project.path.as_ref().unwrap().parent().unwrap().into() }
    /// This app, with the list in `shared`.
    fn voices_in(&self, shared: &Path, app: &str) -> KnownVoices {
        let mut k = KnownVoices::new(shared.into(), app.into());
        k.tell_places(vec![self.projects()], Some(Places::default()));
        k
    }
    fn voices(&self) -> KnownVoices { self.voices_in(self.dir(), "one") }
    fn with<R>(&mut self, f: impl FnOnce(&mut Host<'_>, &egui::Context) -> R) -> (R, Vec<HostRequest>) {
        let dir = self.dir.path().to_path_buf();
        let mut host = Host::new(Some(&mut self.project), &self.settings, &mut self.player, dir, &mut self.status);
        let r = f(&mut host, &self.ctx);
        (r, host.requests)
    }
    fn poll(&mut self, k: &mut KnownVoices) { self.with(|h, ctx| k.poll(ctx, h)); }
    /// Goes on for a while, or until this is so.
    fn until(&mut self, k: &mut KnownVoices, mut done: impl FnMut(&Self) -> bool) -> bool {
        for _ in 0..200 {
            self.poll(k);
            if done(self) { return true }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }
    fn sounds(&self, level: f32) {
        for t in ["mic", "track_2"] {
            speech_core::audio::write_wav_16k(&self.folder().join(format!("{t}.wav")), &vec![level; 16_000 * 6]).unwrap();
        }
    }
}

fn suggestion(speaker: usize, name: &str) -> Suggestion {
    Suggestion { speaker, name: name.into(), score: 0.8, clear: false }
}
/// The voiceprint kept beside a recording.
fn cache(folder: &Path, print: [f32; 2]) -> PathBuf {
    let file = folder.join("diarize_cache.json");
    fs::write(&file, json!({"num_chunks":1,"num_frames":1,"num_local_speakers":1,"window_size":1,"window_shift":1,
        "receptive_field_size":1,"receptive_field_shift":1,"sample_rate":16000,"audio_len":1,"has_last_chunk":false,
        "labels_flat":[1],"speakers_per_frame":[1],"chunk_speaker_pairs":[[0,0]],"embeddings":[print]}).to_string()).unwrap();
    assert!(speech_core::diarize::DiarizeCache::load(&file).is_some());
    file
}
/// What a virus scanner, a backup or a sync program does.
fn hold(file: &Path) -> fs::File {
    fs::File::options().read(true).share_mode(0).open(file).unwrap()
}
/// Every file under `dir` in which this is, in its text or its name.
fn holding(dir: &Path, what: &str) -> Vec<PathBuf> {
    let mut found = vec![];
    for e in fs::read_dir(dir).unwrap().flatten() {
        if e.path().is_dir() {
            found.extend(holding(&e.path(), what));
        } else if String::from_utf8_lossy(&fs::read(e.path()).unwrap()).contains(what) || e.file_name().to_string_lossy().contains(what) {
            found.push(e.path());
        }
    }
    found
}

#[test]
fn a_suggested_name_waits_for_a_click() {
    let mut b = Bench::new();
    let mut k = b.voices();
    let m = suggestion(1, "Cy");
    k.found = Some((origin(&b.project), vec![m.clone()]));
    let (badge, requests) = b.with(|h, ctx| { k.poll(ctx, h); k.badge(h.project.as_deref()) });
    assert_eq!((badge, requests.len()), (Some(1), 0));
    assert_eq!(b.project.names, ["Ana", ""]);
    let ((), requests) = b.with(|h, _| use_name(h, &m));
    assert!(matches!(&requests[..], [HostRequest::ProjectEdited { names, .. }] if *names == ["Ana", ""]), "{requests:?}");
    assert_eq!(b.project.names, ["Ana", "Cy"]);
    assert!(k.suggestions(&b.project).is_empty(), "a named speaker needs no suggestion");
    // After regrouping, speaker numbers may mean other people.
    b.project.names[1].clear();
    assert_eq!(k.suggestions(&b.project).len(), 1);
    b.project.rows[0].speaker = 1;
    assert!(k.suggestions(&b.project).is_empty());
}

#[test]
fn a_forgotten_voice_is_no_longer_suggested() {
    let b = Bench::new();
    let mut k = b.voices();
    k.change(|v| { v.insert("Cy".into(), vec![1., 0.]); }).unwrap();
    k.found = Some((origin(&b.project), vec![suggestion(1, "Cy")]));
    k.change(|v| { v.remove("Cy"); }).unwrap();
    assert_eq!(k.badge(Some(&b.project)), None);
}

#[test]
fn a_name_given_by_hand_is_not_suggested_for_someone_else() {
    let mut b = Bench::new();
    b.project.names = vec![String::new(), String::new()].into();
    let mut k = b.voices();
    k.found = Some((origin(&b.project), vec![suggestion(1, "Cy")]));
    b.project.names[0] = "Cy".into();
    assert!(k.suggestions(&b.project).is_empty(), "Cy is already voice 1 in this project");
}

#[test]
fn forgetting_leaves_nothing_in_the_data_folder() {
    let b = Bench::new();
    let mut k = b.voices();
    k.change(|v| { v.insert("Zebulon".into(), vec![0.123456, 0.5]); v.insert("Ana".into(), vec![1., 0.]); }).unwrap();
    k.change(|v| { v.remove("Zebulon"); }).unwrap();
    assert_eq!([holding(b.dir(), "Zebulon"), holding(b.dir(), "0.123456")], [vec![], Vec::<PathBuf>::new()]);
    assert_eq!(voices::load(&b.list()).unwrap().len(), 1);
}

#[test]
fn a_damaged_list_is_never_overwritten() {
    for bad in ["", "{", "[]", r#"{"Ana":"x"}"#, r#"{"Ana":[null]}"#] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("voices.json");
        fs::write(&file, bad).unwrap();
        let mut k = KnownVoices::new(dir.path().into(), "one".into());
        assert!(k.change(|v| { v.insert("Bo".into(), vec![1.]); }).is_err(), "{bad}");
        assert!(k.add(Voices::from([("Bo".into(), vec![1.])])).is_err(), "{bad}");
        assert_eq!(fs::read_to_string(&file).unwrap(), bad);
    }
}

/// A file from before still has someone who was forgotten, whichever app that was in.
#[test]
fn whoever_was_forgotten_never_comes_back_from_an_old_file() {
    let b = Bench::new();
    let old = || Voices::from([("ZOE".into(), vec![1., 0.]), ("Bo".into(), vec![0., 1.])]);
    let (mut here, mut there) = (b.voices(), b.voices_in(b.dir(), "two"));
    here.change(|v| v.learn("Zoe".into(), vec![1., 0.])).unwrap();
    there.forget("Zoe", &b.ctx).unwrap();
    there.on_exit();
    // This one hasn't looked at the list since, and a third is started later.
    assert_eq!(here.add(old()).unwrap(), (1, 1));
    let mut later = b.voices();
    for k in [&mut here, &mut later] {
        assert!(!k.is_new("zoe") && !k.knows("Zoe") && k.knows("Bo") && k.is_new("Cy"));
    }
    assert!(!fs::read_to_string(b.list()).unwrap().to_lowercase().contains("zoe"), "the name itself is gone");
    // Remembering someone again is up to the person at the PC.
    later.change(|v| v.learn("Zoe".into(), vec![1., 0.])).unwrap();
    assert!(later.knows("Zoe") && !voices::load(&b.list()).unwrap().forgot("Zoe"));
}

#[test]
fn the_number_of_added_voices_is_right_while_another_copy_forgets_some() {
    let b = Bench::new();
    let mut k = b.voices();
    k.change(|v| ["Zoe", "Yan", "Xia"].iter().for_each(|n| v.learn((*n).into(), vec![1., 0.]))).unwrap();
    let mut other = b.voices_in(b.dir(), "two");
    ["Zoe", "Yan", "Xia"].iter().for_each(|n| other.forget(n, &b.ctx).unwrap());
    other.on_exit();
    assert_eq!(k.add(Voices::from([("Wes".into(), vec![1., 0.])])).unwrap(), (1, 0));
}

/// Learn Again, then Forget, here or in the other app, while the name is still looked up.
#[test]
fn forgetting_wins_over_a_voice_that_is_being_learned() {
    for (elsewhere, before) in [(false, "Zoe"), (true, "Zoe"), (true, "Zo")] {
        let mut b = Bench::new();
        let mut k = b.voices();
        k.change(|v| v.learn("Zoe".into(), vec![1., 0.])).unwrap();
        let known = k.voices.clone();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        crate::ui::later::wait_only(Some(Duration::ZERO));
        let name = Later::start(move || { let _ = wait.recv(); Ok("Zoe".to_string()) });
        crate::ui::later::wait_only(None);
        k.naming = Some((Learned { print: vec![1., 0.], name: before.into(), known }, name));
        if elsewhere {
            let mut other = b.voices_in(b.dir(), "two");
            other.forget("Zoe", &b.ctx).unwrap();
            other.on_exit();
        } else {
            k.forget("Zoe", &b.ctx).unwrap();
        }
        drop(go);
        for _ in 0..20 {
            b.poll(&mut k);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(voices::load(&b.list()).unwrap().is_empty() && !k.knows("Zoe"), "{} remembered again.", b.status);
        assert_eq!(k.error.is_some(), elsewhere, "the page says why nobody was remembered");
        // Asked for after that, it is.
        let known = k.voices.clone();
        k.naming = Some((Learned { print: vec![1., 0.], name: "Zoe".into(), known }, Later::start(|| Ok("Zoe".to_string()))));
        assert!(b.until(&mut k, |b| voices::load(&b.list()).unwrap().contains_key("Zoe")));
    }
}

/// One is still looked for when the next is forgotten, and one is let go of.
#[test]
fn several_people_are_forgotten_one_after_the_other() {
    let mut b = Bench::new();
    let mut k = b.voices();
    k.change(|v| ["Ana", "Bo", "Cy"].iter().for_each(|n| v.learn((*n).into(), vec![1., 0.]))).unwrap();
    let print = cache(&b.folder(), [1., 0.]);
    let held = hold(&print);
    let notes = |b: &Bench| own_file::read::<Vec<Value>>(&b.dir().join("forgetting.json")).map_or(0, |n| n.len());
    for name in ["Ana", "Bo", "Cy"] {
        k.forget(name, &b.ctx).unwrap();
    }
    assert_eq!(notes(&b), 3, "each has a note of their own");
    // Stop Trying for the second while the first is looked for.
    let gone = k.left.remove(1);
    forget::shorten(b.dir(), &gone.id, &vec![]).unwrap();
    assert!(b.until(&mut k, |b| b.dir().join("forgetting.json").exists() && b.status.is_empty()));
    for _ in 0..40 {
        b.poll(&mut k);
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!((notes(&b), k.left.len(), b.status.as_str()), (2, 2, ""), "the search that was running must not bring them back");
    drop(held);
    let mut said = std::collections::BTreeSet::new();
    assert!(b.until(&mut k, |b| { said.insert(b.status.clone()); !b.dir().join("forgetting.json").exists() && !b.status.is_empty() }), "{said:?}");
    assert!(!print.exists() && !b.status.contains("Bo"), "{}", b.status);
}

/// The voiceprint beside the project is from another model of the same size.
#[test]
fn voiceprints_of_two_models_are_not_compared() {
    for (voice, model, goes) in [("a-model", "a-model", false), ("a-model", "another", true)] {
        let b = Bench::new();
        let print = cache(&b.folder(), [0., 1.]);
        let mut saved: Value = own_file::read(&print).unwrap();
        saved["model"] = model.into();
        save(&print, &saved).unwrap();
        let voice = forget::Voice { name: "Zoe".into(), print: vec![1., 0.], model: Some(voice.into()) };
        let left = forget::clear(vec![(b.projects(), 0)], &Default::default(), Some(&voice));
        assert!(left.is_empty());
        assert_eq!(!print.exists(), goes, "{model}");
    }
}

/// An accent can be a part of its letter or a sign after it. That looks the same.
#[test]
fn one_name_in_two_unicode_forms_is_one_person() {
    let (one, two) = ("Zo\u{eb}", "ZOE\u{308} ");
    assert!(voices::same_name(one, two) && !voices::same_name(one, "Zoe") && !voices::same_name(two, "Zoe"));
    let b = Bench::new();
    let mut k = b.voices();
    k.change(|v| { v.learn(one.into(), vec![1., 0.]); v.learn(two.into(), vec![0., 1.]); }).unwrap();
    assert_eq!(k.voices.len(), 1);
    k.forget(one, &b.ctx).unwrap();
    assert!(!k.is_new(two) && k.is_new("Zoe"));
    k.on_exit();
}

/// Nobody is offered or remembered while nobody can say who is known.
#[test]
fn a_list_that_cannot_be_read_offers_nobody() {
    let b = Bench::new();
    fs::write(b.list(), "{").unwrap();
    let mut k = b.voices();
    assert!(!k.is_new("Zoe") && k.shows_only_why() && k.unread.as_ref().unwrap().help.is_some());
    assert!(k.forget("Zoe", &b.ctx).is_err());
    assert!(!b.dir().join("forgetting.json").exists(), "nobody was forgotten, so nothing is to be looked for");
    assert_eq!(fs::read_to_string(b.list()).unwrap(), "{");
}

#[test]
fn someone_already_known_keeps_the_voiceprint_made_here() {
    let b = Bench::new();
    let mut k = b.voices();
    k.change(|v| { v.insert("Ana".into(), vec![0.6, 0.8]); }).unwrap();
    assert_eq!(k.add(Voices::from([("ana".into(), vec![1., 0.]), ("Bo".into(), vec![0., 1.])])).unwrap(), (1, 0));
    assert_eq!(voices::load(&b.list()).unwrap()["Ana"], [0.6, 0.8]);
    assert!(k.knows("BO") && !k.knows("Cy"));
}

#[test]
fn a_voice_that_cannot_be_compared_is_never_left_out_in_silence() {
    let b = Bench::new();
    b.sounds(0.1);
    let mut embed = |_: &[f32]| Ok(vec![1.0_f32, 0., 0., 0.]);
    let known = Voices::from([("Cy".into(), vec![1.0_f32, 0., 0.])]);
    let e = voices::suggest(&b.project, &known, &mut embed, None).unwrap_err().to_string();
    assert!(e.contains("Cy") && e.contains("choose Learn Again"), "{e}");
    assert!(known.outdated("Cy"), "the page has to offer Learn Again");
    // One that fits doesn't hide the other.
    let known = Voices::from([("Cy".into(), vec![1.0_f32, 0., 0.]), ("Di".into(), vec![0., 1., 0., 0.])]);
    let found = voices::suggest(&b.project, &known, &mut embed, None);
    assert!(found.is_err() || known.outdated("Cy"), "nothing says that Cy can never be recognized: {found:?}");
}

#[test]
fn similar_voices_get_one_name_each() {
    let mut b = Bench::new();
    b.project.names = vec![String::new(); 2].into();
    b.project.rows.iter_mut().for_each(|r| r.needs_review = false);
    for (t, v) in [("mic", 0.1), ("track_2", 0.2)] {
        speech_core::audio::write_wav_16k(&b.folder().join(format!("{t}.wav")), &vec![v; 16_000 * 6]).unwrap();
    }
    let mut embed = |a: &[f32]| Ok(if a[100] < 0.15 { vec![1.0_f32, 0.] } else { vec![0.96, 0.28] });
    let known = Voices::from([("Twin A".into(), vec![0.99, 0.141]), ("Twin B".into(), vec![0.98, 0.199])]);
    let found = voices::suggest(&b.project, &known, &mut embed, None).unwrap();
    assert_eq!(found.len(), 2);
    assert_ne!(found[0].name, found[1].name);
}

#[test]
fn an_accented_name_in_use_is_not_suggested_again() {
    let mut b = Bench::new();
    b.sounds(0.1);
    b.project.rows.iter_mut().for_each(|r| r.needs_review = false);
    let mut suggest = |mine: &str, known: &str| {
        b.project.names = vec![mine.into(), String::new()].into();
        voices::suggest(&b.project, &Voices::from([(known.into(), vec![1.0_f32, 0.])]), &mut |_: &[f32]| Ok(vec![1.0_f32, 0.]), None).unwrap().len()
    };
    assert_eq!((suggest("ana", "Ana"), suggest("łukasz", "Łukasz")), (0, 0));
}

#[test]
fn without_the_model_the_message_says_what_to_install() {
    if let Err(e) = voices::encoder(1, false) {
        assert!(format!("{e:#}").contains("Install"), "{e:#}");
    }
}

/// Two synthetic voices from Windows, the real voice model. Set TC_VOICES and SPEECH_MODELS_DIR.
#[test]
#[ignore = "needs TC_VOICES with a.wav, a2.wav, b.wav and the models"]
fn the_real_model_tells_two_voices_apart() {
    let dir = PathBuf::from(std::env::var_os("TC_VOICES").unwrap());
    let mut embed = voices::encoder(4, false).unwrap();
    let mut voice = |n: &str| embed(&speech_core::audio::decode_audio_to_16k_mono(&dir.join(n), 0, "").unwrap()).unwrap();
    let (a, a2, b) = (voice("a.wav"), voice("a2.wav"), voice("b.wav"));
    let dot = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(x, y)| x * y).sum::<f32>();
    assert_eq!([a.len(), a2.len(), b.len()], [speech_core::profiles::VOICE_SIZE; 3]);
    assert!(dot(&a, &a2) >= voices::MATCH && dot(&a, &b) < voices::MATCH && dot(&a2, &b) < voices::MATCH);
}

#[test]
fn a_list_that_was_in_use_comes_back() {
    let mut b = Bench::new();
    save(&b.list(), &Voices::from([("Zoe".into(), vec![1.0_f32, 0.])])).unwrap();
    let held = hold(&b.list());
    let mut k = b.voices();
    assert!(k.unread.is_some() && !k.knows("Zoe"));
    drop(held);
    for _ in 0..40 {
        b.poll(&mut k);
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(k.knows("Zoe") && k.unread.is_none());
    k.change(|v| v.learn("Yan".into(), vec![0., 1.])).unwrap();
}

/// The app listens for some seconds. Meanwhile the name is corrected in Review.
#[test]
fn a_voice_renamed_while_the_app_listens_is_remembered_by_its_new_name() {
    let mut b = Bench::new();
    let file = b.project.path.clone().unwrap();
    let voice = b.project.names.id(0).unwrap().to_string();
    let now = |b: &mut Bench| b.with(|h, ctx| name_now(h, &file, &voice, "Ana".into(), ctx).poll().unwrap().unwrap().ok()).0;
    assert_eq!(now(&mut b).as_deref(), Some("Ana"));
    b.project.names[0] = "Anna".into();
    assert_eq!(now(&mut b).as_deref(), Some("Anna"));
    b.project.names[0] = String::new();
    assert_eq!(now(&mut b), None, "nobody knows who that was");
    // Saved, and another project is open.
    b.project.names[0] = "Anja".into();
    b.project.save().unwrap();
    b.project.path = Some(b.dir().join("other.verbatim.json"));
    assert_eq!(now(&mut b).as_deref(), Some("Anja"));
}

/// Whether someone is in a project that is in use can't be told, so their voiceprint goes.
#[test]
fn forgetting_does_not_trust_a_project_it_could_not_look_at() {
    let b = Bench::new();
    let print = cache(&b.folder(), [0., 1.]);
    let held = hold(b.project.path.as_ref().unwrap());
    // Ana is named in it. Her voiceprint was made with another model, so it isn't alike.
    let done = forget::caches(&[b.projects()], "Ana", &[1., 0.]);
    drop(held);
    assert!(done.is_err() || !print.exists());
}

/// Someone is only called forgotten when it is so, and it happens as soon as it can.
#[test]
fn forgetting_goes_on_until_nothing_is_left_even_after_a_restart() {
    for restart in [false, true] {
        let mut b = Bench::new();
        let print = cache(&b.folder(), [1., 0.]);
        save(&b.list(), &Voices::from([("Ana".into(), vec![1.0_f32, 0.])])).unwrap();
        let mut k = b.voices();
        let held = hold(&print);
        k.forget("Ana", &b.ctx).unwrap();
        assert!(b.until(&mut k, |b| b.dir().join("forgetting.json").exists()));
        for _ in 0..10 {
            b.poll(&mut k);
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(!b.status.contains("Forgot"), "{}", b.status);
        let note = fs::read_to_string(b.dir().join("forgetting.json")).unwrap();
        assert!(!note.contains("Ana") && !note.contains("1.0"), "{note}");
        if restart {
            k = b.voices();
        }
        drop(held);
        assert!(b.until(&mut k, |b| b.status.contains(if restart { "Deleted what was left" } else { "Forgot the voice of Ana." })), "{}", b.status);
        assert!(!print.exists() && !b.dir().join("forgetting.json").exists());
    }
}

/// Two copies of the app with the same data folder.
#[test]
fn a_voice_learned_or_forgotten_in_another_copy_stays_so() {
    let mut b = Bench::new();
    let (mut one, mut two) = (b.voices(), b.voices());
    one.change(|v| v.learn("Ana".into(), vec![1., 0.])).unwrap();
    two.change(|v| v.learn("Bo".into(), vec![0., 1.])).unwrap();
    one.change(|v| { v.remove("Ana"); }).unwrap();
    two.change(|v| v.learn("Cy".into(), vec![0., 1.])).unwrap();
    assert_eq!(voices::load(&b.list()).unwrap().keys().collect::<Vec<_>>(), ["Bo", "Cy"]);
    b.poll(&mut one);
    one.forget("Cy", &b.ctx).unwrap();
    one.on_exit();
    assert_eq!(voices::load(&b.list()).unwrap().keys().collect::<Vec<_>>(), ["Bo"]);
}

/// Learned in one app and forgotten in the other: the voiceprints beside the projects of both go,
/// wherever those are, whether or not the first one still runs.
#[test]
fn someone_learned_in_one_app_can_be_forgotten_in_the_other() {
    for (still_open, from_the_first) in [(true, false), (false, false), (true, true), (false, true)] {
        let (shared, elsewhere, searched) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (mut a, mut b) = (Bench::new(), Bench::new());
        let deep = searched.path().join("2026/december/friday");
        fs::create_dir_all(&deep).unwrap();
        let prints = [cache(&a.folder(), [1., 0.]), cache(&b.folder(), [1., 0.]), cache(elsewhere.path(), [1., 0.]), cache(&deep, [1., 0.])];
        let theirs = Places { projects: vec![elsewhere.path().into()], whole: vec![searched.path().into()] };
        // One that knows of more folders than its own, and one that doesn't.
        let open_a = || {
            let mut k = KnownVoices::new(shared.path().into(), "one".into());
            k.tell_places(vec![a.projects()], Some(theirs.clone()));
            k
        };
        let (mut one, mut two) = (open_a(), b.voices_in(shared.path(), "two"));
        one.change(|v| v.learn("Cy".into(), vec![1., 0.])).unwrap();
        assert!(b.until(&mut two, |_| voices::load(&shared.path().join("voices.json")).unwrap().len() == 1));
        std::thread::sleep(Duration::from_millis(1100));
        b.poll(&mut two);
        assert!(two.knows("Cy"), "the other app suggests them too");
        two.found = Some((origin(&b.project), vec![suggestion(1, "Cy")]));
        one.found = Some((origin(&a.project), vec![suggestion(1, "Cy")]));
        let (forgets, bench, other, other_bench) = if from_the_first { (&mut one, &mut a, &mut two, &mut b) } else { (&mut two, &mut b, &mut one, &mut a) };
        if !still_open {
            other.on_exit();
        }
        forgets.forget("Cy", &bench.ctx).unwrap();
        assert!(bench.until(forgets, |b| b.status == "Forgot the voice of Cy."), "{}", bench.status);
        assert_eq!(prints.each_ref().map(|p| p.exists()), [false; 4], "a voiceprint is left");
        if still_open {
            std::thread::sleep(Duration::from_millis(1100));
            other_bench.poll(other);
            assert!(!other.knows("Cy") && other.badge(Some(&other_bench.project)).is_none(), "the other app still suggests them");
        }
        assert_eq!(holding(shared.path(), "Cy"), Vec::<PathBuf>::new());
    }
}

/// The note of the other app can't be read. Then nobody is called forgotten yet.
#[test]
fn forgetting_waits_for_the_other_apps_folders() {
    let shared = tempfile::tempdir().unwrap();
    let (a, mut b) = (Bench::new(), Bench::new());
    let print = cache(&a.folder(), [1., 0.]);
    let (_one, mut two) = (a.voices_in(shared.path(), "one"), b.voices_in(shared.path(), "two"));
    two.change(|v| v.learn("Cy".into(), vec![1., 0.])).unwrap();
    let held = hold(&shared.path().join("voice-places/one.json"));
    two.forget("Cy", &b.ctx).unwrap();
    // The first look is over. Before that, it could still finish the work after the restart.
    let looked = (0..200).any(|_| {
        b.poll(&mut two);
        std::thread::sleep(Duration::from_millis(50));
        two.left.iter().any(|l| l.tried)
    });
    assert!(looked && shared.path().join("forgetting.json").exists());
    assert!(!b.status.contains("Forgot") && print.exists());
    drop(held);
    // It is still known after a restart.
    drop(two);
    let mut two = b.voices_in(shared.path(), "two");
    assert!(b.until(&mut two, |b| b.status.contains("Deleted what was left")), "{}", b.status);
    assert!(!print.exists());
}

/// Its own list of folders can't be read right now, as when an extension keeps one.
#[test]
fn forgetting_waits_for_its_own_folders() {
    let mut b = Bench::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let print = cache(elsewhere.path(), [1., 0.]);
    let mut k = KnownVoices::new(b.dir().into(), "one".into());
    k.tell_places(vec![b.projects()], None);
    k.change(|v| v.learn("Cy".into(), vec![1., 0.])).unwrap();
    k.forget("Cy", &b.ctx).unwrap();
    assert!(b.until(&mut k, |b| b.dir().join("forgetting.json").exists()));
    assert!(!b.status.contains("Forgot") && print.exists());
    let more = Places { projects: vec![], whole: vec![elsewhere.path().into()] };
    let projects = b.projects();
    k.tell_places(vec![projects], Some(more));
    assert!(b.until(&mut k, |b| b.status.contains("Forgot the voice of Cy.")), "{}", b.status);
    assert!(!print.exists());
}

/// A project was opened from another folder once. A voiceprint can still be there.
#[test]
fn folders_of_projects_are_noted_until_they_are_gone() {
    let b = Bench::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let print = cache(elsewhere.path(), [1., 0.]);
    let away = ('D'..='Z').map(|d| PathBuf::from(format!("{d}:\\"))).find(|d| !d.is_dir()).unwrap().join("calls");
    let note = b.dir().join("voice-places/one.json");
    let noted = || own_file::read::<Places>(&note).unwrap().projects;
    let mut k = b.voices();
    k.tell_places(vec![b.projects(), elsewhere.path().into(), away.clone()], Some(Places::default()));
    assert_eq!(noted().len(), 3);
    let mut k = b.voices();
    assert_eq!(noted().len(), 3, "closed, and the app was started again");
    k.change(|v| v.learn("Cy".into(), vec![1., 0.])).unwrap();
    k.forget("Cy", &b.ctx).unwrap();
    k.on_exit();
    assert!(!print.exists());
    let left: Value = own_file::read(&b.dir().join("forgetting.json")).unwrap();
    assert_eq!(left[0][1][0][0], json!(away), "an unplugged drive is looked at later");
    drop(elsewhere);
    k.project_deleted();
    k.tell_places(vec![b.projects()], Some(Places::default()));
    assert_eq!(noted(), [away.clone(), b.projects()].into_iter().collect::<Vec<_>>().tap_sorted(), "a folder that is gone is not kept");
    // A damaged note is made again.
    fs::write(&note, "{").unwrap();
    b.voices();
    assert_eq!(noted(), [b.projects()]);
}

trait Sorted { fn tap_sorted(self) -> Self; }
impl Sorted for Vec<PathBuf> {
    fn tap_sorted(mut self) -> Self { self.sort_by_key(|p| places::key(p)); self }
}

/// Search knows folders that nobody told Known Voices about: added ones, and those of another app.
#[test]
fn forgetting_reaches_the_folders_of_search() {
    let dir = tempfile::tempdir().unwrap();
    let index = crate::search::Index::open(dir.path()).unwrap();
    let (added, other) = (dir.path().join("added"), dir.path().join("other"));
    fs::create_dir_all(&added).unwrap();
    index.add_folder(&added).unwrap();
    index.set_app("Other", Some(other.clone())).unwrap();
    let mine = Places { projects: vec![dir.path().join("reports")], whole: vec![] };
    let all = crate::ui::with_folders_of_search(mine.clone(), dir.path()).unwrap();
    assert_eq!(all.projects, [dir.path().join("reports"), dir.path().join("projects"), other.join("projects")]);
    assert_eq!(all.whole, [added]);
    for file in ["folders.json", "folders.backup.json"] {
        fs::write(dir.path().join("search").join(file), "{").unwrap();
    }
    assert!(crate::ui::with_folders_of_search(mine, dir.path()).is_none(), "nobody can tell where to look");
}
