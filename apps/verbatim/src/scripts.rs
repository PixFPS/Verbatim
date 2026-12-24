//! Fonts for text that Inter can't draw, such as Japanese, Hindi or Arabic. They are the
//! ones Windows has, and none is opened before such text is on the screen.

use crate::theme;
use egui::{epaint::text::{FontInsert, Fonts}, Context, FontData, FontDefinitions, FontId, FallbackRequest, FontFamily, FontProvider, FullOutput, Shape};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

/// A file in the fonts folder of Windows, and which of the fonts in it.
type Face = (&'static str, u32);

struct Font {
    regular: Face,
    bold: Face,
    draws: fn(char) -> bool,
}

const JAPANESE: [Font; 3] = [
    Font { regular: ("YuGothM.ttc", 1), bold: ("YuGothB.ttc", 2), draws: is_cjk },
    Font { regular: ("meiryo.ttc", 2), bold: ("meiryob.ttc", 2), draws: is_cjk },
    Font { regular: ("msgothic.ttc", 1), bold: ("msgothic.ttc", 1), draws: is_cjk },
];
const CHINESE: [Font; 3] = [
    Font { regular: ("msyh.ttc", 1), bold: ("msyhbd.ttc", 1), draws: is_cjk },
    Font { regular: ("msjh.ttc", 1), bold: ("msjhbd.ttc", 1), draws: is_cjk },
    Font { regular: ("simsun.ttc", 0), bold: ("simsun.ttc", 0), draws: is_cjk },
];
const ALPHABETS: [Font; 9] = [
    // Russian, Greek, Arabic, Hebrew, Armenian, Georgian and rare Latin letters
    Font { regular: ("segoeui.ttf", 0), bold: ("segoeuib.ttf", 0), draws: is_segoe },
    // Thai, Lao and Khmer
    Font { regular: ("LeelawUI.ttf", 0), bold: ("LeelaUIb.ttf", 0), draws: |c| matches!(c, '\u{E00}'..='\u{EFF}' | '\u{1780}'..='\u{17FF}' | '\u{19E0}'..='\u{19FF}') },
    // The scripts of India and Sri Lanka
    Font { regular: ("Nirmala.ttc", 0), bold: ("Nirmala.ttc", 1), draws: is_indic },
    Font { regular: ("Nirmala.ttf", 0), bold: ("NirmalaB.ttf", 0), draws: is_indic },
    Font { regular: ("tahoma.ttf", 0), bold: ("tahomabd.ttf", 0), draws: |c| matches!(c, '\u{590}'..='\u{6FF}' | '\u{E00}'..='\u{E7F}') },
    Font { regular: ("mmrtext.ttf", 0), bold: ("mmrtextb.ttf", 0), draws: |c| matches!(c, '\u{1000}'..='\u{109F}' | '\u{A9E0}'..='\u{A9FF}' | '\u{AA60}'..='\u{AA7F}') },
    // Ethiopic and other scripts of Africa
    Font { regular: ("ebrima.ttf", 0), bold: ("ebrimabd.ttf", 0), draws: |c| matches!(c, '\u{7C0}'..='\u{7FF}' | '\u{1200}'..='\u{139F}' | '\u{2D30}'..='\u{2DDF}' | '\u{A500}'..='\u{A63F}' | '\u{AB00}'..='\u{AB2F}') },
    // Cherokee and Canadian syllables
    Font { regular: ("gadugi.ttf", 0), bold: ("gadugib.ttf", 0), draws: |c| matches!(c, '\u{13A0}'..='\u{167F}' | '\u{18B0}'..='\u{18FF}' | '\u{AB70}'..='\u{ABBF}') },
    Font { regular: ("himalaya.ttf", 0), bold: ("himalaya.ttf", 0), draws: |c| matches!(c, '\u{F00}'..='\u{FFF}') },
];
const REST: [Font; 6] = [
    // After the Chinese and Japanese ones: it has their characters too, as Korean writes them.
    Font { regular: ("malgun.ttf", 0), bold: ("malgunbd.ttf", 0), draws: is_hangul },
    // Rare Chinese characters
    Font { regular: ("simsunb.ttf", 0), bold: ("simsunb.ttf", 0), draws: |c| ('\u{20000}'..='\u{3FFFF}').contains(&c) },
    Font { regular: ("SimsunExtG.ttf", 0), bold: ("SimsunExtG.ttf", 0), draws: |c| ('\u{20000}'..='\u{3FFFF}').contains(&c) },
    // What is left, mostly symbols
    Font { regular: ("segoeui.ttf", 0), bold: ("segoeuib.ttf", 0), draws: |c| !is_cjk(c) && !is_hangul(c) },
    Font { regular: ("seguisym.ttf", 0), bold: ("seguisym.ttf", 0), draws: |c| !is_cjk(c) && !is_hangul(c) },
    Font { regular: ("seguiemj.ttf", 0), bold: ("seguiemj.ttf", 0), draws: |c| !is_cjk(c) && !is_hangul(c) },
];

fn is_han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}')
}

