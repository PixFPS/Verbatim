//! Projects in other scripts than Latin.
use super::*;

/// Language, title, two names and three lines.
const TEXTS: [(&str, &str, [&str; 2], [&str; 3]); 8] = [
    ("Japanese", "パンの時間 第12回", ["田中さくら", "佐藤 健"], [
        "番組へようこそ。今日はパンについて話しましょう。", "三つ持ってきましたが、本当においしいのは一つだけです。",
        "ライ麦パンです。冷蔵庫で一晩発酵させたので、皮は黒っぽくパリパリに焼けました。まずそれを食べて、塩加減と香りについて正直な感想を聞かせてください。",
    ]),
    ("Chinese", "面包时间 第十二集", ["王小明", "李 娜"], [
        "欢迎回到节目。今天我们来聊聊面包。", "我带来了三个面包,只有一个真的好吃。",
        "是黑麦面包。它在冰箱里发酵了一整夜,外皮烤得又黑又脆,所以请先尝尝这个,然后诚实地告诉我你觉得它的口感、咸度和香味怎么样。",
    ]),
    ("Korean", "빵 이야기 12회", ["김민지", "박 준호"], [
        "다시 오신 것을 환영합니다. 오늘은 빵에 대해 이야기합니다.", "세 개를 가져왔는데 하나만 정말 맛있어요.",
        "호밀빵이에요. 냉장고에서 밤새 발효시켜서 껍질이 어둡고 바삭하게 구워졌으니 먼저 드셔 보시고 식감과 소금과 향이 어떤지 솔직하게 말해 주세요.",
    ]),
    ("Thai", "คุยเรื่องขนมปัง ตอนที่ 12", ["สมหญิง", "กิตติ"], [
        "ยินดีต้อนรับกลับมา วันนี้เราจะคุยกันเรื่องขนมปัง", "ฉันเอามาสามก้อน แต่มีก้อนเดียวที่อร่อยจริง ๆ",
        "ขนมปังไรย์ มันพักอยู่ในตู้เย็นทั้งคืน เปลือกเลยออกมาสีเข้มและกรอบ ลองชิมก้อนนี้ก่อนแล้วบอกฉันตรง ๆ ว่าเนื้อ ความเค็ม และกลิ่นเป็นอย่างไร",
    ]),
    ("Hindi", "रोटी की बात, भाग 12", ["प्रिया", "अर्जुन"], [
        "कार्यक्रम में फिर से स्वागत है। आज हम रोटी के बारे में बात करेंगे।", "मैं तीन लाया हूँ, और उनमें से सिर्फ़ एक सच में अच्छी है।",
        "राई वाली। वह रात भर फ्रिज में रही और उसकी परत गहरी और कुरकुरी निकली, इसलिए पहले उसे चखिए और मुझे ईमानदारी से बताइए कि आपको स्वाद, नमक और खुशबू कैसी लगी।",
    ]),
    ("Arabic", "ساعة الخبز، الحلقة 12", ["ليلى", "عمر"], [
        "أهلا بكم من جديد. اليوم نتحدث عن الخبز.", "أحضرت ثلاثة أرغفة وواحد منها فقط جيد حقا.",
        "خبز الجاودار. لقد اختمر طوال الليل في الثلاجة وخرجت القشرة داكنة ومقرمشة، لذلك جربوا هذا أولا وأخبروني بصراحة ما رأيكم في القوام والملح والرائحة.",
    ]),
    ("Hebrew", "שעת הלחם, פרק 12", ["נועה", "איתן"], [
        "ברוכים השבים לתוכנית. היום נדבר על לחם.", "הבאתי שלוש כיכרות, ורק אחת מהן באמת טובה.",
        "השיפון. הוא תפח כל הלילה במקרר, והקרום יצא כהה ופריך, אז טעמו אותו קודם וספרו לי בכנות מה דעתכם על המרקם, המלח והריח.",
    ]),
    ("Russian", "Хлебный час, выпуск 12", ["Аня", "Борис"], [
        "С возвращением в нашу программу. Сегодня говорим о хлебе.", "Я принёс три буханки, и только одна из них действительно хороша.",
        "Ржаной. Он всю ночь подходил в холодильнике, и корочка получилась тёмной и хрустящей, так что сначала попробуйте его и честно скажите, что вы думаете о мякише, соли и запахе.",
    ]),
];

