//! From an outside tester: each of the first five showed a bug, the others held.
use super::*;

/// `n` projects whose voiceprints of Ana are in use, as on a drive that a backup reads.
fn in_use(b: &Bench, n: usize) -> (Vec<PathBuf>, Vec<fs::File>) {
    let files: Vec<PathBuf> = (0..n)
        .map(|i| {
            let folder = b.projects().join(format!("call {i}"));
            fs::create_dir_all(&folder).unwrap();
            cache(&folder, [1., 0.])
        })
        .collect();
    let held = files.iter().map(|f| hold(f)).collect();
    (files, held)
}

/// The app ends (a crash, a power cut, Task Manager) while it still looks for voiceprints. From
/// the first moment that the list says forgotten, something must say that there is work left.
#[test]
fn d01_what_is_left_is_noted_before_the_work_begins() {
    let b = Bench::new();
    save(&b.list(), &Voices::from([("Ana".into(), vec![1.0_f32, 0.])])).unwrap();
    let mut k = b.voices();
    let (files, held) = in_use(&b, 4);
    k.forget("Ana", &b.ctx).unwrap();
    // What another start would find now.
    let (forgotten, noted) = (voices::load(&b.list()).unwrap().forgot("Ana"), b.dir().join("forgetting.json").exists());
    let left = files.iter().filter(|f| f.exists()).count();
    drop(held);
    k.on_exit();
    assert!(!forgotten || noted, "forgotten, {left} voiceprints left, and no note of it");
}

/// The same without any crash: the app is closed, and a slow drive takes more than 20 seconds.
#[test]
fn d02_closing_during_a_long_search_leaves_a_note() {
    let b = Bench::new();
    save(&b.list(), &Voices::from([("Ana".into(), vec![1.0_f32, 0.])])).unwrap();
    let mut k = b.voices();
    let (files, held) = in_use(&b, 45);
    k.forget("Ana", &b.ctx).unwrap();
    let began = Instant::now();
    k.on_exit();
    // Here the process ends.
    let (took, noted) = (began.elapsed(), b.dir().join("forgetting.json").exists());
    let left = files.iter().filter(|f| f.exists()).count();
    drop(held);
    println!("closing took {took:?}, noted {noted}, {left} left");
    assert!(left == 0 || noted, "{left} voiceprints left after closing, and the next start doesn't know");
}

/// Two people are forgotten one after the other, as when a team breaks up.
#[test]
fn d03_forgetting_a_second_person_does_not_stop_the_window() {
    let b = Bench::new();
    save(&b.list(), &Voices::from([("Ana".into(), vec![1.0_f32, 0.]), ("Bo".into(), vec![0., 1.])])).unwrap();
    let mut k = b.voices();
    let (_files, held) = in_use(&b, 6);
    let time = |k: &mut KnownVoices, who: &str| {
        let began = Instant::now();
        k.forget(who, &b.ctx).unwrap();
        began.elapsed()
    };
    let (first, second) = (time(&mut k, "Ana"), time(&mut k, "Bo"));
    drop(held);
    k.on_exit();
    println!("first {first:?}, second {second:?}");
    assert!(second < Duration::from_secs(1), "the click on Forget held the window for {second:?}");
}

/// Remembered with an earlier model, so the voiceprints beside projects can't be compared with
/// it. "Where that can't be told, the file goes too."
#[test]
fn d04_a_voiceprint_that_cannot_be_compared_goes_or_is_mentioned() {
    let mut b = Bench::new();
    let other = b.projects().join("another call");
    fs::create_dir_all(&other).unwrap();
    // Nobody has a name in here.
    save(&other.join("call.verbatim.json"), &json!({"title": "t", "names": ["", ""], "rows": []})).unwrap();
    let print = cache(&other, [1., 0.]);
    save(&b.list(), &Voices::from([("Ana".into(), vec![1.0_f32, 0., 0.])])).unwrap();
    let mut k = b.voices();
    assert!(k.voices.outdated("Ana"));
    k.forget("Ana", &b.ctx).unwrap();
    assert!(b.until(&mut k, |b| b.status.contains("Forgot")), "{}", b.status);
    assert!(!print.exists(), "\"{}\" although nobody compared this one", b.status);
}

fn shown(b: &mut Bench, k: &mut KnownVoices) -> Vec<String> {
    let ctx = egui::Context::default();
    theme::install_fonts_and_theme(&ctx);
    let mut texts = vec![];
    for _ in 0..3 {
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(900., 600.))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| _ = b.with(|h, _| k.show(ui, h, None)));
        out.textures_delta.clear();
        texts = out.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect();
    }
    texts
}

/// The list is damaged, or was written by a newer app. Whoever is in it isn't "nobody".
#[test]
fn d05_a_list_that_cannot_be_read_is_not_called_empty() {
    let mut wrong = vec![];
    for (what, text) in [("damaged", r#"{"version":2,"voices":{"Zoe""#), ("newer", r#"{"version":3,"voices":{"Zoe":{"print":[1.0,0.0]}}}"#)] {
        let mut b = Bench::new();
        fs::write(b.list(), text).unwrap();
        let mut k = b.voices();
        let texts = shown(&mut b, &mut k);
        println!("{what}: {texts:?}");
        assert!(texts.iter().any(|t| t.contains("can't be read")));
        if texts.iter().any(|t| t.contains("Nobody yet")) {
            wrong.push(what);
        }
        assert_eq!(fs::read_to_string(b.list()).unwrap(), text);
    }
    assert!(wrong.is_empty(), "\"Nobody yet.\" for a list that is {wrong:?}");
}

/// Somebody else has the name of someone forgotten: Remember Voice works, and forgets no mark of others.
#[test]
fn d06_somebody_else_with_the_name_can_be_remembered() {
    let b = Bench::new();
    let mut k = b.voices();
    k.change(|v| { v.learn("Zoe".into(), vec![1., 0.]); v.learn("Zoey".into(), vec![0., 1.]); }).unwrap();
    k.forget("Zoe", &b.ctx).unwrap();
    k.forget("Zoey", &b.ctx).unwrap();
    k.change(|v| v.learn("ZOE ".trim().into(), vec![0., 1.])).unwrap();
    let list = voices::load(&b.list()).unwrap();
    assert!(k.knows("Zoe") && !list.forgot("Zoe") && list.forgot("zoey") && !k.is_new("Zoey"));
    k.on_exit();
}

/// Two apps change one list all the time. Nobody gets lost and nobody comes back.
#[test]
fn d07_two_apps_at_once_lose_nobody() {
    let b = Bench::new();
    std::thread::scope(|s| {
        for app in ["one", "two"] {
            let mut k = b.voices_in(b.dir(), app);
            s.spawn(move || for i in 0..15 {
                k.change(|v| v.learn(format!("{app} {i}"), vec![1., 0.])).unwrap();
                if i % 3 == 0 {
                    k.change(|v| _ = v.forget(&format!("{app} {i}")).unwrap()).unwrap();
                }
            });
        }
    });
    let list = voices::load(&b.list()).unwrap();
    assert_eq!(list.len(), 20);
    assert!((0..15).all(|i| ["one", "two"].iter().all(|a| list.forgot(&format!("{a} {i}")) == (i % 3 == 0))));
}
