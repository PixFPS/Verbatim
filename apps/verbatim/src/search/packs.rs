//! Word packs as synonyms: a search for a name also finds how it was misheard.
use super::text;
use std::{collections::HashMap, path::Path};
use crate::speech_core::wordpacks::WordPack;

#[derive(Debug, Default)]
pub(super) struct Synonyms {
    /// Every way to write one name, as words. The correct one comes first.
    pub groups: Vec<Vec<Vec<String>>>,
    find: HashMap<Vec<String>, Vec<usize>>,
    /// Words in the longest spelling.
    pub longest: usize,
}

impl Synonyms {
    /// Reads every pack in these folders. Unreadable packs are left out: search works
    /// without them, and Word Packs shows what is wrong with them.
    pub fn load<'a>(folders: impl IntoIterator<Item = &'a Path>) -> Self {
        let mut all = Self::default();
        for folder in folders {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
                    if let Some(pack) = std::fs::read_to_string(&path).ok().and_then(|raw| WordPack::from_json(&raw).ok()) {
                        all.add(&pack);
                    }
                }
            }
        }
        all
    }

    fn add(&mut self, pack: &WordPack) {
        for word in &pack.words {
            let mut group: Vec<Vec<String>> = Vec::new();
            for spelling in std::iter::once(&word.word).chain(&word.heard_as) {
                let words = text::words(spelling);
                if !words.is_empty() && !group.contains(&words) {
                    group.push(words);
                }
            }
            if group.len() < 2 || self.groups.contains(&group) {
                continue;
            }
            for words in &group {
                self.longest = self.longest.max(words.len());
                self.find.entry(words.clone()).or_default().push(self.groups.len());
            }
            self.groups.push(group);
        }
    }

    pub fn of(&self, words: &[String]) -> &[usize] {
        self.find.get(words).map_or(&[], Vec::as_slice)
    }
}