fn is_kana(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}')
}

/// Chinese characters, kana, and the punctuation and wide letters that go with them.
fn is_cjk(c: char) -> bool {
    is_han(c) || matches!(c, '\u{2E80}'..='\u{312F}' | '\u{3190}'..='\u{33FF}' | '\u{FE30}'..='\u{FE4F}' | '\u{FF00}'..='\u{FF9F}' | '\u{FFE0}'..='\u{FFEF}')
}

fn is_hangul(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{A960}'..='\u{A97F}' | '\u{AC00}'..='\u{D7FF}' | '\u{FFA0}'..='\u{FFDF}')
}

fn is_segoe(c: char) -> bool {
    matches!(c, '\u{370}'..='\u{7BF}' | '\u{860}'..='\u{8FF}' | '\u{10A0}'..='\u{10FF}' | '\u{1C80}'..='\u{1CBF}' | '\u{1E00}'..='\u{1FFF}' | '\u{2DE0}'..='\u{2DFF}' | '\u{A640}'..='\u{A69F}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFC}')
}

/// Whether this can be a letter that Inter doesn't have, and no symbol.
fn is_foreign(c: char) -> bool {
    c >= '\u{370}' && !matches!(c, '\u{2000}'..='\u{2BFF}' | '\u{E000}'..='\u{F8FF}' | '\u{FE00}'..='\u{FE0F}' | '\u{1F000}'..='\u{1FFFF}')
}

fn is_indic(c: char) -> bool {
    matches!(c, '\u{900}'..='\u{DFF}' | '\u{1CD0}'..='\u{1CFF}' | '\u{A8E0}'..='\u{A8FF}')
}

type Opened = HashMap<&'static str, Option<Arc<memmap2::Mmap>>>;

/// The file, without reading it: the system brings in the parts that are used.
fn open(file: &'static str) -> Option<Arc<memmap2::Mmap>> {
    static OPEN: parking_lot::Mutex<Option<Opened>> = parking_lot::Mutex::new(None);
    OPEN.lock().get_or_insert_default().entry(file).or_insert_with(|| {
        let windows = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let file = std::fs::File::open(windows.join("Fonts").join(file)).ok()?;
        // SAFETY: Windows doesn't let a file be cut or overwritten while it is mapped.
        unsafe { memmap2::Mmap::map(&file) }.ok().map(Arc::new)
    }).clone()
}

impl Font {
    /// For this family: bold where Inter is.
    fn faces(&self, family: &FontFamily) -> Vec<Face> {
        let bold = matches!(family, FontFamily::Name(name) if [theme::SEMIBOLD_FONT, theme::BOLD_FONT, theme::BRAND_FONT].contains(&name.as_ref()));
        if bold { vec![self.bold, self.regular] } else { vec![self.regular] }
    }
}

fn load(face: Face) -> Option<FontInsert> {
    Some(FontInsert::new(&format!("{}#{}", face.0, face.1), FontData::from_blob(open(face.0)?, face.1), vec![]))
}

impl FontProvider for &'static Font {
    fn font_for(&self, request: &FallbackRequest<'_>) -> Option<FontInsert> {
        request.cluster.chars().next().filter(|c| (self.draws)(*c))?;
        self.faces(request.family).into_iter().find_map(load)
    }
}

/// Whether the font is there and has this letter.
fn works(face: Face, c: char) -> bool {
    if open(face.0).is_none() {
        return false;
    }
    let only = move |_: &FallbackRequest<'_>| load(face);
    let mut fonts = Fonts::new(Default::default(), FontDefinitions::empty()).with_font_providers(vec![Arc::new(only)]);
    fonts.has_glyph(&FontId::proportional(14.0), c)
}

/// The fonts that the texts so far need, in the order of [`fonts`] and not in the order in
/// which the texts came: some have letters of other scripts too, in a shape that isn't
/// right there.
struct Needed {
    faces: Vec<Face>,
    japanese: bool,
}

impl FontProvider for Needed {
    fn fonts_for_family(&self, family: &FontFamily) -> Vec<FontInsert> {
        let wanted = |font: &Font| font.faces(family).into_iter().filter(|face| self.faces.contains(face)).find_map(load);
        fonts(self.japanese).filter_map(wanted).collect()
    }
}

/// The same character often looks different in Japanese and in Chinese, so the font of the
/// language on the screen is asked first.
fn fonts(japanese: bool) -> impl Iterator<Item = &'static Font> {
    let (first, second) = if japanese { (&JAPANESE, &CHINESE) } else { (&CHINESE, &JAPANESE) };
    ALPHABETS.iter().chain(first).chain(second).chain(&REST)
}

#[derive(Default)]
struct Scripts {
    japanese: bool,
    needed: Vec<Face>,
    /// Letters that have their font.
    known: HashSet<char>,
}

