//! The Search page: one box over everything said in saved projects.
use crate::focus::{Following, Named};
use crate::own_file;
use crate::search::{ContextLine, Folders, Hit, Index, ProjectInfo, Progress, Query, Results};
use chrono::{Days, Local, NaiveDate};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use crate::ui::later::{self, Later};
use crate::{
    Host,
    egui::{self, text::LayoutJob, *},
    paint,
    project::{Project, format_timestamp},
    theme::{self, INK, INK_3, YELLOW, muted, primary_button, secondary_button, semibold},
    ui::components::{self, count},
};

/// Names the page in `host.navigate` and `--tab=`.
pub const ID: &str = "search";
const PAGE_MAX_W: f32 = 1040.;
/// How often files are checked while the page is open, and while it isn't.
const CHECK_OPEN: Duration = Duration::from_secs(5);
const CHECK_CLOSED: Duration = Duration::from_secs(60);
/// How often the list of folders is read while it is shown.
const LIST_AGAIN: Duration = Duration::from_secs(2);
/// How long closing the app waits for what is being written. What takes longer is cut off, and
/// checked at the next start.
const LAST_WAIT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Dates {
    Any,
    Week,
    Month,
    Year,
    Custom,
}
const DATES: [(Dates, &str); 5] =
    [(Dates::Any, "Any Time"), (Dates::Week, "Last 7 Days"), (Dates::Month, "Last 30 Days"), (Dates::Year, "Last 12 Months"), (Dates::Custom, "From / To")];

/// What the two threads and the page share.
#[derive(Default)]
struct Common {
    index: OnceLock<Arc<Index>>,
    stop: AtomicBool,
    /// The page is on screen.
    open: AtomicBool,
    /// Goes up when the index has new contents.
    version: AtomicU64,
    state: Mutex<State>,
    /// The newest search nobody has started. Older ones are not worth doing.
    wanted: Mutex<Option<(u64, Query)>>,
    asked: Condvar,
}

#[derive(Default)]
struct State {
    /// Set while projects are being read.
    reading: Option<Progress>,
    /// The index has been brought up to date at least once.
    ready: bool,
    /// The index holds every project. Not while any copy of the app makes it anew.
    filled: bool,
    error: Option<String>,
    projects: Arc<Vec<ProjectInfo>>,
    /// Projects that can't be opened, so there is nothing else to say about them.
    unopened: Arc<Vec<PathBuf>>,
    speakers: Arc<Vec<String>>,
}

struct Found {
    id: u64,
    results: Result<Results, String>,
}

/// The audio files of a project by track. `None` for one that isn't there.
type Audio = HashMap<String, Option<PathBuf>>;

enum Answer {
    Found(Found),
    /// Comes after the results, as the drive a project is on may not answer for a while.
    Audio(PathBuf, Audio),
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Order {
    Check,
    Rebuild,
}

pub struct Search {
    common: Arc<Common>,
    orders: mpsc::Sender<Order>,
    answers: mpsc::Receiver<Answer>,
    /// Of the projects in the results. One that isn't here is still being looked at.
    audio: HashMap<PathBuf, Audio>,
    reader: std::thread::JoinHandle<()>,
    text: String,
    speaker: Option<String>,
    project: Option<(PathBuf, String)>,
    dates: Dates,
    from: String,
    to: String,
    /// The last search sent, with the index version it was sent for.
    sent: Option<(Query, u64)>,
    next_id: u64,
    found: Option<Found>,
    selected: usize,
    /// A new search shows its first line, a refreshed one keeps its place.
    keep: Option<(PathBuf, usize)>,
    /// The search that first asked for the text and filters as they are now.
    current: u64,
    /// Enter was pressed before that search was answered, so its first line opens once it is.
    open_first: bool,
    playing: Option<(PathBuf, usize)>,
    /// To play as soon as its audio file is found.
    play_soon: Option<(PathBuf, usize)>,
    /// The line to open, and whether to play it, until it is known that its project is there.
    opening: Option<(Hit, bool, Later<bool>)>,
    folders: bool,
    /// The list of folders as last read, and when that was.
    listed: Folders,
    listed_at: Option<Instant>,
    listing: Option<Later<anyhow::Result<Folders>>>,
    /// A folder is added to the list, or taken off it. It can be on a slow drive.
    changing: Option<Later<anyhow::Result<()>>>,
    /// Drawn in the last frame. When it wasn't, the box takes the keyboard.
    shown: Option<u64>,
}

/// What a person asked for in this frame.
enum Do {
    Open(usize),
    Play(usize),
    Select(usize),
}

impl Search {
    /// Starts to read the projects of the running app, and goes on while it runs.
    pub fn new(ctx: &Context) -> Self {
        Self::with(ctx, || Index::open_app(crate::spec::spec()))
    }

    /// With an index of its own, in this folder.
    #[cfg(test)]
    pub(crate) fn at(ctx: &Context, dir: PathBuf) -> Self {
        Self::with(ctx, move || Index::open(&dir))
    }

    fn with(ctx: &Context, open: impl Fn() -> anyhow::Result<Index> + Send + 'static) -> Self {
        let common = Arc::new(Common::default());
        let (orders, order_rx) = mpsc::channel();
        let (answer_tx, answers) = mpsc::channel();
        let reader = {
            let (common, ctx) = (common.clone(), ctx.clone());
            std::thread::spawn(move || keep_up_to_date(&common, &ctx, &order_rx, open))
        };
        {
            let (common, ctx) = (common.clone(), ctx.clone());
            std::thread::spawn(move || answer(&common, &ctx, &answer_tx));
        }
        Self {
            common, orders, answers, audio: HashMap::new(), reader,
            text: String::new(), speaker: None, project: None, dates: Dates::Any, from: String::new(), to: String::new(),
            sent: None, next_id: 0, found: None, selected: 0, keep: None, current: 0, open_first: false, playing: None, play_soon: None, opening: None, folders: false, listed: Folders::default(), listed_at: None, listing: None, changing: None, shown: None,
        }
    }

    fn stop(&self) {
        self.common.stop.store(true, Ordering::Relaxed);
        // Under the lock, so the thread can't miss it on its way to sleep.
        let _wanted = lock(&self.common.wanted);
        self.common.asked.notify_all();
        let _ = self.orders.send(Order::Check);
    }

