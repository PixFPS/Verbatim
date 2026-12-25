//! People the app can recognize. This page suggests names and never applies one itself. What
//! happens after a transcription is in [`voices::name_known`].
mod forget;
mod places;
#[cfg(test)]
mod tests;

pub use places::Places;

use crate::ext::{Extension, Host};
use crate::job::{Job, Progress};
use crate::own_file::{self, Found, clean, save_ours};
use crate::project::Project;
use crate::spec::app_name;
use crate::theme::{self, INK, YELLOW, muted, primary_button, secondary_button, semibold};
use crate::ui::components::{self, count};
use crate::ui::follow;
use crate::ui::later::Later;
use crate::ui::page::{card, name as cut_name, problem, progress, row, scroll};
use crate::voices::{self, Suggestion, Voices};
use anyhow::{Context, Result};
use egui::{Label, RichText, Ui, vec2};
use std::{collections::BTreeSet, fs, path::{Path, PathBuf}, sync::Arc, time::{Duration, Instant}};

enum Done {
    /// The voice by its id in the project, and the name it had then.
    Learned { voice: String, name: String, print: Vec<f32>, known: Voices },
    Matched(Vec<Suggestion>),
}
/// Suggestions fit only the project and speaker split they were made for.
pub type Origin = (PathBuf, u64);
pub struct KnownVoices {
    file: PathBuf,
    places: places::Keeper,
    follow: follow::Follow,
    voices: Voices,
    job: Option<(Origin, Job<Done>)>,
    /// A voiceprint that is finished, and the name its voice has by now.
    naming: Option<(Learned, Later<Result<String>>)>,
    #[doc(hidden)]
    pub found: Option<(Origin, Vec<Suggestion>)>,
    forgetting: Option<String>,
    /// Deletes what else the app keeps of forgotten voices.
    clearing: Option<Clearing>,
    /// Where something of a forgotten voice may be left.
    left: Vec<Left>,
    /// Whether what was left before the last start was read.
    knows_left: bool,
    /// When to try those again, and how long to wait after that.
    next: (Instant, Duration),
    error: Option<String>,
    /// How high the notes at the bottom of the page are.
    notes: f32,
    /// Why the voices file can't be read. Then nothing overwrites it.
    unread: Option<Unread>,
}

struct Unread {
    text: String,
    /// What someone can do about it, and the details. Without that, it goes by itself.
    help: Option<(String, String)>,
}

struct Learned {
    print: Vec<f32>,
    /// The name when someone asked for it, and whom the app knew then.
    name: String,
    known: Voices,
}

struct Clearing {
    /// By the id of [`Left`], where something still is.
    news: Job<Vec<(String, forget::Left)>>,
    /// The first try for someone. Closing the app waits for it, so they are gone at once.
    first: bool,
    ids: Vec<String>,
    ended: std::sync::mpsc::Receiver<()>,
}

struct Left {
    /// The one in the note.
    id: String,
    /// Nobody has begun to look yet. More people can be forgotten while the app looks for others.
    fresh: bool,
    /// It was looked at everywhere at least once.
    tried: bool,
    /// Not known any more after a restart.
    voice: Option<Arc<forget::Voice>>,
    places: forget::Left,
}

#[doc(hidden)]
pub fn origin(p: &Project) -> Origin {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    for r in &p.rows {
        (r.speaker, r.start.to_bits(), &r.source).hash(&mut h);
    }
    (p.path.clone().unwrap_or_default(), h.finish())
}

