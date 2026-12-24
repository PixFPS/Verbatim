//! A sidebar with an extension's pages: every row must be reachable at every window size.

mod common;

use common::Window;
use std::sync::atomic::{AtomicUsize, Ordering};
use verbatim::egui::{self, vec2};
use verbatim::ext::{ActiveTab, KNOWN_VOICES, SEARCH};
use verbatim::ui::VerbatimApp;
use verbatim::{AppSpec, Extension, Host, NavItem, VERBATIM};

const PAGES: [&str; 12] = [
    "Page 1", "Page 2", "Page 3", "Page 4", "Page 5", "Page 6", "Page 7", "Page 8", "Page 9", "Page 10", "Page 11", "Page 12",
];
static SHOWN: AtomicUsize = AtomicUsize::new(3);

struct Pages;

impl Extension for Pages {
    fn nav_items(&self, _host: &Host<'_>) -> Vec<NavItem> {
        let mut items: Vec<_> = PAGES[..SHOWN.load(Ordering::Relaxed)].iter().map(|&id| NavItem { id, label: id, enabled: true, badge: None }).collect();
        // Two of the app's own pages, which then aren't shown a second time.
        items.insert(1, NavItem::built_in(KNOWN_VOICES));
        items.push(NavItem::built_in(SEARCH));
        items
    }

    fn show(&mut self, _id: &str, _ui: &mut egui::Ui, _host: &mut Host<'_>) {}
}

#[test]
fn every_row_can_be_reached() {
    let app = AppSpec {
        name: "Crowded",
        data_dir_env: "CROWDED_SIDEBAR_TEST_DATA_DIR",
        extension: Some(|_| Box::new(Pages)),
        ..VERBATIM
    };
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var(app.data_dir_env, dir.path());
    verbatim::spec::install(app);
    let ctx = egui::Context::default();
    let app = VerbatimApp::headless(&ctx);
    let mut w = Window { ctx, app, size: vec2(960.0, 620.0) };

    let built_in = [
        ("Record", ActiveTab::Record),
        ("New Project", ActiveTab::AddAudio),
        ("Projects", ActiveTab::Transcribe),
        ("Search", ActiveTab::Search),
        ("Known Voices", ActiveTab::KnownVoices),
        ("Word Packs", ActiveTab::WordPacks),
        ("Models", ActiveTab::Models),
        ("Settings", ActiveTab::Settings),
    ];
    let check_all = |w: &mut Window| {
        for (label, tab) in built_in.into_iter().chain(PAGES[..3].iter().map(|&id| (id, ActiveTab::Extension(id)))) {
            w.click(label);
            assert_eq!(w.app.tab(), tab, "{label} at {}", w.size);
        }
        assert!(w.find("LIBRARY").is_none(), "its only page is in the section of the extension");
        // Review and Export need a project, but must be in view too.
        assert!(w.find("Review").is_some() && w.find("Export").is_some());
    };
    for size in [vec2(960.0, 620.0), vec2(1380.0, 840.0)] {
        w.size = size;
        check_all(&mut w);
    }

    // Even the tightest rows don't fit: they scroll between the brand and the engine card.
    w.size = vec2(960.0, 620.0);
    SHOWN.store(PAGES.len(), Ordering::Relaxed);
    w.click("Record");
    assert!(w.find("Settings").is_none());
    let card = "Model not installed";
    let fixed = (w.find("Crowded").unwrap(), w.find(card).unwrap());
    let over = w.find("Page 1").unwrap();
    w.frame(vec![egui::Event::PointerMoved(over)]);
    w.frame(vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -2000.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Default::default(),
    }]);
    // Scrolling eases to a stop.
    for _ in 0..60 {
        w.frame(vec![]);
    }
    assert_eq!((w.find("Crowded").unwrap(), w.find(card).unwrap()), fixed);
    w.click("Settings");
    assert_eq!(w.app.tab(), ActiveTab::Settings);
}