    fn query(&self) -> Query {
        let today = Local::now().date_naive();
        let day = |s: &str| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok();
        let (from, to) = match self.dates {
            Dates::Any => (None, None),
            Dates::Week => (today.checked_sub_days(Days::new(7)), None),
            Dates::Month => (today.checked_sub_days(Days::new(30)), None),
            Dates::Year => (today.checked_sub_days(Days::new(365)), None),
            Dates::Custom => (day(&self.from), day(&self.to)),
        };
        let project = self.project.as_ref().map(|p| p.0.to_string_lossy().into_owned());
        Query { speaker: self.speaker.clone(), project, from, to, ..Query::new(self.text.trim()) }
    }

    /// Sends the search when it, or what there is to search, has changed.
    fn ask(&mut self) {
        let query = self.query();
        let version = self.common.version.load(Ordering::Relaxed);
        if self.sent.as_ref().is_some_and(|(q, v)| *q == query && *v == version) {
            return;
        }
        let same = self.sent.as_ref().is_some_and(|(q, _)| *q == query);
        self.keep = self.hits().get(self.selected).filter(|_| same).map(|h| (h.project_path.clone(), h.line_index));
        self.next_id += 1;
        if !same {
            (self.current, self.open_first) = (self.next_id, false);
            self.play_soon = None;
        }
        if query.text.is_empty() {
            self.found = None;
            *lock(&self.common.wanted) = None;
        } else {
            *lock(&self.common.wanted) = Some((self.next_id, query.clone()));
            self.common.asked.notify_all();
        }
        self.sent = Some((query, version));
    }

    fn collect(&mut self) {
        while let Ok(answer) = self.answers.try_recv() {
            let found = match answer {
                Answer::Found(found) => found,
                Answer::Audio(project, files) => {
                    self.audio.entry(project).or_default().extend(files);
                    continue;
                }
            };
            // An answer to an older text is still better than nothing while typing.
            if self.text.trim().is_empty() || self.found.as_ref().is_some_and(|f| f.id > found.id) {
                continue;
            }
            self.found = Some(found);
            let keep = self.keep.clone();
            self.selected = keep.and_then(|(p, line)| self.hits().iter().position(|h| h.project_path == p && h.line_index == line)).unwrap_or(0);
        }
    }

    /// Whether the lines shown belong to an earlier text.
    fn outdated(&self) -> bool {
        !self.text.trim().is_empty() && self.found.as_ref().is_none_or(|f| f.id < self.current)
    }

    fn hits(&self) -> &[Hit] {
        self.found.as_ref().and_then(|f| f.results.as_ref().ok()).map_or(&[], |r| &r.hits)
    }

    /// `None` until it was looked for.
    fn audio(&self, hit: &Hit) -> Option<&Option<PathBuf>> {
        self.audio.get(&hit.project_path)?.get(&hit.source)
    }

    fn play(&mut self, i: usize, host: &mut Host<'_>) {
        self.play_soon = None;
        let Some(hit) = self.hits().get(i) else { return };
        let this = (hit.project_path.clone(), hit.line_index);
        if self.playing.as_ref() == Some(&this) && host.player.is_playing() {
            host.player.stop();
            self.playing = None;
            return;
        }
        let audio = match self.audio(hit) {
            Some(Some(audio)) => audio.clone(),
            Some(None) => {
                *host.status = "The audio of this line is missing.".into();
                return;
            }
            None => {
                *host.status = "Looking for the audio of this line.".into();
                self.play_soon = Some(this);
                return;
            }
        };
        // Lets Review mark the line if it is showing this project.
        let row = if host.project_path.as_ref() == Some(&hit.project_path) { hit.line_index } else { usize::MAX };
        let preview = hit.text.chars().take(140).collect();
        match host.player.play_segment(&audio, row, hit.start, hit.end, 20., "Search".into(), hit.source.to_uppercase(), preview) {
            Ok(()) => {
                if host.status.starts_with("Looking for the audio") {
                    host.status.clear();
                }
                self.playing = Some(this);
            }
            Err(e) => *host.status = format!("Audio playback error: {e}"),
        }
    }