fn fill(s: &mut Session, which: usize) {
    let (_, title, names, lines) = TEXTS[which];
    if let Some(p) = &mut s.app.workbench.project {
        p.title = title.into();
        p.names = vec![names[0].into(), names[1].into(), String::new(), "Ann".into()].into();
        for (i, row) in p.rows.iter_mut().enumerate() {
            row.text = lines[i % lines.len()].into();
        }
        p.path = p.path.take().map(|old| old.with_file_name(format!("{title}.verbatim.json")));
    }
    for (i, job) in s.app.jobs.iter_mut().enumerate() {
        job.title = if i == 1 { names[1].into() } else { title.into() };
    }
}

fn page(tab: ActiveTab, size: egui::Vec2) -> (tempfile::TempDir, Session) {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), size, 1.0, tab, tab != ActiveTab::Transcribe);
    s.settle();
    (dir, s)
}

/// Each script comes from a font that has it, and going there doesn't hold up the window.
#[test]
fn every_script_has_its_letters() {
    for (which, (language, title, names, lines)) in TEXTS.iter().enumerate() {
        let (_dir, mut s) = page(ActiveTab::Review, SIZES[1].0);
        fill(&mut s, which);
        let started = std::time::Instant::now();
        s.step(vec![], vec![]);
        println!("{language}: the first frame took {:?}", started.elapsed());
        s.settle();
        let ctx = s.context();
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Name(crate::theme::SEMIBOLD_FONT.into()), egui::FontFamily::Name(crate::theme::BOLD_FONT.into())] {
            let id = egui::FontId::new(14.0, family);
            for c in [title].into_iter().chain(names).chain(lines).flat_map(|t| t.chars()) {
                assert!(ctx.fonts_mut(|f| f.has_glyph(&id, c)), "{language}: nothing draws {c:?}");
            }
        }
    }
}

/// Each letter looks as it does in the language on the screen, whatever was there before.
#[test]
fn the_order_of_the_languages_does_not_matter() {
    let (_dir, mut s) = page(ActiveTab::Review, SIZES[1].0);
    let [japanese, chinese, korean, russian] = [(0, '日', "YuGoth"), (1, '日', "msyh"), (2, '한', "malgun"), (7, 'я', "segoeui")];
    for (which, letter, font) in [korean, chinese, japanese, russian, chinese, korean, japanese, chinese, russian] {
        fill(&mut s, which);
        s.settle();
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Name(crate::theme::SEMIBOLD_FONT.into())] {
            let first = s.context().fonts_mut(|f| {
                assert!(f.has_glyph(&egui::FontId::new(14.0, family.clone()), letter));
                f.characters(&family)[&letter][0].clone()
            });
            assert!(first.starts_with(font), "{letter} of {} is drawn with {first}", TEXTS[which].0);
        }
    }
}

/// Pictures to look at.
#[test]
#[ignore = "writes images; set VERBATIM_LOOK_DIR and VERBATIM_DATA_DIR"]
fn scripts_in_pictures() {
    let out = PathBuf::from(std::env::var_os("VERBATIM_LOOK_DIR").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    std::thread::scope(|threads| {
        for (which, (language, ..)) in TEXTS.iter().enumerate() {
            let out = &out;
            threads.spawn(move || {
                for (size, _) in &SIZES[..2] {
                    for (tab, name) in [(ActiveTab::Review, "review"), (ActiveTab::Transcribe, "projects"), (ActiveTab::Export, "export")] {
                        let (_dir, mut s) = page(tab, *size);
                        fill(&mut s, which);
                        s.settle();
                        s.save(out, &format!("script-{language}-{name}")).join().unwrap();
                    }
                }
            });
        }
    });
}