impl Scripts {
    fn install(&self, ctx: &Context) {
        let needed: Arc<dyn FontProvider> = Arc::new(Needed { faces: self.needed.clone(), japanese: self.japanese });
        ctx.set_font_providers(std::iter::once(needed).chain(fonts(self.japanese).map(|font| Arc::new(font) as Arc<dyn FontProvider>)).collect());
    }
}

/// Which of the two the text on the screen is. None if there is too little to tell.
fn is_japanese(kana: usize, han: usize) -> Option<bool> {
    // Chinese has kana only in a borrowed word, and a name can be Japanese without any.
    let mostly = kana * 8 >= han;
    (kana > 0 && mostly || han >= 20).then_some(mostly)
}

fn letters(shape: &Shape, each: &mut impl FnMut(char)) {
    match shape {
        Shape::Vec(shapes) => shapes.iter().for_each(|s| letters(s, each)),
        Shape::Text(t) if !t.galley.text().is_ascii() => t.galley.text().chars().filter(|c| is_foreign(*c)).for_each(each),
        _ => {}
    }
}

impl egui::Plugin for Scripts {
    fn debug_name(&self) -> &'static str {
        "scripts"
    }

    fn output_hook(&mut self, ctx: &Context, output: &mut FullOutput) {
        let (mut kana, mut han, mut new) = (0, 0, HashSet::new());
        output.shapes.iter().for_each(|s| letters(&s.shape, &mut |c| {
            kana += usize::from(is_kana(c));
            han += usize::from(is_han(c));
            if !self.known.contains(&c) {
                new.insert(c);
            }
        }));
        let japanese = is_japanese(kana, han).unwrap_or(self.japanese);
        let mut changed = japanese != self.japanese;
        if changed {
            self.japanese = japanese;
            new.extend(self.known.drain().filter(|c| is_cjk(*c)));
        }
        for c in new {
            self.known.insert(c);
            for font in fonts(japanese).filter(|font| (font.draws)(c)) {
                if self.needed.contains(&font.regular) {
                    break;
                }
                if works(font.regular, c) {
                    self.needed.push(font.regular);
                    if works(font.bold, c) {
                        self.needed.push(font.bold);
                    }
                    changed = true;
                    break;
                }
            }
        }
        if changed {
            self.install(ctx);
        }
    }
}

pub fn install(ctx: &Context) {
    let scripts = Scripts::default();
    scripts.install(ctx);
    ctx.add_plugin(scripts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_on_the_screen_decides() {
        assert_eq!(is_japanese(0, 0), None);
        assert_eq!(is_japanese(0, 4), None, "a name can be either");
        assert_eq!(is_japanese(3, 2), Some(true));
        assert_eq!(is_japanese(0, 40), Some(false));
        assert_eq!(is_japanese(1, 200), Some(false), "a borrowed の");
    }

    #[test]
    fn a_font_that_is_not_there_is_no_problem() {
        static GONE: Font = Font { regular: ("not-there.ttf", 0), bold: ("not-there.ttf", 0), draws: |_| true };
        assert!((&GONE).font_for(&FallbackRequest { cluster: "日", family: &FontFamily::Proportional }).is_none());
        let ctx = Context::default();
        ctx.set_font_providers(vec![Arc::new(&GONE)]);
        ctx.run_ui(Default::default(), |ui| {
            ui.label("日本 and more");
        }).textures_delta.clear();
    }

    #[test]
    fn a_missing_letter_gets_its_font() {
        for (family, letter, font) in [
            (FontFamily::Proportional, 'я', "segoeui.ttf#0"),
            (FontFamily::Name(theme::SEMIBOLD_FONT.into()), 'я', "segoeuib.ttf#0"),
            (FontFamily::Proportional, '한', "malgun.ttf#0"),
            (FontFamily::Name(theme::SEMIBOLD_FONT.into()), '한', "malgunbd.ttf#0"),
            (FontFamily::Proportional, 'ก', "LeelawUI.ttf#0"),
            (FontFamily::Proportional, 'ह', "Nirmala"),
            (FontFamily::Proportional, 'م', "segoeui.ttf#0"),
            (FontFamily::Proportional, 'ש', "segoeui.ttf#0"),
            (FontFamily::Proportional, '中', "msyh.ttc#1"),
        ] {
            let ctx = Context::default();
            theme::install_fonts_and_theme(&ctx);
            let mut has = false;
            ctx.run_ui(Default::default(), |ui| {
                has = ui.ctx().fonts_mut(|f| f.has_glyph(&egui::FontId::new(14.0, family.clone()), letter));
                let names = ui.ctx().fonts_mut(|f| f.characters(&family).get(&letter).cloned().unwrap_or_default());
                assert!(names[0].starts_with(font), "{letter}: {names:?}");
            }).textures_delta.clear();
            assert!(has, "{letter}");
        }
    }
}