    fn open(&mut self, i: usize, ctx: &Context, host: &mut Host<'_>) {
        let Some(hit) = self.hits().get(i) else { return };
        // Review says so if there is none.
        let audio = self.audio(hit) != Some(&None);
        let (path, ctx) = (hit.project_path.clone(), ctx.clone());
        self.opening = Some((hit.clone(), audio, Later::start(move || {
            let missing = own_file::is_missing(&path);
            ctx.request_repaint();
            missing
        })));
        self.go_there(host);
    }
    fn go_there(&mut self, host: &mut Host<'_>) {
        let Some(missing) = self.opening.as_mut().and_then(|o| o.2.poll()) else { return };
        let Some((hit, audio, _)) = self.opening.take() else { return };
        if missing == Ok(true) {
            *host.status = format!("{} was moved or deleted.", hit.project_title);
            let _ = self.orders.send(Order::Check);
            return;
        }
        host.open_project_at_line(hit.project_path, hit.line, audio);
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.stop();
    }
}

fn day(date: Option<chrono::NaiveDateTime>) -> String {
    date.map_or("No date".into(), |d| d.format("%d %b %Y").to_string())
}

/// Opens the index, then reads new and changed projects now and then.
fn keep_up_to_date(common: &Common, ctx: &Context, orders: &mpsc::Receiver<Order>, open: impl Fn() -> anyhow::Result<Index>) {
    let index = loop {
        let in_use = match open() {
            Ok(index) => break common.index.get_or_init(|| Arc::new(index)).clone(),
            Err(e) => {
                lock(&common.state).error = Some(format!("{e:#}"));
                own_file::is_busy(&e)
            }
        };
        ctx.request_repaint();
        // Until Try Again, or for a moment if a file is only in use.
        let ordered = if in_use { orders.recv_timeout(Duration::from_secs(1)) } else { orders.recv().map_err(Into::into) };
        if matches!(ordered, Err(mpsc::RecvTimeoutError::Disconnected)) || common.stop.load(Ordering::Relaxed) {
            return;
        }
        lock(&common.state).error = None;
    };
    let mut first = true;
    let mut rebuild = false;
    let mut seen = None;
    loop {
        let began = Instant::now();
        if first {
            // What the last run left can be searched right away.
            describe(common, &index);
            ctx.request_repaint();
        }
        let mut told = Instant::now();
        // They are tried again at every look, which is nothing to report.
        let as_before = lock(&common.state).unopened.len();
        let result = if rebuild { index.reset() } else { Ok(()) }.and_then(|()| {
            index.refresh(|p| {
                if p.total > as_before {
                    lock(&common.state).reading = Some(p);
                    if told.elapsed() > Duration::from_millis(400) {
                        told = Instant::now();
                        // Shows results from the projects read so far.
                        common.version.fetch_add(1, Ordering::Relaxed);
                        ctx.request_repaint();
                    }
                }
                !common.stop.load(Ordering::Relaxed)
            })
        });
        if common.stop.load(Ordering::Relaxed) {
            return;
        }
        let news = match &result {
            Ok(done) => done.read + done.moved + done.removed + done.dated > 0,
            Err(_) => false,
        };
        let unopened = index.unopened();
        let read = result.as_ref().is_ok_and(|done| done.read > 0);
        // Another copy may have changed it.
        let now = index.state().ok();
        let news = news || now != seen;
        seen = now;
        let had = {
            let mut state = lock(&common.state);
            let had = state.reading.take().is_some() || state.error.is_some();
            state.error = result.err().map(|e| format!("{e:#}"));
            let other = *state.unopened != unopened;
            state.unopened = Arc::new(unopened);
            had || other || state.error.is_some()
        };
        if first || news || had || rebuild {
            describe(common, &index);
            lock(&common.state).ready = true;
            common.version.fetch_add(1, Ordering::Relaxed);
            ctx.request_repaint();
            let _ = index.warm();
        }
        (first, rebuild) = (false, false);
        // A large folder on a slow drive is checked less often. How long the projects took to read
        // says nothing about that.
        let took = if read { Duration::ZERO } else { began.elapsed() };
        let ended = Instant::now();
        loop {
            let pause = if common.open.load(Ordering::Relaxed) { CHECK_OPEN } else { CHECK_CLOSED }.max(took * 20);
            let left = pause.saturating_sub(ended.elapsed());
            match orders.recv_timeout(left.min(Duration::from_secs(2))) {
                Ok(Order::Rebuild) => rebuild = true,
                Ok(Order::Check) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) if ended.elapsed() < pause => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            break;
        }
        if common.stop.load(Ordering::Relaxed) {
            return;
        }
    }
}

fn describe(common: &Common, index: &Index) {
    if let (Ok(projects), Ok(speakers), Ok(filled)) = (index.projects(), index.speakers(), index.is_filled()) {
        let mut state = lock(&common.state);
        state.filled = filled;
        (state.projects, state.speakers) = (Arc::new(projects), Arc::new(speakers));
    }
}

/// Runs the newest search, off the UI thread.
fn answer(common: &Arc<Common>, ctx: &Context, answers: &mpsc::Sender<Answer>) {
    // One for each drive, so one that doesn't answer only holds up its own projects.
    let mut lookers: HashMap<PathBuf, mpsc::Sender<Vec<Tracks>>> = HashMap::new();
    loop {
        let (id, query) = {
            let mut wanted = lock(&common.wanted);
            loop {
                if common.stop.load(Ordering::Relaxed) {
                    return;
                }
                // Without an index yet, the search stays wanted.
                if let Some(next) = common.index.get().and_then(|_| wanted.take()) {
                    break next;
                }
                wanted = common.asked.wait_timeout(wanted, Duration::from_millis(500)).unwrap_or_else(PoisonError::into_inner).0;
            }
        };
        let Some(index) = common.index.get() else { continue };
        let results = index.search(&query).map_err(|e| format!("{e:#}"));
        let mut tracks: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
        for hit in results.as_ref().map_or(&[][..], |r| &r.hits) {
            let all = tracks.entry(hit.project_path.clone()).or_default();
            if !all.contains(&hit.source) {
                all.push(hit.source.clone());
            }
        }
        if answers.send(Answer::Found(Found { id, results })).is_err() {
            return;
        }
        ctx.request_repaint();
        let mut drives: HashMap<PathBuf, Vec<Tracks>> = HashMap::new();
        for (project, tracks) in tracks {
            let drive = project.components().next().map(|c| PathBuf::from(c.as_os_str())).unwrap_or_default();
            drives.entry(drive).or_default().push((project, tracks));
        }
        for (drive, todo) in drives {
            let looker = lookers.entry(drive).or_insert_with(|| {
                let (send, orders) = mpsc::channel();
                let (common, index, ctx, answers) = (common.clone(), index.clone(), ctx.clone(), answers.clone());
                std::thread::spawn(move || look_for_audio(&common, &index, &ctx, &orders, &answers));
                send
            });
            let _ = looker.send(todo);
        }
    }
}

/// A project, and its tracks to find the audio files of.
type Tracks = (PathBuf, Vec<String>);

/// Stands for a drive that doesn't answer for as long as a test keeps this. Only for the
/// projects in one folder, so the other tests aren't held up.
#[cfg(test)]
pub(crate) struct Hanging(PathBuf);

#[cfg(test)]
static HANGING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

#[cfg(test)]
impl Hanging {
    pub(crate) fn at(dir: &Path) -> Self {
        lock(&HANGING).push(dir.into());
        Self(dir.into())
    }