impl KnownVoices {
    /// With the list in this folder, which other apps may use too. `app` is this one's name for a
    /// file, see [`AppSpec::slug`](crate::AppSpec::slug).
    pub fn new(dir: PathBuf, app: String) -> Self {
        let mut k = Self {
            file: dir.join(voices::FILE), places: places::Keeper::new(dir, app), follow: Default::default(), voices: Voices::new(), job: None, naming: None, found: None, forgetting: None, clearing: None,
            left: vec![], knows_left: false, next: (Instant::now(), follow::EVERY), unread: None, error: None, notes: 0.,
        };
        k.read_again();
        k
    }
    /// Another copy of the app may have learned or forgotten someone, or another app.
    fn read_again(&mut self) {
        if !self.follow.changed(std::slice::from_ref(&self.file)) {
            return;
        }
        self.unread = None;
        match own_file::glance(&self.file) {
            Found::Here(v) => self.take_over(v),
            Found::Missing => self.take_over(Voices::new()),
            Found::Damaged(e) => {
                let why = format!("{e:#}");
                let (text, help) = if why.contains(voices::NEWER) {
                    ("Your known voices can't be read, because a newer version saved them.", format!("Nothing in there was changed. Update {} to see them again.", app_name()))
                } else {
                    ("Your known voices can't be read, because the file is damaged.", "Nothing in there was changed. If you have a copy of voices.json, put it into the folder in place of the damaged one. Or delete the damaged one to start over. Then nobody is known any more, so remember the voices again from your projects.".into())
                };
                self.unread = Some(Unread { text: text.into(), help: Some((help, why)) });
                self.found = None;
            }
            Found::Busy(_) => {
                self.unread = Some(Unread { text: "Another program is using your known voices. They show up again as soon as it is done.".into(), help: None });
                self.follow.again();
            }
        }
    }
    fn take_over(&mut self, next: Voices) {
        // Nobody who was just forgotten is suggested any more.
        if let Some((_, found)) = &mut self.found {
            found.retain(|m| next.contains_key(&m.name) || !self.voices.contains_key(&m.name));
        }
        self.voices = next;
    }
    /// Suggestions for `p` that are still open: the speaker has no name yet.
    #[doc(hidden)]
    pub fn suggestions(&self, p: &Project) -> Vec<Suggestion> {
        let Some((at, found)) = &self.found else { return vec![] };
        if found.is_empty() || *at != origin(p) {
            return vec![];
        }
        let used = |name: &str| p.names.iter().any(|n| voices::same_name(n, name));
        found.iter().filter(|m| p.is_unnamed(m.speaker) && !used(&m.name)).cloned().collect()
    }
    /// Applies a change only once it is on disk.
    #[doc(hidden)]
    pub fn change(&mut self, edit: impl FnOnce(&mut Voices)) -> Result<()> {
        // The list may be the first thing in there.
        fs::create_dir_all(self.dir()).context("Saving your known voices")?;
        // Whom another copy has learned or forgotten meanwhile stays so.
        let _held = crate::project::Lock::take(&self.file).context("Saving your known voices")?;
        let mut next = voices::load(&self.file)?;
        edit(&mut next);
        save_ours(&self.file, &next)?;
        self.unread = None;
        self.take_over(next);
        Ok(())
    }
    /// Forgets a voice everywhere: here, in the open suggestions and in the voiceprints kept
    /// beside the projects of every app with this list.
    #[doc(hidden)]
    pub fn forget(&mut self, name: &str, ctx: &egui::Context) -> Result<()> {
        fs::create_dir_all(self.dir()).context("Saving your known voices")?;
        // First the note. If the app ends at any moment from here on, the next start goes on.
        let (id, places) = (uuid::Uuid::new_v4().simple().to_string(), forget::everywhere(&self.places.known));
        forget::note(self.dir(), &id, &places).context("Noting where to look for the voice")?;
        let mut print = Ok(None);
        let print = match self.change(|v| print = v.forget(name)).and(print) {
            Ok(print) => print,
            Err(e) => {
                let _ = forget::shorten(self.dir(), &id, &vec![]);
                return Err(e);
            }
        };
        clean(self.dir(), true);
        // It may be learning or looking for this voice.
        self.job = None;
        self.naming = None;
        let (print, model) = print.unwrap_or_default();
        let voice = forget::Voice { name: name.into(), print, model };
        self.left.push(Left { id, fresh: true, tried: false, voice: Some(Arc::new(voice)), places });
        // Otherwise it is their turn when the running search is done.
        if self.clearing.is_none() {
            self.clear(ctx);
        }
        Ok(())
    }
    fn dir(&self) -> &Path {
        self.file.parent().unwrap_or(Path::new(""))
    }
    /// Looks for forgotten voices wherever something may be left of them, first for new ones.
    fn clear(&mut self, ctx: &egui::Context) {
        let first = self.left.iter().any(|l| l.fresh);
        let (tell, ended) = std::sync::mpsc::channel::<()>();
        let (ctx, known) = (ctx.clone(), self.places.known.clone());
        let todo: Vec<_> = self.left.iter().filter(|l| l.fresh || !first).map(|l| (l.id.clone(), l.voice.clone(), l.places.clone())).collect();
        let ids = todo.iter().map(|t| t.0.clone()).collect();
        let news = Job::start(move || ctx.request_repaint(), move |_| {
            // Dropped at the end, whatever happens.
            let _tell = tell;
            Ok(todo.into_iter().map(|(id, voice, places)| {
                let left = forget::clear(places, &known, voice.as_deref());
                // If that fails, the next start looks once more than it has to.
                let _ = forget::shorten(&known.dir, &id, &left);
                (id, left)
            }).collect())
        });
        self.clearing = Some(Clearing { news, first, ids, ended });
    }
    /// For a while. What isn't done by then is in the note.
    fn finish_clearing(&mut self) {
        let end = Instant::now() + Duration::from_secs(20);
        let running = self.clearing.take();
        for left in &mut self.left {
            left.fresh &= !running.as_ref().is_some_and(|c| c.ids.contains(&left.id));
        }
        if self.left.iter().any(|l| l.fresh) {
            self.clear(&egui::Context::default());
        }
        for c in running.into_iter().chain(self.clearing.take()).filter(|c| c.first) {
            let _ = c.ended.recv_timeout(end.saturating_duration_since(Instant::now()));
        }
        self.left.iter_mut().for_each(|l| l.fresh = false);
    }
    /// Goes on with what is left of forgotten voices until nothing is.
    fn poll_left(&mut self, status: &mut String, ctx: &egui::Context) {
        if !self.knows_left {
            match forget::left_before(self.dir()) {
                Found::Here(notes) => {
                    let before = notes.into_iter().filter(|(id, _)| self.left.iter().all(|l| l.id != *id));
                    let before: Vec<_> = before.map(|(id, places)| Left { id, fresh: false, tried: false, voice: None, places }).collect();
                    self.left.extend(before);
                    self.knows_left = true;
                }
                Found::Missing | Found::Damaged(_) => self.knows_left = true,
                Found::Busy(_) => ctx.request_repaint_after(follow::EVERY),
            }
        }
        if let Some(result) = self.clearing.as_ref().and_then(|c| c.news.poll()) {
            let Some(Clearing { first, ids, .. }) = self.clearing.take() else { return };
            for left in self.left.iter_mut().filter(|l| ids.contains(&l.id)) {
                (left.fresh, left.tried) = (false, true);
            }
            match result {
                Ok(now) => {
                    for (id, places) in now {
                        // Not of someone for whom Stop Trying was chosen meanwhile.
                        self.left.iter_mut().filter(|l| l.id == id).for_each(|l| l.places.clone_from(&places));
                    }
                    let (left, done): (Vec<_>, Vec<_>) = std::mem::take(&mut self.left).into_iter().partition(|l| !l.places.is_empty());
                    self.left = left;
                    let names: Vec<_> = done.iter().filter_map(|l| Some(l.voice.as_ref()?.name.as_str())).collect();
                    match &names[..] {
                        [] if done.is_empty() => {}
                        [] => *status = "Deleted what was left of a voice you forgot.".into(),
                        [name] => *status = format!("Forgot the voice of {name}."),
                        _ => *status = format!("Forgot the voices of {}.", names.join(", ")),
                    }
                }
                Err(e) => self.error = Some(format!("{e:#}")),
            }
            let pause = if first { follow::EVERY } else { (self.next.1 * 2).min(Duration::from_secs(30)) };
            self.next = (Instant::now() + pause, pause);
        }
        if self.left.is_empty() || self.clearing.is_some() {
            return;
        }
        if self.left.iter().any(|l| l.fresh) || Instant::now() >= self.next.0 {
            self.clear(ctx);
        } else {
            ctx.request_repaint_after(self.next.0 - Instant::now());
        }
    }
    /// What comes and goes, at the bottom of the page, so the list above it stays where it is.
    /// Returns the place that is left for it.
    fn show_notes(&mut self, ui: &mut Ui) -> egui::Rect {
        const GAP: f32 = 12.;
        let page = ui.available_rect_before_wrap();
        // Many or long ones are scrolled.
        let most = (page.height() * 0.5).round();
        let height = self.notes.min(most);
        // As in the list: nothing moves when a scroll bar comes.
        let width = page.width() - ui.spacing().scroll.allocated_width();
        let place = egui::Rect::from_min_max(egui::pos2(page.left(), page.bottom() - height), page.max);
        let mut below = ui.new_child(egui::UiBuilder::new().id_salt("notes").max_rect(place));
        let shown = egui::ScrollArea::vertical().id_salt("known_voices_notes").max_height(most).min_scrolled_height(0.).auto_shrink([false, true]).show(&mut below, |ui| {
            let top = ui.cursor().top();
            ui.set_max_width(width);
            if let Some((_, job)) = &self.job {
                card(ui, |ui| progress(ui, job.status()));
            }
            let unread = self.unread.as_ref().filter(|_| !self.shows_only_why()).map(|u| &u.text);
            if let Some(e) = self.error.iter().chain(unread).next() {
                problem(ui, e);
            }
            self.show_left(ui);
            ui.min_rect().bottom() - top
        });
        let height = shown.inner.max(0.).ceil();
        if height != self.notes {
            self.notes = height;
            // Drawn anew before anyone sees it.
            ui.ctx().request_discard("the notes below the known voices changed");
        }
        let taken = if height > 0. { height.min(most) + GAP } else { 0. };
        egui::Rect::from_min_max(page.min, egui::pos2(page.right(), page.bottom() - taken))
    }
    /// Whether there is no list to show because it can't be read.
    fn shows_only_why(&self) -> bool {
        self.unread.as_ref().is_some_and(|u| u.help.is_some() || self.voices.is_empty())
    }
    /// Instead of the list, which isn't empty only because nobody can read it.
    fn show_why(&mut self, ui: &mut Ui) {
        let Some(unread) = &self.unread else { return };
        problem(ui, &unread.text);
        let Some((help, details)) = &unread.help else { return };
        ui.add(Label::new(muted(help)).wrap()).on_hover_text(details);
        ui.add_space(12.);
        if ui.add(secondary_button("Open Folder")).clicked() {
            if let Err(e) = crate::open_folder(self.dir()) {
                self.error = Some(format!("The folder can't be opened. {e}"));
            }
        }
    }
    /// Damages the list, for tests.
    #[cfg(test)]
    pub(super) fn pretend_damaged(&mut self, text: &str) {
        fs::write(&self.file, text).unwrap();
        self.follow = Default::default();
        self.read_again();
    }
    /// Shows a note of each kind, or none, for tests.
    #[cfg(test)]
    pub(super) fn pretend_notes(&mut self, listening: bool, problem: Option<&str>, left: usize) {
        self.job = listening.then(|| (Origin::default(), Job::start(|| {}, |progress: Progress| loop {
            progress("Listening to voice 1 of 3".into(), Some(0.3))?;
            std::thread::sleep(Duration::from_millis(20));
        })));
        self.error = problem.map(String::from);
        self.left = (0..left).map(|n| Left { id: n.to_string(), fresh: false, tried: true, voice: None, places: vec![(crate::stage::example(&format!("calls {n}")), 0)] }).collect();
        // They stay for as long as the test looks.
        self.next = (Instant::now() + Duration::from_secs(3600), follow::EVERY);
    }
    /// Says what is left, and lets go of it if someone wants to.
    fn show_left(&mut self, ui: &mut Ui) {
        let mut stop = None;
        for (n, left) in self.left.iter().enumerate().filter(|(_, l)| l.tried) {
            let Some((place, _)) = left.places.first() else { continue };
            let who = left.voice.as_ref().map_or("Someone you forgot", |v| &v.name);
            let more = if left.places.len() > 1 { format!(" and {}", count(left.places.len() - 1, "other place")) } else { String::new() };
            let text = format!("{who} is no longer suggested, but a voiceprint may be left in {}{more}. It can't be read right now. {} deletes the voiceprint as soon as it can.", place.display(), app_name());
            row(
                ui,
                |ui| if components::icon_button(ui, 30., false, "Stop Trying", crate::paint::paint_close_x).on_hover_text("Stop trying. What is there stays.").clicked() {
                    stop = Some(n);
                },
                |ui| _ = ui.add(Label::new(RichText::new(text).size(12.5).color(YELLOW)).wrap()),
            );
            ui.add_space(8.);
        }
        if let Some(n) = stop {
            let gone = self.left.remove(n);
            if let Err(e) = forget::shorten(self.dir(), &gone.id, &vec![]) {
                self.error = Some(format!("{e:#}"));
            }
        }
    }
    /// Whether this name is remembered, however it is written.
    pub fn knows(&self, name: &str) -> bool {
        self.voices.name_like(name).is_some()
    }
    /// Whether someone of this name can be offered: neither known nor forgotten.
    pub fn is_new(&self, name: &str) -> bool {
        self.unread.is_none() && !self.knows(name) && !self.voices.forgot(name)
    }
    /// Shows this on the page until the next thing works.
    pub fn show_problem(&mut self, text: String) {
        self.error = Some(text);
    }
    /// Remembers the voices of a file that aren't known yet, and says how many those were, and how
    /// many were left out because they were forgotten.
    pub fn add(&mut self, new: Voices) -> Result<(usize, usize)> {
        let mut added = (0, 0);
        self.change(|v| {
            let before = v.len();
            added.1 = new.keys().filter(|name| v.name_like(name).is_none() && v.forgot(name)).count();
            // Someone already known keeps the voiceprint made here.
            v.add_new(new);
            added.0 = v.len() - before;
        })?;
        Ok(added)
    }
}

