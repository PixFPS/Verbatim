//! Second round, on 69b3589: who said what, with voices renamed, added and merged in three copies.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

struct Random(u64);
impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % n
    }
}

/// `P7 r12` is person 7, whatever the name was changed to since.
fn person(name: &str) -> usize {
    name.strip_prefix('P').and_then(|n| n.split(' ').next()).and_then(|n| n.parse().ok()).unwrap_or(usize::MAX)
}

/// Every line of a project is said by someone whom somebody chose for that line. A person merged into another counts as that one.
#[test]
fn no_line_is_ever_given_to_someone_nobody_chose() {
    histories(false);
}

/// The same with a third copy from before this version. It saves whatever it has, and drops
/// what it doesn't know, such as which voice is which.
#[test]
fn no_line_is_given_to_someone_nobody_chose_beside_an_older_version() {
    histories(true);
}

fn histories(old: bool) {
    let seeds: u64 = std::env::var("SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(100);
    // So that several processes can share the work.
    let first: u64 = std::env::var("FIRST_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let all: Vec<_> = std::thread::scope(|s| {
        let all: Vec<_> = (0..16).map(|part| s.spawn(move || (0..seeds).filter(|x| x % 16 == part).map(|seed| history(first + seed, old)).collect::<Vec<_>>())).collect();
        all.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    let bad: Vec<_> = all.iter().filter_map(|r| r.as_ref().err()).collect();
    assert!(bad.is_empty(), "{} of {seeds} histories, the shortest:\n{}", bad.len(), bad.iter().min_by_key(|b| b.len()).unwrap());
    let (saves, asked) = all.iter().flatten().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    println!("{seeds} histories, {saves} saves, asked {asked} times");
}

/// Returns how often it saved and how often it asked.
fn history(seed: u64, old: bool) -> std::result::Result<(usize, usize), String> {
    let (mut saves, mut asked) = (0, 0);
    let mut random = Random((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    let mut p = Project::new_empty("call".into());
    p.names = (0..4).map(|i| format!("P{i} r0")).collect();
    p.rows = (0..10).map(|i| TranscriptRow { start: i as f64 * 3.0, end: i as f64 * 3.0 + 2.0, text: format!("#base{i}"), speaker: i % 4, source: "audio".into(), needs_review: false, words: vec![] }).collect();
    p.expected_speakers = 4;
    p.save_to(&path).unwrap();
    let mut chosen: BTreeSet<(u64, usize)> = p.rows.iter().map(|r| (r.start as u64, person(&p.names[r.speaker]))).collect();
    let mut into: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut people = 4;
    let mut copies: Vec<Project> = (0..3).map(|_| Project::load(&path).unwrap()).collect();
    let mut log = vec![];
    for step in 0..24 {
        let who = random.below(3);
        let c = &mut copies[who];
        for _ in 0..1 + random.below(3) {
            if c.rows.is_empty() { break }
            let (row, voice) = (random.below(c.rows.len()), random.below(c.names.len()));
            let line = c.rows[row].start as u64;
            match random.below(7) {
                0 => { c.rows[row].text = format!("#{step}"); log.push(format!("{who}: line {line} says #{step}")); }
                1 | 2 => { c.rows[row].speaker = voice; chosen.insert((line, person(&c.names[voice]))); log.push(format!("{who}: line {line} to {}", c.names[voice])); }
                3 => { let name = format!("P{} r{step}", person(&c.names[voice])); log.push(format!("{who}: {} is now {name}", c.names[voice])); c.names[voice] = name; }
                4 => {
                    c.names.push(format!("P{people} r{step}"));
                    c.expected_speakers = c.expected_speakers.max(c.names.len());
                    c.rows[row].speaker = c.names.len() - 1;
                    chosen.insert((line, people));
                    log.push(format!("{who}: line {line} to the new P{people}"));
                    people += 1;
                }
                5 if c.names.len() > 2 => {
                    let to = random.below(c.names.len());
                    if to != voice {
                        into.entry(person(&c.names[voice])).or_default().insert(person(&c.names[to]));
                        log.push(format!("{who}: {} merged into {}", c.names[voice], c.names[to]));
                        // As the app does it, or as something else may.
                        if seed % 2 == 0 { c.names.remove(voice); } else { c.names.merge(voice, to); }
                        let target = to - usize::from(to > voice);
                        for r in &mut c.rows {
                            r.speaker = if r.speaker == voice { target } else { r.speaker - usize::from(r.speaker > voice) };
                        }
                        c.expected_speakers = c.names.len();
                    }
                }
                6 if c.rows.len() > 3 => { c.rows.remove(row); log.push(format!("{who}: line {line} deleted")); }
                _ => {}
            }
        }
        if random.below(4) == 0 { continue }
        if old && who == 2 {
            fs::write(&path, serde_json::to_string(c).unwrap()).unwrap();
            log.push("2, the old version: saved".into());
            if random.below(4) == 0 { *c = Project::load(&path).unwrap(); }
            else if random.below(4) == 0 {
                // Someone else saves first, and then the old version opens that.
                copies[0].save().unwrap();
                if copies[0].other_version.is_some() { copies[0] = Project::load(&path).unwrap(); }
                copies[2] = Project::load(&path).unwrap();
                log.push("2, the old version: opened again after 0 saved".into());
            }
            continue;
        }
        saves += 1;
        let did = c.save().unwrap();
        log.push(format!("{who}: saved, {did:?}"));
        if c.other_version.is_some() {
            asked += 1;
            if random.below(2) == 0 { c.swap_versions().unwrap(); log.push(format!("{who}: chose mine")); } else { *c = Project::load(&path).unwrap(); log.push(format!("{who}: chose the other")); }
        }
        for r in &c.rows {
            let said_by = person(&c.names[r.speaker]);
            let line = r.start as u64;
            // Everyone chosen for the line, and whoever they were merged into.
            let mut fine: BTreeSet<usize> = chosen.iter().filter(|x| x.0 == line).map(|x| x.1).collect();
            loop {
                let more: BTreeSet<usize> = fine.iter().filter_map(|p| into.get(p)).flatten().copied().filter(|p| !fine.contains(p)).collect();
                if more.is_empty() { break }
                fine.extend(more);
            }
            if !fine.contains(&said_by) {
                return Err(format!("seed {seed}: line {line} is said by {}, whom nobody chose for it\n{}", c.names[r.speaker], log.join("\n")));
            }
        }
        // A person is never there twice.
        let mut seen = BTreeSet::new();
        if let Some(twice) = c.names.iter().find(|n| !seen.insert(person(n))) {
            return Err(format!("seed {seed}: {twice} is there twice: {:?}\n{}", c.names, log.join("\n")));
        }
    }
    Ok((saves, asked))
}

/// The other copy merged Bo into Cy and gave a line to someone new, so it has as many voices as
/// before with other numbers. This copy merges Ann into Cy. Ann's lines end up being Di's.
#[test]
fn merging_a_voice_after_the_other_copy_merged_and_added_one_gives_nobody_elses_lines_away() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    let mut p = Project::new_empty("call".into());
    p.names = ["Ann", "Bo", "Cy", "Di"].map(String::from).into();
    p.rows = (0..8).map(|i| TranscriptRow { start: i as f64 * 3.0, end: i as f64 * 3.0 + 2.0, text: format!("line {i}"), speaker: i % 4, source: "audio".into(), needs_review: false, words: vec![] }).collect();
    p.save_to(&path).unwrap();
    let (mut one, mut two) = (Project::load(&path).unwrap(), Project::load(&path).unwrap());
    let merge = |p: &mut Project, from: usize, to: usize| {
        p.names.remove(from);
        for r in &mut p.rows {
            r.speaker = if r.speaker == from { to - usize::from(to > from) } else { r.speaker - usize::from(r.speaker > from) };
        }
    };
    merge(&mut two, 1, 2);
    two.names.push("Eve".into());
    two.rows[7].speaker = 3;
    two.save().unwrap();
    merge(&mut one, 0, 2);
    let done = one.save().unwrap();
    if one.other_version.is_some() {
        return; // Asking is fine.
    }
    let said_by = one.names[one.rows[0].speaker].clone();
    assert_eq!(said_by, "Cy", "{done:?} without asking: Ann's lines, merged into Cy, are now {said_by}'s");
}

/// The other copy merged Di, the last voice, into Bo and gave line 0 to someone new, Eve, who
/// has Di's number now. This copy gave line 1 to Di. That line ends up being Eve's.
#[test]
fn a_new_voice_with_the_number_of_a_merged_one_is_not_taken_for_a_rename() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("call.verbatim.json");
    let mut p = Project::new_empty("call".into());
    p.names = ["Ann", "Bo", "Cy", "Di"].map(String::from).into();
    p.rows = (0..8).map(|i| TranscriptRow { start: i as f64 * 3.0, end: i as f64 * 3.0 + 2.0, text: format!("line {i}"), speaker: i % 4, source: "audio".into(), needs_review: false, words: vec![] }).collect();
    p.save_to(&path).unwrap();
    let (mut one, mut two) = (Project::load(&path).unwrap(), Project::load(&path).unwrap());
    two.names.pop();
    two.rows.iter_mut().filter(|r| r.speaker == 3).for_each(|r| r.speaker = 1);
    two.names.push("Eve".into());
    two.rows[0].speaker = 3;
    two.save().unwrap();
    one.rows[1].speaker = 3;
    let done = one.save().unwrap();
    if one.other_version.is_some() {
        return; // Asking is fine.
    }
    let said_by = one.names[one.rows[1].speaker].clone();
    assert_ne!(said_by, "Eve", "{done:?} without asking: the line was given to Di, and nobody ever gave it to Eve");
}