    fn wait(project: &Path) {
        while lock(&HANGING).iter().any(|dir| project.starts_with(dir)) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
impl Drop for Hanging {
    fn drop(&mut self) {
        lock(&HANGING).retain(|dir| *dir != self.0);
    }
}

/// Looks for the audio of the newest results on one drive.
fn look_for_audio(common: &Common, index: &Index, ctx: &Context, orders: &mpsc::Receiver<Vec<Tracks>>, answers: &mpsc::Sender<Answer>) {
    let mut looked: HashMap<PathBuf, Instant> = HashMap::new();
    let mut next = orders.recv().ok();
    while let Some(mut todo) = next.take() {
        // Results can change faster than a slow drive answers. Then the others have their turn.
        todo.sort_by_key(|(project, _)| looked.get(project).copied());
        for (project, tracks) in todo {
            next = orders.try_iter().last();
            if next.is_some() {
                break;
            }
            #[cfg(test)]
            Hanging::wait(&project);
            let mut p = Project::new_empty(String::new());
            p.path = Some(project.clone());
            p.audio_sources = index.audio_sources(&project).unwrap_or_default().into_iter().collect();
            let files = tracks.into_iter().map(|track| { let file = p.resolve_audio_path(&track); (track, file) }).collect();
            looked.insert(project.clone(), Instant::now());
            if common.stop.load(Ordering::Relaxed) || answers.send(Answer::Audio(project, files)).is_err() {
                return;
            }
            ctx.request_repaint();
        }
        if next.is_none() {
            next = orders.recv().ok();
        }
    }
}

/// For the sidebar, about `s` wide and high.
pub fn paint_icon(p: &Painter, c: Pos2, s: f32, color: Color32) {
    let r = s * 0.3;
    let c = c - Vec2::splat(s * 0.1);
    p.circle_stroke(c, r, Stroke::new(1.5_f32, color));
    p.line_segment([c + Vec2::splat(r * 0.75), c + Vec2::splat(s * 0.52)], Stroke::new(1.8_f32, color));
}

impl Search {
    pub fn on_exit(&mut self) {
        self.stop();
        // It stops after the project it is reading, and then only notes how far it is.
        let began = Instant::now();
        while self.common.index.get().is_some() && !self.reader.is_finished() && began.elapsed() < LAST_WAIT {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Every line shown has been looked for its audio.
    #[cfg(test)]
    pub(crate) fn audio_known(&self) -> bool {
        self.hits().iter().all(|h| self.audio(h).is_some())
    }

    #[cfg(test)]
    pub(crate) fn read_so_far(&self) -> Option<Progress> {
        lock(&self.common.state).reading
    }

    pub fn project_deleted(&mut self) {
        // What was said in it leaves the index now, not at the next look around.
        let _ = self.orders.send(Order::Check);
    }

    /// Once per frame, whichever page is open.
    pub fn poll(&mut self, ctx: &Context, host: &mut Host<'_>) {
        self.collect();
        self.go_there(host);
        if let Some(this) = &self.play_soon {
            let there = self.hits().iter().position(|h| h.project_path == this.0 && h.line_index == this.1);
            match there {
                Some(i) if self.shown.is_some() => {
                    if self.audio(&self.hits()[i]).is_some() {
                        self.play(i, host);
                    }
                }
                _ => self.play_soon = None,
            }
        }
        if let Some(done) = later::arrived(&mut self.changing, ctx) {
            if let Err(e) = done.map_err(anyhow::Error::from).and_then(|d| d) {
                *host.status = format!("Couldn't change the folders: {e:#}");
            }
            let _ = self.orders.send(Order::Check);
            self.listed_at = None;
        }
        let frame = ctx.cumulative_pass_nr();
        if self.shown.is_some_and(|at| at + 1 < frame) {
            self.shown = None;
            self.common.open.store(false, Ordering::Relaxed);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, host: &mut Host<'_>) {
        let arrived = self.shown.is_none();
        self.shown = Some(ui.ctx().cumulative_pass_nr());
        if arrived {
            self.open_first = false;
            self.common.open.store(true, Ordering::Relaxed);
            let _ = self.orders.send(Order::Check);
        }
        if !host.player.is_playing() {
            self.playing = None;
        } else if self.playing.is_some() {
            // For the button to change back when the line ends.
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }
        theme::centered(ui, PAGE_MAX_W, |ui| self.page(ui, host, arrived));
        self.ask();
    }
}

impl Search {
    fn page(&mut self, ui: &mut Ui, host: &mut Host<'_>, arrived: bool) {
        let mut act = if self.folders { None } else { self.keys(ui) };
        if self.open_first && !self.outdated() {
            self.open_first = false;
            act = act.or(Some(Do::Open(self.selected)));
        }
        components::page_header(ui, "Search", Some("Everything said in your saved projects. Nothing leaves this PC."), |ui| {
            if ui.add(secondary_button("Folders")).on_hover_text("Choose where to look for projects").clicked() {
                self.folders = true;
            }
        });
        let (reading, ready, error, projects, speakers, unopened) = {
            let s = lock(&self.common.state);
            (s.reading, s.ready && s.filled, s.error.clone(), s.projects.clone(), s.speakers.clone(), s.unopened.clone())
        };
        self.search_box(ui, arrived);
        ui.add_space(8.);
        self.filters(ui, &projects, &speakers);
        ui.add_space(6.);
        self.status(ui, reading, ready, error.as_deref(), &projects, &unopened);
        ui.add_space(6.);
        if self.folders {
            self.folders_dialog(ui.ctx(), &projects, &unopened);
        }

        // Moved by the keyboard, so the line has to come into view.
        let moved = matches!(act, Some(Do::Select(_)));
        if let Some(Do::Select(i)) = act {
            self.selected = i;
        }
        let blocked = error.is_some() && self.common.index.get().is_none();
        if blocked {
            let mut again = false;
            components::empty_state(ui, "Search Isn't Available", error.as_deref().unwrap_or_default(), |ui| {
                again = ui.add(primary_button("Try Again")).clicked();
            });
            if again {
                let _ = self.orders.send(Order::Check);
            }
        } else if self.text.trim().is_empty() {
            self.welcome(ui, ready && reading.is_none(), &projects);
        } else if let Some(e) = self.found.as_ref().and_then(|f| f.results.as_ref().err()) {
            hint(ui, "The Search Failed", e);
        } else if self.found.as_ref().is_some_and(|f| f.results.as_ref().is_ok_and(|r| r.hits.is_empty() && r.filling)) {
            hint(ui, "Reading Your Projects", "What you're looking for appears by itself once it has been read.");
        } else if self.found.is_some() && self.hits().is_empty() {
            let filtered = self.speaker.is_some() || self.project.is_some() || self.dates != Dates::Any;
            let tip = if reading.is_some() || !ready {
                "Some projects are still being read. New finds appear by themselves."
            } else if filtered {
                "Try Anyone, All Projects or Any Time above."
            } else {
                "Try fewer words, or without quotation marks."
            };
            hint(ui, "Nothing Found", tip);
        } else if self.found.is_some() {
            act = self.results(ui, host, moved).or(act);
        }
        match act {
            Some(Do::Open(i)) => {
                self.selected = i;
                self.open(i, ui.ctx(), host);
            }
            Some(Do::Play(i)) => {
                self.selected = i;
                self.play(i, host);
            }
            Some(Do::Select(i)) => self.selected = i,
            None => {}
        }
    }

    /// Taken before the text box sees them.
    fn keys(&mut self, ui: &Ui) -> Option<Do> {
        if Popup::is_any_open(ui.ctx()) {
            return None;
        }
        if self.outdated() && ui.memory(|m| m.focused()).is_none_or(|f| f == box_id()) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            self.open_first = true;
        }
        // Enter and the arrows belong to a button that has the focus.
        let on_control = ui.memory(|m| m.focused()).is_some_and(|f| f != box_id());
        let last = self.hits().len().checked_sub(1).filter(|_| !on_control);
        ui.input_mut(|i| {
            if i.consume_key(Modifiers::COMMAND, Key::F) {
                return Some(None);
            }
            let last = last?;
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                Some(Some(Do::Select((self.selected + 1).min(last))))
            } else if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                Some(Some(Do::Select(self.selected.saturating_sub(1))))
            } else if i.consume_key(Modifiers::COMMAND, Key::Enter) {
                Some(Some(Do::Play(self.selected)))
            } else if i.consume_key(Modifiers::NONE, Key::Enter) {
                Some(Some(Do::Open(self.selected)))
            } else {
                None
            }
        })
        .and_then(|found| {
            if found.is_none() {
                focus(ui.ctx(), self.text.chars().count());
            }
            found
        })
    }

    fn search_box(&mut self, ui: &mut Ui, arrived: bool) {
        ui.horizontal(|ui| {
            let clear_w = 34.;
            let w = ui.available_width() - clear_w - ui.spacing().item_spacing.x;
            ui.add_sized(
                [w, 42.],
                TextEdit::singleline(&mut self.text)
                    .id(box_id())
                    .font(FontId::proportional(16.))
                    .hint_text(RichText::new("Words, a name or an \"exact phrase\"").size(16.).color(INK_3))
                    .margin(Margin::symmetric(14, 11)),
            ).accessible_name("Search");
            // After the box: the click that opened the page would take the keyboard away again.
            if arrived {
                focus(ui.ctx(), self.text.chars().count());
            }
            // Always takes its place, so the box keeps its width.
            let slot = if self.text.is_empty() { UiBuilder::new().invisible() } else { UiBuilder::new() };
            ui.scope_builder(slot, |ui| {
                if components::icon_button(ui, clear_w, false, "Clear the search", paint::paint_close_x).on_hover_text("Clear").clicked() {
                    self.text.clear();
                    focus(ui.ctx(), 0);
                }
            });
        });
    }

    fn filters(&mut self, ui: &mut Ui, projects: &[ProjectInfo], speakers: &[String]) {
        ui.horizontal(|ui| {
            let anyone = "Anyone";
            ComboBox::from_id_salt("search_speaker").show_named(ui, "Speaker", 160., self.speaker.as_deref().unwrap_or(anyone).to_owned(), |ui| {
                ui.selectable_value(&mut self.speaker, None, anyone);
                for name in speakers {
                    ui.selectable_value(&mut self.speaker, Some(name.clone()), name);
                }
            });
            // Two dates have to fit beside it in the smallest window. They keep their room while
            // they aren't there, so nothing moves when they come.
            let project_w = (ui.available_width() - (148. + 2. * 112.)).clamp(120., 250.);
            let title = self.project.as_ref().map_or("All Projects".to_string(), |p| short(&p.1, 30));
            ComboBox::from_id_salt("search_project").show_named(ui, "Project", project_w, title, |ui| {
                ui.set_min_width(320.);
                if ui.selectable_label(self.project.is_none(), "All Projects").clicked() {
                    self.project = None;
                }
                for p in projects.iter().filter(|p| p.lines > 0) {
                    let on = self.project.as_ref().is_some_and(|c| c.0 == p.path);
                    let text = format!("{}  ·  {}", short(&p.title, 36), day(p.date));
                    if ui.selectable_label(on, text).clicked() {
                        self.project = Some((p.path.clone(), p.title.clone()));
                    }
                }
            });
            let label = DATES.iter().find(|d| d.0 == self.dates).map_or("", |d| d.1);
            ComboBox::from_id_salt("search_dates").show_named(ui, "Dates", 140., label, |ui| {
                for (value, label) in DATES {
                    ui.selectable_value(&mut self.dates, value, label);
                }
            });
            if self.dates == Dates::Custom {
                for (day, hint) in [(&mut self.from, "2026-12-01"), (&mut self.to, "2026-12-31")] {
                    let wrong = !day.trim().is_empty() && NaiveDate::parse_from_str(day.trim(), "%Y-%m-%d").is_err();
                    let edit = TextEdit::singleline(day)
                        .id(Id::unique(("search_date", hint)))
                        .hint_text(RichText::new(hint).color(INK_3))
                        .text_color(if wrong { YELLOW } else { INK })
                        .margin(Margin::symmetric(8, 7));
                    ui.add_sized([104., 34.], edit).accessible_name(if hint.ends_with("01") { "From Date" } else { "To Date" }).on_hover_text("Year-month-day. Leave empty for no limit.");
                }
            }
        });
    }

    /// One line that is always there, so the results never jump.
    fn status(&self, ui: &mut Ui, reading: Option<Progress>, ready: bool, error: Option<&str>, projects: &[ProjectInfo], unopened: &[PathBuf]) {
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 20.), Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_height(20.);
            if let Some(Ok(r)) = self.found.as_ref().map(|f| f.results.as_ref()) {
                let n = r.hits.len();
                let text = match (n, r.more) {
                    (0, _) => String::new(),
                    (_, true) => format!("The best {}. Add a word to narrow it down.", count(n, "line")),
                    _ => count(n, "line"),
                };
                ui.label(muted(text));
                if r.loose {
                    ui.label(muted("No line has all of these words, so everyday words were left out.").color(YELLOW));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(p) = reading {
                    let share = p.done as f32 / p.total.max(1) as f32;
                    ui.add(ProgressBar::new(share).desired_width(120.).desired_height(6.).fill(theme::accent()));
                    ui.label(muted(format!("Reading {} of {}", p.done, count(p.total, "project"))));
                } else if let Some(e) = error {
                    ui.label(muted("Couldn't check for new projects").color(YELLOW)).on_hover_text(e);
                } else if !ready {
                    ui.label(muted("Looking for projects"));
                } else {
                    let bad = projects.iter().filter(|p| p.problem.is_some()).count();
                    if bad + unopened.len() > 0 {
                        let what = if bad > 0 { "can't be read" } else { "can't be opened" };
                        ui.label(muted(format!("{} {what}", count(bad + unopened.len(), "project"))).color(YELLOW)).on_hover_text("Folders shows which.");
                    }
                }
            });
        });
    }