impl KnownVoices {
    /// How many names are suggested for the open project.
    pub fn badge(&self, project: Option<&Project>) -> Option<usize> {
        project.map(|p| self.suggestions(p).len()).filter(|n| *n > 0)
    }
    /// Work that an update must wait for.
    pub fn busy(&self) -> bool {
        self.job.is_some() || self.naming.is_some() || self.left.iter().any(|l| l.fresh)
    }
    pub fn on_exit(&mut self) {
        self.job = None;
        self.finish_clearing();
    }
    /// Whether [`tell_places`](Self::tell_places) is due.
    pub fn asks_for_places(&self) -> bool {
        self.places.is_due()
    }
    /// Where voiceprints may be: in the `projects` of the app and in what an extension knows of,
    /// or `None` if it can't tell right now.
    pub fn tell_places(&mut self, projects: Vec<PathBuf>, more: Option<Places>) {
        self.places.tell(projects, more);
    }
    /// A project was deleted, perhaps with its folder.
    pub fn project_deleted(&mut self) {
        self.places.look_again();
    }
    /// Once per frame, whichever page is open.
    pub fn poll(&mut self, ctx: &egui::Context, host: &mut Host<'_>) {
        let k = self;
        k.read_again();
        k.poll_left(host.status, ctx);
        k.remember(host.status);
        let Some(result) = k.job.as_ref().and_then(|(_, job)| job.poll()) else { return };
        let (at, _) = k.job.take().unwrap();
        let done = result.and_then(|done| match done {
            Done::Learned { voice, name, print, known } => {
                let now = name_now(host, &at.0, &voice, name.clone(), ctx);
                k.naming = Some((Learned { print, name, known }, now));
                k.remember(host.status);
                return Ok(None);
            }
            Done::Matched(mut found) => {
                found.retain(|m| k.voices.contains_key(&m.name));
                let text = match found.len() {
                    0 => "No known voices recognized.".into(),
                    n => format!("{} suggested.", count(n, "name")),
                };
                k.found = Some((at, found));
                Ok(Some(text))
            }
        });
        match done {
            Ok(Some(text)) => *host.status = text,
            Ok(None) => {}
            Err(e) => k.error = Some(format!("{e:#}")),
        }
    }
    /// The page. An extension can add buttons to its header.
    pub fn show(&mut self, ui: &mut Ui, host: &mut Host<'_>, mut extension: Option<&mut dyn Extension>) {
        let mut find = false;
        let idle = !self.busy() && !host.app_busy && self.unread.is_none();
        let usable = |p: &&Project| !p.rows.is_empty() && p.path.is_some();
        let unnamed = host.project.as_deref().filter(usable).is_some_and(|p| p.rows.iter().any(|r| p.is_unnamed(r.speaker)));
        let subtitle = "Remembered voices stay on this PC and are only used to recognize people.";
        components::page_header(ui, "Known Voices", Some(subtitle), |ui| {
            if self.job.is_some() {
                if ui.add(secondary_button("Stop").min_size(vec2(132., 34.))).clicked() {
                    self.job = None;
                }
            } else {
                let ready = idle && unnamed && !self.voices.is_empty();
                find = ui.add_enabled(ready, primary_button("Suggest Names").min_size(vec2(132., 34.)))
                    .on_disabled_hover_text("Needs a remembered voice and a project with unnamed speakers, while nothing else is running.")
                    .clicked();
            }
            if let Some(ext) = &mut extension {
                ext.page_buttons(crate::ext::KNOWN_VOICES, ui, host);
            }
        });
        let place = self.show_notes(ui);
        if self.shows_only_why() {
            ui.scope_builder(egui::UiBuilder::new().max_rect(place), |ui| self.show_why(ui));
            return;
        }
        let project = host.project.as_deref().filter(usable);
        let (mut learn, mut accept) = (None, None);
        ui.scope_builder(egui::UiBuilder::new().max_rect(place), |ui| scroll(ui, "known_voices", |ui| {
            // Who is remembered is in the list below, first those of this project.
            let mut here: Vec<(&String, usize)> = vec![];
            let mut new = vec![];
            for i in project.map(|p| p.rows.iter().map(|r| r.speaker).collect::<BTreeSet<_>>()).unwrap_or_default() {
                let known = project.filter(|p| !p.is_unnamed(i)).and_then(|p| self.voices.name_like(p.names[i].trim()));
                match known.and_then(|known| self.voices.get_key_value(known)) {
                    None => new.push(i),
                    Some((known, _)) if here.iter().all(|(name, _)| *name != known) => here.push((known, i)),
                    Some(_) => {}
                }
            }
            let size = vec2(132., 34.);
            if let Some(p) = project.filter(|_| !new.is_empty()) {
                ui.label(theme::section_title("New Voices"));
                ui.add_space(4.);
                let found = self.suggestions(p);
                for i in new {
                    card(ui, |ui| components::own(ui, ("voice here", p.names.id(i)), |ui| {
                        row(
                            ui,
                            |ui| {
                                ui.set_min_height(34.);
                                if let Some(m) = found.iter().find(|m| m.speaker == i) {
                                    if ui.add(primary_button("Use Name").min_size(size)).clicked() {
                                        accept = Some(m.clone());
                                    }
                                    let sounds = muted(format!("Sounds like {}  ·  similarity {:.2}", m.name, m.score)).color(INK);
                                    cut_name(ui, sounds, ui.available_width() * 0.4);
                                } else if p.is_unnamed(i) {
                                    ui.label(muted("Name this voice in Review to remember it"));
                                } else if ui.add_enabled(idle, secondary_button("Remember Voice").min_size(size)).clicked() {
                                    learn = Some(i);
                                }
                            },
                            |ui| cut_name(ui, semibold(p.speaker_label(i)).color(theme::speaker_color(i)), 0.),
                        );
                    }));
                }
                ui.add_space(8.);
            }
            ui.label(theme::section_title("Remembered"));
            ui.add_space(4.);
            if self.voices.is_empty() {
                ui.label(muted("Nobody yet. Open a project, name a speaker in Review, then choose Remember Voice here."));
            }
            let others = self.voices.keys().filter(|name| here.iter().all(|(n, _)| n != name)).map(|name| (name, None));
            for (name, speaker) in here.iter().map(|&(name, i)| (name, Some(i))).chain(others) {
                let outdated = self.voices.outdated(name);
                card(ui, |ui| components::own(ui, ("known voice", name), |ui| {
                    row(
                        ui,
                        |ui| {
                            ui.set_min_height(34.);
                            if components::icon_button(ui, 30., true, &format!("Forget {name}"), crate::paint::paint_trash).on_hover_text("Forget this voice").clicked() {
                                self.forgetting = Some(name.clone());
                            }
                            if outdated && speaker.is_some() && ui.add_enabled(idle, secondary_button("Learn Again").min_size(size)).clicked() {
                                learn = speaker;
                            }
                        },
                        |ui| cut_name(ui, semibold(name).color(speaker.map_or(INK, theme::speaker_color)), 0.),
                    );
                    if outdated {
                        let how = if speaker.is_some() { "Choose Learn Again." } else { "Open a project with this person and choose Learn Again." };
                        ui.add(Label::new(muted(format!("Learned with an earlier speaker model. {how}"))).wrap());
                    }
                }));
            }
        }));
        if let Some(p) = project.filter(|_| find || learn.is_some()) {
            self.start(p, host, learn, ui.ctx());
        }
        if let Some(m) = accept {
            use_name(host, &m);
        }
        if let Some(name) = self.forgetting.clone() {
            let mut forget = false;
            let mut close = components::modal_shell(ui.ctx(), "forget_voice", &format!("Forget {name}?"), Some(&format!("{} stops recognizing this person and deletes the voiceprint, also the ones kept beside your projects for regrouping voices. Names, transcripts and recordings stay. To undo it, remember the voice again from a project.", app_name())), 440., |ui| {
                components::modal_footer(ui, |ui| forget = ui.add(theme::danger_button("Forget")).clicked());
            });
            if forget {
                close = true;
                if let Err(e) = self.forget(&name, ui.ctx()) {
                    self.error = Some(format!("{e:#}"));
                }
            }
            if close {
                self.forgetting = None;
            }
        }
    }
}

