//! How words are compared. Text is cut into words without case, accents or apostrophes,
//! and the index stores exactly these words, so the page can mark what the index found.
use icu_normalizer::DecomposingNormalizerBorrowed;
use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Token {
    pub text: String,
    /// Bytes of the original text.
    pub at: Range<usize>,
}

/// Accents that sit on a letter. Vowel signs of other scripts are letters in their own right.
fn accent(c: char) -> bool {
    matches!(c as u32, 0x300..=0x36f | 0x483..=0x489 | 0x591..=0x5c7 | 0x64b..=0x652 | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff | 0x20d0..=0x20ff | 0xfe20..=0xfe2f)
}

/// Written without spaces, so every character is a word and longer words are phrases.
fn unspaced(c: char) -> bool {
    matches!(c as u32,
        0x0e00..=0x0eff | 0x1000..=0x109f | 0x1780..=0x17ff | 0x3040..=0x30ff | 0xff66..=0xff9f | 0x3400..=0x4dbf
        | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x3ffff)
}

/// Marks that belong to the character before them, such as Thai vowels.
fn joins(c: char) -> bool {
    matches!(c as u32, 0x0e31 | 0x0e34..=0x0e3a | 0x0e47..=0x0e4e | 0x3099 | 0x309a | 0x200c | 0x200d | 0xff9e | 0xff9f)
}

/// The half-width voicing marks of Japanese are written after the character, and mean the
/// same as the usual ones.
fn usual_mark(c: char) -> char {
    match c {
        '\u{ff9e}' => '\u{3099}',
        '\u{ff9f}' => '\u{309a}',
        c => c,
    }
}

fn special(c: char) -> Option<&'static str> {
    Some(match c {
        'ß' => "ss",
        'æ' => "ae",
        'œ' => "oe",
        'ø' => "o",
        'đ' | 'ð' => "d",
        'ł' => "l",
        'ı' => "i",
        'þ' => "th",
        // At the end of a Greek word. In capitals there is only one.
        'ς' => "σ",
        _ => return None,
    })
}

pub(super) fn tokens(text: &str) -> Vec<Token> {
    let nfkd = DecomposingNormalizerBorrowed::new_nfkd();
    let mut out: Vec<Token> = Vec::with_capacity(text.len() / 5 + 1);
    // Whether the next character continues the last word.
    let mut open = false;
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        if c.is_ascii_alphanumeric() {
            push(&mut out, &mut open, i..end, |s| s.push(c.to_ascii_lowercase()));
        } else if matches!(c, '\'' | '’' | 'ʼ' | '`' | '´') {
            // "don't" is one word, 'quoted' has no apostrophe.
            open = open && text[end..].chars().next().is_some_and(char::is_alphanumeric);
        } else if c.is_ascii() {
            open = false;
        } else if accent(c) || joins(c) {
            if open || joins(c) && out.last().is_some_and(|t| t.at.end == i) {
                let last = out.last_mut().unwrap();
                last.at.end = end;
                if !accent(c) {
                    last.text.push(usual_mark(c));
                }
            }
        } else if c.is_alphanumeric() {
            let alone = unspaced(c);
            open = open && !alone;
            push(&mut out, &mut open, i..end, |s| {
                for l in c.to_lowercase() {
                    match special(l) {
                        Some(plain) => s.push_str(plain),
                        None => s.extend(nfkd.normalize_iter(std::iter::once(l)).filter(|c| !accent(*c) && !c.is_whitespace())),
                    }
                }
            });
            open = !alone;
        } else {
            open = false;
        }
    }
    out.retain(|t| !t.text.is_empty());
    out
}

fn push(out: &mut Vec<Token>, open: &mut bool, at: Range<usize>, add: impl FnOnce(&mut String)) {
    if !*open {
        out.push(Token { text: String::with_capacity(8), at: at.start..at.start });
        *open = true;
    }
    let last = out.last_mut().unwrap();
    last.at.end = at.end;
    add(&mut last.text);
}

pub(super) fn words(text: &str) -> Vec<String> {
    tokens(text).into_iter().map(|t| t.text).collect()
}

pub(super) fn fold(text: &str) -> String {
    words(text).join(" ")
}

/// Typos a word of this length may have. Short words turn into each other too easily.
pub(super) fn typos(len: usize) -> usize {
    match len {
        0..=3 => 0,
        4..=7 => 1,
        _ => 2,
    }
}

/// Edits (a swap of neighbours counts as one) between `a` and `b`, or with `prefix` the
/// best start of `b`. `None` above `max`.
pub(super) fn distance(a: &[char], b: &[char], prefix: bool, max: usize) -> Option<usize> {
    if a.len() > b.len() + max || !prefix && b.len() > a.len() + max {
        return None;
    }
    let b = &b[..b.len().min(a.len() + max)];
    let (mut before, mut above): (Vec<usize>, Vec<usize>) = (Vec::new(), (0..=b.len()).collect());
    for i in 1..=a.len() {
        let mut row = Vec::with_capacity(b.len() + 1);
        row.push(i);
        for j in 1..=b.len() {
            let mut d = (above[j] + 1).min(row[j - 1] + 1).min(above[j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(before[j - 2] + 1);
            }
            row.push(d);
        }
        if row.iter().min().is_some_and(|m| *m > max) {
            return None;
        }
        (before, above) = (above, row);
    }
    let d = if prefix { *above.iter().min()? } else { above[b.len()] };
    (d <= max).then_some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_accents_and_apostrophes_do_not_matter() {
        assert_eq!(fold("Über die STRASSE, Straße"), "uber die strasse strasse");
        assert_eq!(fold("Don't, don’t 'quoted' Priya's"), "dont dont quoted priyas");
        assert_eq!(fold("Cafe\u{301} CAFÉ ＡＢＣ Łódź Ærø"), "cafe cafe abc lodz aero");
        assert_eq!(fold("5-4 on Queen's_Road"), "5 4 on queens road");
        assert_eq!(fold("我们去丽江 ok"), "我 们 去 丽 江 ok");
        assert_eq!(fold("Привет, Йод"), "привет иод");
        assert_eq!(fold("Μάϊα"), fold("μαια"));
        assert_eq!(fold("ΔΡΟΜΟΣ"), fold("δρόμος"));
        assert_eq!(fold("ｹﾞﾝｼﾞﾂ ﾊﾟｰﾃｨｰ"), fold("ゲンジツ パーティー"));
        assert_eq!(fold(" \u{301}… —"), "");
    }

    #[test]
    fn words_know_where_they_were() {
        let text = "Über O'Brien's 丽江 cafe\u{301}!";
        let found: Vec<_> = tokens(text).into_iter().map(|t| &text[t.at]).collect();
        assert_eq!(found, ["Über", "O'Brien's", "丽", "江", "cafe\u{301}"]);
    }

    #[test]
    fn small_typos() {
        let d = |a: &str, b: &str, prefix| {
            let (a, b): (Vec<_>, Vec<_>) = (a.chars().collect(), b.chars().collect());
            distance(&a, &b, prefix, 2)
        };
        assert_eq!(d("lijang", "lijiang", false), Some(1));
        assert_eq!(d("ljiiang", "lijiang", false), Some(1));
        assert_eq!(d("ijl", "ilj", false), Some(1));
        assert_eq!(d("martnia", "martina", false), Some(1));
        assert_eq!(d("lijagn", "lijiang", true), Some(2));
        assert_eq!(d("lijo", "lijiangmarket", true), Some(1));
        assert_eq!(d("lijo", "lijiangmarket", false), None);
        assert_eq!(d("abcdef", "zzz", false), None);
    }
}