    fn welcome(&mut self, ui: &mut Ui, ready: bool, projects: &[ProjectInfo]) {
        let lines: usize = projects.iter().map(|p| p.lines).sum();
        if lines > 0 {
            let some = projects.iter().filter(|p| p.lines > 0).count();
            let ready = format!(
                "{} {} from {} {} ready. Small typos, capitals and accents don't matter.",
                thousands(lines), if lines == 1 { "line" } else { "lines" }, count(some, "project"), if lines == 1 { "is" } else { "are" }
            );
            hint(ui, "What Are You Looking For?", &ready);
        } else if ready {
            let mut add = false;
            components::empty_state(ui, "No Projects Yet", "Transcribe a recording and it can be searched here. You can also add a folder with saved projects.", |ui| {
                add = ui.add(primary_button("Choose Folders")).clicked();
            });
            self.folders |= add;
        } else {
            hint(ui, "Reading Your Projects", "This takes a moment the first time. You can already type.");
        }
    }

    fn results(&self, ui: &mut Ui, host: &Host<'_>, moved: bool) -> Option<Do> {
        let mut act = None;
        let hits = self.hits();
        let list_h = (ui.available_height() - 30.).max(120.);
        ScrollArea::vertical().id_salt("search_results").auto_shrink([false, false]).max_height(list_h).show_following(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            let mut i = 0;
            while i < hits.len() {
                let path = &hits[i].project_path;
                let count = hits[i..].iter().take_while(|h| h.project_path == *path).count();
                ui.horizontal(|ui| {
                    let (date, lines) = (muted(day(hits[i].date)), muted(format!("·  {count} {}", if count == 1 { "line" } else { "lines" })));
                    let gap = ui.spacing().item_spacing.x;
                    let after: f32 = [&date, &lines].map(|t| egui::WidgetText::from(t.clone()).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body).size().x + gap).iter().sum();
                    // A long name leaves room for what follows it.
                    let room = ui.available_width() - after - 1.;
                    ui.scope(|ui| {
                        ui.set_max_width(room);
                        ui.add(Label::new(semibold(&hits[i].project_title).size(15.)).truncate());
                    });
                    let date = ui.label(date);
                    if let Some(source) = hits[i].date_source {
                        date.on_hover_text(format!("Recorded {}, {}", hits[i].date.map_or(String::new(), |d| d.format("%d %b %Y at %H:%M").to_string()), source.describe()));
                    }
                    ui.label(lines);
                });
                ui.add_space(6.);
                Frame::new().fill(theme::PANEL).stroke(Stroke::new(1.0_f32, theme::BORDER)).corner_radius(12).show(ui, |ui| {
                    for (n, hit) in hits.iter().enumerate().skip(i).take(count) {
                        let playing = host.player.is_playing() && self.playing.as_ref().is_some_and(|p| p.0 == *path && p.1 == hit.line_index);
                        let audio = self.audio(hit) != Some(&None);
                        let look = Look { selected: n == self.selected, playing, audio, last: n + 1 == i + count };
                        let (response, asked) = line(ui, n, hit, look);
                        if n == self.selected && moved {
                            response.scroll_to_me(None);
                        }
                        if asked.is_some() {
                            act = asked;
                        }
                    }
                });
                ui.add_space(16.);
                i += count;
            }
        });
        ui.add_space(6.);
        ui.horizontal(|ui| {
            for (key, what) in [("↑ ↓", "Choose"), ("Enter", "Open and play"), ("Ctrl+Enter", "Play here"), ("Ctrl+F", "Search box")] {
                paint::keycap_hint(ui, key, what);
                ui.add_space(6.);
            }
        });
        act
    }

    /// Reads the list of folders behind the window. While it can't be read, the last one stays.
    fn list_folders(&mut self, ctx: &Context, index: &Arc<Index>) {
        if self.listing.is_none() && self.listed_at.is_none_or(|at| at.elapsed() > LIST_AGAIN) {
            let index = index.clone();
            let first = self.listed_at.replace(Instant::now()).is_none();
            let read = move || index.read_folders();
            self.listing = Some(if first { Later::start(read) } else { Later::look(read) });
        }
        if let Some(Ok(Ok(folders))) = later::arrived(&mut self.listing, ctx) {
            self.listed = folders;
        }
        ctx.request_repaint_after(LIST_AGAIN);
    }

    fn folders_dialog(&mut self, ctx: &Context, projects: &[ProjectInfo], unopened: &[PathBuf]) {
        let Some(index) = self.common.index.get().cloned() else {
            self.folders = false;
            return;
        };
        self.list_folders(ctx, &index);
        let folders = self.listed.clone();
        let (mut add, mut remove, mut rebuild, mut done) = (false, None, false, false);
        let close = components::modal_shell(ctx, "search_folders", "Where to Search", Some("Saved projects in these folders are searched. They are never changed."), 560., |ui| {
            // The shared folder is this app's own if the copy keeps to itself.
            let app = crate::spec::spec();
            let first = if app.data_dir_override().is_some() { app.name } else { crate::VERBATIM.name };
            let row = |ui: &mut Ui, title: &str, detail: Option<&Path>, trash: bool| {
                let mut clicked = false;
                ui.horizontal(|ui| {
                    ui.set_min_height(40.);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if trash {
                            clicked = components::icon_button(ui, 30., true, &format!("Stop searching {title}"), paint::paint_trash).on_hover_text("Stop searching this folder").clicked();
                        }
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.spacing_mut().item_spacing.y = 2.;
                            ui.add(Label::new(semibold(title)).truncate());
                            if let Some(path) = detail {
                                ui.add(Label::new(muted(path.to_string_lossy())).truncate());
                            }
                        });
                    });
                });
                clicked
            };
            for name in std::iter::once(first).chain(folders.apps.keys().map(String::as_str)) {
                row(ui, &[name, "projects"].join(" "), None, false);
            }
            ScrollArea::vertical().id_salt("search_folder_list").max_height(200.).show_following(ui, |ui| {
                for folder in &folders.added {
                    let name = folder.file_name().map_or_else(|| folder.to_string_lossy(), |n| n.to_string_lossy());
                    if row(ui, &name, Some(folder), true) {
                        remove = Some(folder.clone());
                    }
                }
            });
            let mut bad: Vec<(&Path, &str)> = projects.iter().filter_map(|p| Some((p.path.as_path(), p.problem.as_deref()?))).collect();
            let what = if bad.is_empty() { "Can't be opened" } else { "Can't be read" };
            bad.extend(unopened.iter().map(|p| (p.as_path(), "Another program is using it, or you have no permission to read it.")));
            if !bad.is_empty() {
                ui.add_space(8.);
                ui.label(semibold(what).color(YELLOW));
                ScrollArea::vertical().id_salt("search_bad").max_height(120.).show_following(ui, |ui| {
                    for (path, problem) in bad {
                        ui.add(Label::new(muted(path.to_string_lossy())).truncate()).on_hover_text(problem);
                    }
                });
            }
            components::modal_footer(ui, |ui| {
                done = ui.add(primary_button("Done").min_size(vec2(84., 34.))).clicked();
                add = ui.add(secondary_button("Add Folder")).clicked();
                rebuild = ui.add(secondary_button("Read Everything Again")).on_hover_text("If results look wrong or out of date").clicked();
            });
        });
        if let Some(folder) = remove {
            self.changing = Some(Later::start(move || index.remove_folder(&folder)));
        } else if add {
            if let Some(folder) = crate::file_dialog().set_title("Add a Folder to Search").pick_folder() {
                self.changing = Some(Later::start(move || index.add_folder(&folder)));
            }
        }
        if rebuild {
            let _ = self.orders.send(Order::Rebuild);
        }
        if close || done || rebuild {
            self.folders = false;
            self.listed_at = None;
        }
    }
}