impl KnownVoices {
    /// Once the name is known that a learned voice has now.
    fn remember(&mut self, status: &mut String) {
        let Some(name) = self.naming.as_mut().and_then(|n| n.1.poll()) else { return };
        let Some((learned, _)) = self.naming.take() else { return };
        let done = name.map_err(anyhow::Error::from).and_then(|name| {
            let name = name?;
            // Whoever was forgotten meanwhile stays so, also when that was in another app.
            let mut forgotten = false;
            self.change(|v| {
                forgotten = [&name, &learned.name].iter().any(|n| v.forgot_since(&learned.known, n));
                if !forgotten {
                    v.learn(name.clone(), learned.print);
                }
            })?;
            anyhow::ensure!(!forgotten, "{name} was forgotten meanwhile, so the voice was not remembered.");
            Ok(name)
        });
        match done {
            Ok(name) => *status = format!("{} will recognize {name} from now on.", app_name()),
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }
    fn start(&mut self, p: &Project, host: &Host<'_>, learn: Option<usize>, ctx: &egui::Context) {
        let (threads, gpu) = (host.settings.cpu_threads, host.settings.use_gpu);
        let (project, known, ctx) = (p.clone(), self.voices.clone(), ctx.clone());
        self.error = None;
        let job = Job::start(move || ctx.request_repaint(), move |progress: Progress| {
            progress("Listening".into(), None)?;
            let mut embed = voices::encoder(threads, gpu)?;
            if let Some(speaker) = learn {
                let print = voices::enroll(&project, speaker, &mut embed)?;
                let voice = project.names.id(speaker).unwrap_or_default().into();
                return Ok(Done::Learned { voice, name: project.names[speaker].trim().into(), print, known });
            }
            Ok(Done::Matched(voices::suggest(&project, &known, &mut embed, Some(&progress))?))
        });
        self.job = Some((origin(p), job));
    }
}

/// The name a voice has now. It may have been corrected in Review while the app was listening.
fn name_now(host: &Host<'_>, project: &Path, voice: &str, before: String, ctx: &egui::Context) -> Later<Result<String>> {
    let find = |p: &Project, voice: &str| (0..p.names.len()).find(|&i| p.names.id(i) == Some(voice)).map(|i| p.names[i].trim().to_string());
    // It counts only if that is the same project, which its drive has to say.
    let open = host.project_path.clone().zip(host.project.as_deref().map(|p| find(p, voice)));
    let (project, voice, ctx) = (project.to_path_buf(), voice.to_owned(), ctx.clone());
    Later::start(move || {
        let now = match open.filter(|(open, _)| crate::project::same_file(open, &project)) {
            Some((_, name)) => name,
            None => match own_file::glance_project(&project) {
                Found::Here(p) => find(&p, &voice),
                // Moved or in use. Then this is what is known.
                _ => Some(before),
            },
        };
        ctx.request_repaint();
        now.filter(|name| !name.is_empty()).with_context(|| format!("The voice was joined with another one or lost its name while {} was listening, so nothing was remembered.", app_name()))
    })
}

/// The one place a suggestion becomes a name, after the click on Use Name.
fn use_name(host: &mut Host<'_>, m: &Suggestion) {
    let old = host.edit_project(|p| {
        let old = p.speaker_label(m.speaker);
        if p.names.len() <= m.speaker {
            p.names.resize(m.speaker + 1, String::new());
        }
        p.names[m.speaker] = m.name.clone();
        old
    });
    if let Some(old) = old {
        *host.status = format!("{old} is now {}. Undo in Review takes it back.", m.name);
    }
}
