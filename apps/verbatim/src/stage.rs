//! For tests: draws an app without a window, into pictures and lists of everything painted.

use crate::ui::VerbatimApp;
use egui::{pos2, vec2, Color32, Context, Event, Pos2, Rect};
use std::collections::HashMap;
use std::fmt::Write as _;

/// The window sizes and screen scales every page is drawn in.
pub const SIZES: [(egui::Vec2, f32); 3] = [(vec2(960.0, 620.0), 1.0), (vec2(1380.0, 840.0), 1.0), (vec2(1380.0, 840.0), 1.5)];

/// A file that a test only names. Some save after all, so it is in the temporary folder and never
/// in the root of a drive.
pub fn example(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join("verbatim-example").join(name)
}

/// Runs the ignored test `test` of this program once for each part, which it finds in the
/// variable `name`. Each gets a process of its own, a few at a time. Fails with what the parts
/// that failed said.
pub fn run_parts(test: &str, name: &str, parts: &[String]) {
    static FREE: (std::sync::Mutex<usize>, std::sync::Condvar) = (std::sync::Mutex::new(6), std::sync::Condvar::new());
    let run = |part: &str| {
        let lock = || FREE.0.lock().unwrap_or_else(|e| e.into_inner());
        *FREE.1.wait_while(lock(), |free| *free == 0).unwrap_or_else(|e| e.into_inner()) -= 1;
        let mut this = speech_core::program::command(&std::env::current_exe().unwrap(), "").unwrap();
        let out = speech_core::program::output(this.args([test, "--exact", "--include-ignored", "--nocapture"]).env(name, part));
        *lock() += 1;
        FREE.1.notify_one();
        let out = out.unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        (!out.status.success() || !said.contains("1 passed")).then(|| format!("{part}:\n{said}"))
    };
    let wrong: Vec<String> = std::thread::scope(|scope| {
        let running: Vec<_> = parts.iter().map(|part| scope.spawn(move || run(part))).collect();
        running.into_iter().filter_map(|r| r.join().unwrap()).collect()
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Paints egui output into an image the way the GPU does, slowly.
#[derive(Clone, Default)]
struct Canvas {
    textures: HashMap<egui::TextureId, egui::ColorImage>,
}

fn texture_image(image: &egui::ImageData) -> egui::ColorImage {
    let egui::ImageData::Color(image) = image;
    (**image).clone()
}

impl Canvas {
    fn update(&mut self, delta: &egui::TexturesDelta) {
        for (id, delta) in delta.set.iter().flat_map(|(id, deltas)| deltas.iter().map(move |d| (id, d))) {
            let image = texture_image(&delta.image);
            let Some([x, y]) = delta.pos else {
                self.textures.insert(*id, image);
                continue;
            };
            let whole = self.textures.get_mut(id).expect("partial update of an unknown texture");
            let [w, h] = image.resolution();
            for row in 0..h {
                for col in 0..w {
                    whole[(x + col, y + row)] = image[(col, row)];
                }
            }
        }
    }

    fn sample(texture: &egui::ColorImage, u: f32, v: f32) -> [f32; 4] {
        let [w, h] = texture.resolution();
        let (x, y) = (u * w as f32 - 0.5, v * h as f32 - 0.5);
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let at = |dx: i64, dy: i64| {
            let cx = (x.floor() as i64 + dx).clamp(0, w as i64 - 1) as usize;
            let cy = (y.floor() as i64 + dy).clamp(0, h as i64 - 1) as usize;
            texture[(cx, cy)].to_array().map(f32::from)
        };
        let (a, b, c, d) = (at(0, 0), at(1, 0), at(0, 1), at(1, 1));
        std::array::from_fn(|i| {
            (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy
        })
    }

    fn paint(&self, primitives: &[egui::ClippedPrimitive], size: egui::Vec2, scale: f32) -> image::RgbaImage {
        let (w, h) = ((size.x * scale).round() as i64, (size.y * scale).round() as i64);
        let mut out = vec![[0.0f32; 3]; (w * h) as usize];
        for primitive in primitives {
            let egui::epaint::Primitive::Mesh(mesh) = &primitive.primitive else { continue };
            let texture = &self.textures[&mesh.texture_id];
            let clip = primitive.clip_rect;
            let clip_x = ((clip.min.x * scale).round() as i64).clamp(0, w)..((clip.max.x * scale).round() as i64).clamp(0, w);
            let clip_y = ((clip.min.y * scale).round() as i64).clamp(0, h)..((clip.max.y * scale).round() as i64).clamp(0, h);
            for triangle in mesh.indices.chunks_exact(3) {
                let mut v = [0, 1, 2].map(|i| mesh.vertices[triangle[i] as usize]);
                let edge = |a: Pos2, b: Pos2, p: Pos2| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
                if edge(v[0].pos, v[1].pos, v[2].pos) < 0.0 {
                    v.swap(1, 2);
                }
                let p = v.map(|v| pos2(v.pos.x * scale, v.pos.y * scale));
                let area = edge(p[0], p[1], p[2]);
                if area <= 0.0 {
                    continue;
                }
                let min = |f: fn(&Pos2) -> f32| p.iter().map(f).fold(f32::MAX, f32::min).floor() as i64;
                let max = |f: fn(&Pos2) -> f32| p.iter().map(f).fold(f32::MIN, f32::max).ceil() as i64;
                // A pixel on a shared edge belongs to one of the two triangles.
                let owns = |a: Pos2, b: Pos2| (a.y == b.y && b.x > a.x) || b.y < a.y;
                for y in min(|p| p.y).max(clip_y.start)..max(|p| p.y).min(clip_y.end) {
                    for x in min(|p| p.x).max(clip_x.start)..max(|p| p.x).min(clip_x.end) {
                        let at = pos2(x as f32 + 0.5, y as f32 + 0.5);
                        let e = [edge(p[1], p[2], at), edge(p[2], p[0], at), edge(p[0], p[1], at)];
                        let sides = [(p[1], p[2]), (p[2], p[0]), (p[0], p[1])];
                        if (0..3).any(|i| e[i] < 0.0 || (e[i] == 0.0 && !owns(sides[i].0, sides[i].1))) {
                            continue;
                        }
                        let k = e.map(|e| e / area);
                        let mix = |f: &dyn Fn(usize) -> f32| k[0] * f(0) + k[1] * f(1) + k[2] * f(2);
                        let texel = Self::sample(texture, mix(&|i| v[i].uv.x), mix(&|i| v[i].uv.y));
                        let color: [f32; 4] =
                            std::array::from_fn(|c| mix(&|i| v[i].color.to_array()[c] as f32) * texel[c] / 255.0);
                        let pixel = &mut out[(y * w + x) as usize];
                        for c in 0..3 {
                            pixel[c] = color[c] + pixel[c] * (1.0 - color[3] / 255.0);
                        }
                    }
                }
            }
        }
        image::RgbaImage::from_fn(w as u32, h as u32, |x, y| {
            let [r, g, b] = out[(y as i64 * w + x as i64) as usize].map(|c| c.round().clamp(0.0, 255.0) as u8);
            image::Rgba([r, g, b, 255])
        })
    }
}

fn describe(shape: &egui::Shape, out: &mut String) {
    let rect = |r: Rect| format!("{:.1} {:.1} {:.1}x{:.1}", r.left(), r.top(), r.width(), r.height());
    match shape {
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| describe(s, out)),
        egui::Shape::Text(t) if !t.galley.text().is_empty() => {
            let at = Rect::from_min_size(t.pos, t.galley.size());
            let _ = writeln!(out, "text {} rows={}{} {:?}", rect(at), t.galley.rows.len(), if t.galley.elided { " cut" } else { "" }, t.galley.text());
        }
        egui::Shape::Rect(r) if r.fill != Color32::TRANSPARENT || !r.stroke.is_empty() => {
            let _ = writeln!(
                out, "rect {} fill={:?} stroke={}/{:?} radius={}",
                rect(r.rect), r.fill, r.stroke.width, r.stroke.color, r.corner_radius.nw
            );
        }
        egui::Shape::Circle(c) => {
            let _ = writeln!(out, "circle {:.1} {:.1} r={:.1} fill={:?}", c.center.x, c.center.y, c.radius, c.fill);
        }
        _ => {}
    }
}

const SIDEBAR: f32 = 220.0;

/// The controls that are somewhere else now, or larger. One whose word changed is still the
/// same, and those with equal names are told apart by where they are.
fn moves<'a>(before: impl Iterator<Item = &'a Control>, after: &[Control]) -> Vec<String> {
    let same = |a: Rect, b: Rect| (a.min - b.min).abs().max_elem() < 0.1 && (a.max - b.max).abs().max_elem() < 0.1;
    let mut moved = Vec::new();
    let before: Vec<&Control> = before.collect();
    for c in &before {
        // Another one of the same name that was there before is not where this one went.
        let other = |n: &Control| before.iter().any(|b| b.id == n.id);
        let now: Vec<&Control> = after.iter().filter(|n| n.id == c.id || n.role == c.role && n.name == c.name && !other(n)).collect();
        if !now.is_empty() && !now.iter().any(|n| same(n.rect, c.rect)) {
            moved.push(format!("{:?} from {:?} to {:?}", c.name, c.rect, now[0].rect));
        }
    }
    moved
}

struct Control {
    id: egui::Id,
    role: egui::Role,
    name: String,
    /// Only of what can be chosen.
    chosen: Option<bool>,
    enabled: bool,
    rect: Rect,
}

/// One page in one window size, driven like a person would.
pub struct Session {
    ctx: Context,
    pub app: VerbatimApp,
    /// Whatever has to be there as long as the page, such as a folder.
    pub keep: Option<Box<dyn std::any::Any>>,
    canvas: Canvas,
    size: egui::Vec2,
    scale: f32,
    time: f64,
    output: Option<egui::FullOutput>,
}

impl Session {
    pub fn context(&self) -> &Context {
        &self.ctx
    }

    pub fn new(ctx: Context, app: VerbatimApp, size: egui::Vec2, scale: f32) -> Self {
        Self { ctx, app, keep: None, canvas: Canvas::default(), size, scale, time: 0.0, output: None }
    }

    pub fn step(&mut self, events: Vec<Event>, hovered_files: Vec<egui::HoveredFile>) {
        self.time += 1.0 / 60.0;
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            max_texture_side: Some(8192),
            events,
            hovered_files,
            ..Default::default()
        };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(self.scale);
        let mut output = self.app.headless_output(&self.ctx, input);
        self.canvas.update(&output.textures_delta);
        output.textures_delta.clear();
        self.output = Some(output);
    }

    /// Long enough for fonts, column widths and animations to settle.
    pub fn settle(&mut self) {
        for _ in 0..45 {
            self.step(vec![], vec![]);
        }
    }

    /// The centers of every text that is exactly this, or has
    /// this somewhere after a leading `*`. Also of those scrolled out of sight.
    pub fn all(&self, text: &str) -> Vec<Pos2> {
        self.places(text).iter().map(|r| r.center()).collect()
    }

    /// Like [`all`](Self::all), but the whole place each text takes.
    pub fn places(&self, text: &str) -> Vec<Rect> {
        fn search(shape: &egui::Shape, text: &str, found: &mut Vec<Rect>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| search(s, text, found)),
                egui::Shape::Text(t) if (t.galley.text() == text || text.strip_prefix('*').is_some_and(|part| t.galley.text().contains(part))) => found.push(Rect::from_min_size(t.pos, t.galley.size())),
                _ => {}
            }
        }
        let mut found = Vec::new();
        for shape in &self.output.as_ref().unwrap().shapes {
            search(&shape.shape, text, &mut found);
        }
        found
    }

    /// The color this text begins with.
    pub fn color(&self, text: &str) -> Option<egui::Color32> {
        fn search(shape: &egui::Shape, text: &str) -> Option<egui::Color32> {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| search(s, text)),
                egui::Shape::Text(t) if t.galley.text() == text => t.galley.job.sections.first().map(|s| s.format.color),
                _ => None,
            }
        }
        self.output.as_ref().unwrap().shapes.iter().find_map(|s| search(&s.shape, text))
    }

    /// Whether this text is shown with its end left out.
    pub fn cut(&self, text: &str) -> bool {
        fn search(shape: &egui::Shape, text: &str) -> bool {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().any(|s| search(s, text)),
                egui::Shape::Text(t) => t.galley.elided && t.galley.text() == text,
                _ => false,
            }
        }
        self.output.as_ref().unwrap().shapes.iter().any(|s| search(&s.shape, text))
    }

    /// Every text in sight that ends in … because its place is too narrow.
    pub fn cut_texts(&self) -> Vec<String> {
        fn search(shape: &egui::Shape, clip: Rect, found: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| search(s, clip, found)),
                egui::Shape::Text(t) if t.galley.elided && clip.intersects(Rect::from_min_size(t.pos, t.galley.size())) => found.push(t.galley.text().to_owned()),
                _ => {}
            }
        }
        let mut found = Vec::new();
        for shape in &self.output.as_ref().unwrap().shapes {
            search(&shape.shape, shape.clip_rect, &mut found);
        }
        found.sort();
        found.dedup();
        found
    }

    /// Everything a screen reader is told about the page.
    pub fn spoken(&mut self) -> Vec<String> {
        self.ctx.enable_accesskit();
        self.step(vec![], vec![]);
        let update = self.output.as_ref().unwrap().platform_output.accesskit_update.as_ref().unwrap();
        update.nodes.iter().flat_map(|(_, node)| [node.label(), node.value()]).flatten().map(String::from).collect()
    }

    pub fn find(&self, text: &str) -> Pos2 {
        *self.all(text).last().unwrap_or_else(|| panic!("{text:?} is not shown"))
    }

    pub fn click_on(&mut self, text: &str) {
        self.click(self.find(text));
    }

    /// For work on another thread.
    pub fn wait_for(&mut self, text: &str) {
        for _ in 0..6000 {
            if !self.all(text).is_empty() {
                return self.settle();
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            self.step(vec![], vec![]);
        }
        panic!("{text:?} never appeared");
    }

    pub fn point_at(&mut self, pos: Pos2) {
        self.step(vec![Event::PointerMoved(pos)], vec![]);
        self.settle();
    }

    pub fn click(&mut self, pos: Pos2) {
        self.step(vec![Event::PointerMoved(pos)], vec![]);
        for pressed in [true, false] {
            let button = egui::PointerButton::Primary;
            self.step(vec![Event::PointerButton { pos, button, pressed, modifiers: Default::default() }], vec![]);
        }
        self.settle();
    }

    pub fn press(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
        for pressed in [true, false] {
            self.step(vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }], vec![]);
        }
    }

    pub fn scroll(&mut self, pos: Pos2, lines: f32) {
        self.step(vec![Event::PointerMoved(pos)], vec![]);
        self.step(
            vec![Event::MouseWheel { phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown, unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -lines * 20.0), modifiers: Default::default() }],
            vec![],
        );
        self.settle();
    }

    /// Everything that can be used on the page: what it is, what it is called, whether it is the
    /// chosen one, and where it is.
    fn controls(&mut self) -> Vec<Control> {
        self.ctx.enable_accesskit();
        self.step(vec![Event::PointerGone], vec![]);
        self.step(vec![], vec![]);
        let nodes: HashMap<_, _> = self.output.as_ref().unwrap().platform_output.accesskit_update.as_ref().unwrap().nodes.iter().cloned().collect();
        self.ctx.viewport(|v| {
            let widgets = v.prev_pass.widgets.layers().flat_map(|(_, w)| w).filter(|w| w.visible && w.sense.is_focusable() && w.interact_rect.contains_rect(w.rect.shrink(1.0)));
            widgets.filter_map(|w| {
                let node = nodes.get(&w.id.accesskit_id())?;
                let chosen = node.is_selected().or(node.toggled().map(|t| t == egui::accesskit::Toggled::True));
                Some(Control { id: w.id, role: node.role(), name: node.label().unwrap_or_default().to_owned(), chosen, enabled: w.enabled, rect: w.rect })
            }).collect()
        })
    }

    /// Does this and returns which controls are somewhere else after it, or larger.
    pub fn moved(&mut self, act: impl FnOnce(&mut Self)) -> Vec<String> {
        let before = self.controls();
        act(self);
        self.settle();
        let after = self.controls();
        moves(before.iter(), &after)
    }

    /// Clicks this control and returns what moved or grew: the control itself, or one beside it
    /// or in the same list. What is below may make room for what the control brings.
    fn moved_by(&mut self, clicked: &Control) -> Vec<String> {
        let before = self.controls();
        self.click(clicked.rect.center());
        self.settle();
        let after = self.controls();
        let near = |c: &&Control| {
            let (a, b) = (c.rect, clicked.rect);
            let row = a.top() < b.bottom() && b.top() < a.bottom();
            let list = c.role == clicked.role && a.left() == b.left() && a.width() == b.width();
            (row || list) && (a.left() < SIDEBAR) == (b.left() < SIDEBAR)
        };
        moves(before.iter().filter(near), &after).into_iter().map(|m| format!("{:?} moves {m}", clicked.name)).collect()
    }

    /// Chooses each tab and each choice on the page in turn and returns what moves. The page
    /// ends as it was. The sidebar is the same on every page, so one is enough for it.
    pub fn check_choices(&mut self, with_sidebar: bool) -> Vec<String> {
        use egui::Role::{RadioButton, Tab};
        let choices: Vec<Control> = self.controls().into_iter().filter(|c| c.enabled && matches!(c.role, RadioButton | Tab)).collect();
        // The sidebar last, as it leaves the page.
        let (sidebar, page): (Vec<_>, Vec<_>) = choices.iter().partition(|c| c.rect.left() < SIDEBAR);
        let mut moved = Vec::new();
        for part in [page, if with_sidebar { sidebar } else { vec![] }] {
            for chosen in [false, true] {
                for c in part.iter().filter(|c| c.chosen == Some(chosen)) {
                    moved.extend(self.moved_by(c));
                }
            }
        }
        moved
    }

    /// Switches every check box and chooses everything in every list on the page, one after the
    /// other, and returns what moves on the whole page. `opens` are those that make room for more
    /// on purpose. The page ends as it was.
    pub fn check_everything(&mut self, opens: &[&str]) -> Vec<String> {
        use egui::Role::{CheckBox, ComboBox};
        let compare = |s: &mut Self, before: &[Control], what: &str| {
            let after = s.controls();
            moves(before.iter(), &after).into_iter().map(|m| format!("{what:?} moves {m}")).collect::<Vec<_>>()
        };
        let mut moved = Vec::new();
        let here: Vec<Control> = self.controls().into_iter().filter(|c| c.enabled && c.rect.left() >= SIDEBAR && !opens.contains(&c.name.as_str())).collect();
        for switch in here.iter().filter(|c| c.role == CheckBox) {
            for _ in 0..2 {
                let before = self.controls();
                self.click(switch.rect.center());
                self.settle();
                moved.extend(compare(self, &before, &switch.name));
            }
        }
        for list in here.iter().filter(|c| c.role == ComboBox) {
            let before = self.controls();
            let known: Vec<egui::Id> = before.iter().map(|c| c.id).collect();
            let open = |s: &mut Self| {
                s.click(list.rect.center());
                s.controls().into_iter().filter(|c| !known.contains(&c.id) && c.enabled).collect::<Vec<_>>()
            };
            let entries = open(self);
            let first = entries.iter().position(|c| c.chosen == Some(true));
            self.press(egui::Key::Escape, Default::default());
            self.settle();
            for i in (0..entries.len()).chain(first) {
                let now = open(self);
                let Some(entry) = now.get(i) else { continue };
                let what = format!("{}: {}", list.name, entry.name);
                self.click(entry.rect.center());
                self.settle();
                moved.extend(compare(self, &before, &what));
            }
            if entries.is_empty() {
                moved.push(format!("nothing to choose in {:?}", list.name));
            }
        }
        moved
    }

    /// Clicks the button of this name twice, there and back, and returns what moves.
    pub fn check_switch(&mut self, name: &str) -> Vec<String> {
        let button = self.controls().into_iter().find(|c| c.enabled && c.name == name).unwrap_or_else(|| panic!("no {name:?}"));
        let mut moved = self.moved_by(&button);
        moved.extend(self.moved_by(&button));
        moved
    }

    /// Goes through the page with the Tab key only and returns what is wrong with it: a control
    /// without a name, a kind or a state, one that doesn't show that it has the focus, or one
    /// that isn't all in the window when the keyboard is on it.
    pub fn check_controls(&mut self) -> Vec<String> {
        let mut wrong = Vec::new();
        self.ctx.enable_accesskit();
        let before = self.ctx.memory(|m| m.focused());
        self.step(vec![Event::PointerGone], vec![]);
        self.step(vec![], vec![]);
        let nodes: HashMap<_, _> = self.output.as_ref().unwrap().platform_output.accesskit_update.as_ref().unwrap().nodes.iter().cloned().collect();
        let controls: Vec<egui::WidgetRect> = self.ctx.viewport(|v| {
            v.prev_pass.widgets.layers().flat_map(|(_, w)| w).filter(|w| w.enabled && w.visible && w.sense.is_focusable()).copied().collect()
        });
        for control in &controls {
            use egui::Role;
            let Some(node) = nodes.get(&control.id.accesskit_id()) else {
                wrong.push(format!("nothing is said about the control at {:?}", control.rect));
                continue;
            };
            let (role, name) = (node.role(), node.label().unwrap_or_default());
            let at = format!("{role:?} {name:?} at {:?}", control.rect);
            if name.trim().is_empty() && node.labelled_by().is_empty() {
                wrong.push(format!("no name: {at}, value {:?}", node.value()));
            }
            if matches!(role, Role::Unknown | Role::GenericContainer | Role::Label) {
                wrong.push(format!("no kind: {at}"));
            }
            if matches!(role, Role::CheckBox | Role::RadioButton) && node.toggled().is_none() || matches!(role, Role::Tab | Role::ListBoxOption) && node.is_selected().is_none() {
                wrong.push(format!("no state: {at}"));
            }
        }
        if let Some(id) = before {
            self.ctx.memory_mut(|m| m.surrender_focus(id));
        }
        for _ in 0..4 {
            self.step(vec![], vec![]);
        }
        let mut first = None;
        for _ in 0..600 {
            self.press(egui::Key::Tab, Default::default());
            let Some(id) = self.ctx.memory(|m| m.focused()) else {
                wrong.push("Tab went nowhere".into());
                break;
            };
            if first == Some(id) {
                break;
            }
            first.get_or_insert(id);
            // Until it no longer scrolls.
            let place = |s: &Self| s.ctx.read_response(id).map(|r| r.rect);
            let (mut last, mut still) = (None, 0);
            for _ in 0..80 {
                self.step(vec![], vec![]);
                let now = place(self);
                still = if now == last { still + 1 } else { 0 };
                last = now;
                if still > 2 {
                    break;
                }
            }
            let name = nodes.get(&id.accesskit_id()).and_then(|n| n.label().map(String::from)).unwrap_or_default();
            let Some(widget) = self.ctx.read_response(id) else {
                wrong.push(format!("{name:?} is gone once the keyboard is on it"));
                break;
            };
            let window = Rect::from_min_size(Pos2::ZERO, self.size);
            if widget.layer_id.order == egui::Order::Background && crate::ui::bars::place(&self.ctx).is_some_and(|bar| bar.shrink(1.0).intersects(widget.interact_rect) && widget.rect.left() > SIDEBAR) {
                wrong.push(format!("under the bar: {name:?} at {:?}", widget.interact_rect));
            }
            // Something larger than its page can't be shown as a whole.
            let tall = widget.rect.height() > self.size.y * 0.25;
            if !window.contains_rect(widget.interact_rect) || widget.interact_rect.width() < widget.rect.width() - 1.0 || (widget.interact_rect.height() < widget.rect.height() - 1.0 && !tall) || widget.interact_rect.height() < 4.0 {
                wrong.push(format!("not in the window: {name:?} at {:?}, seen {:?}", widget.rect, widget.interact_rect));
            }
            if egui::TextEdit::load_state(&self.ctx, id).is_none() && !self.ring().is_some_and(|r| r.expand(1.0).contains_rect(widget.interact_rect.intersect(window.shrink(4.0))) || r.contains(widget.interact_rect.center())) {
                wrong.push(format!("doesn't show the focus: {name:?} at {:?}, ring {:?}", widget.interact_rect, self.ring()));
            }
        }
        // As it was, for what comes next.
        self.ctx.memory_mut(|m| match before {
            Some(id) => m.request_focus(id),
            None => m.stop_text_input(),
        });
        self.scroll((self.size * 0.6).to_pos2(), -2000.0);
        self.step(vec![Event::PointerGone], vec![]);
        self.settle();
        wrong
    }

    /// Everything painted, with the part of the window it is painted in.
    fn painted(&mut self) -> Vec<String> {
        self.step(vec![Event::PointerGone], vec![]);
        self.settle();
        let shapes = &self.output.as_ref().unwrap().shapes;
        shapes.iter().map(|s| {
            let mut text = String::new();
            describe(&s.shape, &mut text);
            if text.is_empty() { text } else { format!("in {:?}: {}", s.clip_rect, text.trim_end()) }
        }).filter(|s| !s.is_empty()).collect()
    }

    /// A bar comes by itself and goes again. Returns what is different on the page with it, or
    /// after it, and what can't be reached while it is there.
    pub fn check_bar(&mut self) -> Vec<String> {
        // One of its own is there already.
        if crate::ui::bars::place(&self.ctx).is_some() {
            return vec![];
        }
        let before = self.painted();
        self.app.headless_update(Some("9.9.9"));
        let mut with = self.painted();
        let mut wrong = Vec::new();
        for line in &before {
            match with.iter().position(|l| l == line) {
                Some(at) => _ = with.remove(at),
                None => wrong.push(format!("different with a bar: {line}")),
            }
        }
        // The plate, its text and its two buttons.
        if crate::ui::bars::place(&self.ctx).is_none() || with.len() > 8 {
            wrong.push(format!("more than a bar: {with:#?}"));
        }
        self.app.headless_update(None);
        let after = self.painted();
        wrong.extend(before.iter().filter(|l| !after.contains(l)).map(|l| format!("different after a bar: {l}")));
        self.app.headless_update(Some("9.9.9"));
        self.settle();
        wrong.extend(self.check_controls());
        self.app.headless_update(None);
        self.settle();
        wrong
    }

    /// The ring around what the keyboard is on.
    pub fn ring(&self) -> Option<Rect> {
        self.output.as_ref().unwrap().shapes.iter().rev().find_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.stroke.width == 2.0 && r.stroke.color == crate::theme::accent() && r.fill == Color32::TRANSPARENT => Some(r.rect),
            _ => None,
        })
    }

    /// What a screen reader calls the control the keyboard is on.
    pub fn focused(&mut self) -> Option<String> {
        self.ctx.enable_accesskit();
        self.step(vec![], vec![]);
        self.ctx.memory(|m| m.focused())?;
        let update = self.output.as_ref().unwrap().platform_output.accesskit_update.as_ref().unwrap();
        update.nodes.iter().find(|(id, _)| *id == update.focus).map(|(_, node)| node.label().unwrap_or_default().to_owned())
    }

    /// Writes the picture and the list. The returned thread is painting the picture.
    pub fn save(&mut self, dir: &std::path::Path, name: &str) -> std::thread::JoinHandle<()> {
        let output = self.output.take().unwrap();
        let mut list = String::new();
        for shape in &output.shapes {
            describe(&shape.shape, &mut list);
        }
        let name = format!("{name}-{}x{}@{}", self.size.x, self.size.y, self.scale);
        std::fs::write(dir.join(format!("{name}.txt")), list).unwrap();
        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        let (canvas, size, scale) = (self.canvas.clone(), self.size, self.scale);
        let file = dir.join(format!("{name}.png"));
        std::thread::spawn(move || canvas.paint(&primitives, size, scale).save(file).unwrap())
    }
}