struct Look {
    selected: bool,
    playing: bool,
    audio: bool,
    last: bool,
}

/// One result: play, when and who, the line between its neighbours, and Open.
fn line(ui: &mut Ui, n: usize, hit: &Hit, look: Look) -> (Response, Option<Do>) {
    let mut act = None;
    let background = ui.painter().add(Shape::Noop);
    let width = ui.available_width();
    // The line itself is clickable too, underneath its buttons.
    let clickable = UiBuilder::new().scope_id(Id::unique(("search_line", &hit.project_path, hit.line_index))).sense(Sense::CLICK);
    let response = ui.scope_builder(clickable, |ui| Frame::new().inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.set_width(width - 24.);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.;
            ui.scope(|ui| {
                // The answer about the audio can come while the keyboard is on the button. Turned
                // off, it would lose the keyboard, and Tab would begin again at the top.
                let reached = ui.memory(|m| m.has_focus(ui.next_auto_id()));
                if !look.audio && reached {
                    ui.multiply_opacity(ui.visuals().disabled_alpha());
                } else if !look.audio {
                    ui.disable();
                }
                let icon = if look.playing { paint::paint_stop } else { paint::paint_play };
                let name = if look.playing { "Stop" } else { "Play this line" };
                let missing = "The audio file isn't beside the project";
                if components::icon_button(ui, 30., false, name, icon).on_hover_text(if look.audio { name } else { missing }).on_disabled_hover_text(missing).clicked() {
                    act = Some(Do::Play(n));
                }
            });
            let open_w = 76.;
            let text_w = ui.available_width() - open_w - 10.;
            ui.allocate_ui_with_layout(vec2(text_w, 0.), Layout::top_down(Align::Min), |ui| {
                ui.set_width(text_w);
                ui.spacing_mut().item_spacing.y = 3.;
                ui.horizontal(|ui| {
                    ui.spacing_mut().interact_size.y = 18.;
                    ui.label(theme::mono(ui, format_timestamp(hit.start), 12.5).color(theme::MUTED));
                    ui.add(Label::new(semibold(&hit.speaker).color(theme::speaker_color(hit.speaker_index))).truncate());
                    if hit.similar {
                        ui.label(muted("Similar")).on_hover_text("Spelled a little differently from what you typed");
                    }
                });
                context(ui, hit.context_before.as_ref());
                words(ui, hit);
                context(ui, hit.context_after.as_ref());
            });
            if ui.add_sized([open_w, 34.], secondary_button("Open")).on_hover_text("Open in Review and play").clicked() {
                act = Some(Do::Open(n));
            }
        });
    })).response;
    let rect = response.rect;
    if act.is_none() && response.double_clicked() {
        act = Some(Do::Open(n));
    } else if act.is_none() && response.clicked() {
        act = Some(Do::Select(n));
    }
    let fill = if look.playing {
        theme::ROW_PLAYING
    } else if look.selected {
        theme::row_selected()
    } else if response.hovered() {
        theme::ROW_HOVER
    } else {
        theme::PANEL
    };
    let mut shapes = vec![Shape::rect_filled(rect.shrink2(vec2(1., 1.)), 10., fill)];
    if !look.last {
        shapes.push(Shape::line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0_f32, theme::HAIRLINE)));
    }
    if look.selected {
        // As Review marks its line. Clear of the card's round corners.
        let bar = Rect::from_min_max(rect.left_top() + vec2(1., 10.), pos2(rect.left() + 3.5, rect.bottom() - 10.));
        shapes.push(Shape::rect_filled(bar, 1., if look.playing { theme::GREEN } else { theme::accent() }));
    }
    ui.painter().set(background, Shape::Vec(shapes));
    (response, act)
}

fn context(ui: &mut Ui, line: Option<&ContextLine>) {
    let Some(l) = line else { return };
    ui.add(Label::new(muted(format!("{}: {}", l.speaker, l.text))).truncate().selectable(false));
}

/// The line with the found words marked. All marks lie under all the text, so none covers
/// the letters of the row above it.
fn words(ui: &mut Ui, hit: &Hit) {
    let mut job = marked(&hit.text, &hit.marks);
    job.wrap.max_width = ui.available_width();
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    let boxes = mark_boxes(&galley).into_iter().map(|b| Shape::rect_filled(b.translate(rect.min.to_vec2()), 3., theme::primary_bg()));
    ui.painter().extend(boxes);
    ui.painter().galley(rect.min, galley, INK);
}

fn mark_font() -> FontFamily {
    FontFamily::Name(theme::SEMIBOLD_FONT.into())
}

fn marked(text: &str, marks: &[std::ops::Range<usize>]) -> LayoutJob {
    let mut job = LayoutJob::default();
    let format = |on: bool| TextFormat {
        font_id: FontId::new(14., if on { mark_font() } else { FontFamily::Proportional }),
        color: INK,
        ..Default::default()
    };
    let mut at = 0;
    for m in marks {
        job.append(&text[at..m.start], 0., format(false));
        job.append(&text[m.clone()], 0., format(true));
        at = m.end;
    }
    job.append(&text[at..], 0., format(false));
    job
}

/// Where the marked words are in the laid out text: one box per mark and row.
fn mark_boxes(galley: &Galley) -> Vec<Rect> {
    let marks: Vec<_> = galley.job.sections.iter().filter(|s| s.format.font_id.family == mark_font()).map(|s| s.byte_range.start.0..s.byte_range.end.0).collect();
    let mut boxes = Vec::new();
    // egui keeps one glyph for every character of the text, but not which section it is from.
    let mut at = 0;
    for row in &galley.rows {
        let glyphs: Vec<_> = row.glyphs.iter().map(|g| {
            let mark = marks.iter().position(|m| m.contains(&at));
            at += g.chr.len_utf8();
            (mark, g)
        }).collect();
        // The line break itself has no glyph.
        at += usize::from(row.ends_with_newline);
        for run in glyphs.chunk_by(|a, b| a.0 == b.0).filter(|run| run[0].0.is_some()) {
            // A phrase that wraps leaves its space at the end of the row.
            let start = run[0].1.pos.x;
            let end = run.iter().rev().find(|(_, g)| !g.chr.is_whitespace()).map_or(start, |(_, g)| g.max_x());
            // Letters are placed within their row.
            boxes.push(Rect::from_x_y_ranges(row.pos.x + start - 1.5..=row.pos.x + end + 1.5, row.rect().y_range()));
        }
    }
    boxes
}

/// A state with nothing to press.
fn hint(ui: &mut Ui, title: &str, text: &str) {
    ui.add_space(72.);
    ui.vertical_centered(|ui| {
        ui.label(semibold(title).size(16.).color(INK));
        ui.add_space(4.);
        ui.label(muted(text));
    });
}

fn box_id() -> Id {
    Id::unique("search_box")
}

/// Puts the cursor in the box with its text selected, so typing starts a new search.
fn focus(ctx: &Context, chars: usize) {
    ctx.memory_mut(|m| m.request_focus(box_id()));
    let mut state = TextEdit::load_state(ctx, box_id()).unwrap_or_default();
    state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(chars))));
    state.store(ctx, box_id());
}

fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max { text.into() } else { text.chars().take(max - 1).chain(['…']).collect() }
}

fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG contrast between two solid colors.
    fn contrast(a: Color32, b: Color32) -> f32 {
        let light = |c: Color32| {
            let [r, g, b, _] = Rgba::from(c).to_array();
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        light(a).max(light(b)) / light(a).min(light(b))
    }

    #[test]
    fn marks_sit_on_their_words() {
        crate::spec::install(crate::VERBATIM);
        let ctx = Context::default();
        theme::install_fonts_and_theme(&ctx);
        let text = "Größe naïve \u{1F600} e\u{301}t cafe\nsecond rotate now";
        let marks: Vec<_> = ["naïve", "cafe", "rotate"].iter().map(|w| text.find(w).map(|i| i..i + w.len()).unwrap()).collect();
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            for width in [f32::INFINITY, 90.] {
                let mut job = marked(text, &marks);
                job.wrap.max_width = width;
                let galley = ui.fonts_mut(|f| f.layout_job(job));
                let boxes = mark_boxes(&galley);
                assert_eq!(boxes.len(), 3);
                for (mark, found) in marks.iter().zip(boxes) {
                    let x = |byte: usize| {
                        let chars = text[..byte].chars().count();
                        galley.pos_from_cursor(egui::text::CCursor::new(chars))
                    };
                    let (from, to) = (x(mark.start), x(mark.end));
                    assert!(found.y_range().contains(to.center().y), "{found:?} {to:?}");
                    assert!((found.right() - 1.5 - to.left()).abs() < 1.1, "{found:?} {to:?}");
                    // A wrapped word's start is also the end of the row above.
                    assert!((found.left() + 1.5 - from.left()).abs() < 1.1 || found.left() == -1.5, "{found:?} {from:?}");
                }
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn every_row_is_easy_to_read() {
        let palette = crate::VERBATIM.palette;
        for row in [theme::PANEL, theme::ROW_HOVER, theme::ROW_PLAYING, palette.row_selected] {
            let (hit, around) = (contrast(INK, row), contrast(theme::MUTED, row));
            println!("{row:?}: hit {hit:.1}, around it {around:.1}, mark on row {:.1}", contrast(palette.primary_bg, row));
            assert!(around >= 4.5 && hit >= around * 2., "{row:?}: {hit} {around}");
        }
        let mark = contrast(INK, palette.primary_bg);
        println!("marked word {mark:.1}");
        assert!(mark >= 4.5);
    }
}
