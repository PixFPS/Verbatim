//! Recordings that were never transcribed: offered on the Record page after a crash, power
//! loss or closed window, and kept on disk until their job's project has its own copy.
use crate::focus::Following;
use super::{closing::Unsaved, components, deleting::Doomed, recorder_view::RecorderAction, VerbatimApp};
use crate::audio::recording_file::{self, audio_path, find_unfinished, RecordingFile, Unfinished};
use crate::audio::TARGET_SAMPLE_RATE;
use crate::project::format_timestamp;
use crate::storage::{JobStatus, TranscriptionJobRecord};
use crate::theme::{accent, muted, overlay_bars, panel_frame, primary_button, secondary_button, section_title, semibold, INK, YELLOW};
use crate::worker::WorkerCommand;
use eframe::egui;
use egui::{Align, Layout, Margin, Rect, ScrollArea, Ui, Vec2};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Another copy may still be letting go of a recording at startup, so look again.
const LOOK_EVERY: Duration = Duration::from_secs(3);
/// Playing loads the audio into memory. This is plenty to tell what a recording is.
const PLAY_SECS: f64 = 300.0;

/// Tells one recording from all others while the app runs. Places in the lists change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct HeldId(u64);

impl HeldId {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// A recording whose job is waiting or running.
struct Held {
    id: HeldId,
    job_source: String,
    title: String,
    file: Option<RecordingFile>,
    /// Only when the file on disk is missing something.
    samples: Option<Arc<Vec<f32>>>,
}

impl Held {
    fn only_in_memory(&self) -> bool {
        self.samples.is_some() && !Path::new(&self.job_source).is_file()
    }
}

struct Loading {
    title: String,
    file: RecordingFile,
    samples: Result<Vec<f32>, String>,
}

pub(super) struct Recovery {
    root: PathBuf,
    found: Vec<Unfinished>,
    looked_at: Instant,
    /// Being discarded.
    going: Vec<PathBuf>,
    held: Vec<Held>,
    /// Recordings that could be saved neither to disk nor as a job. Gone when the app closes.
    in_memory: Vec<Held>,
    loading: Option<(PathBuf, Receiver<Loading>)>,
    last_warning: Option<&'static str>,
    device_lost: bool,
}

enum RowAction {
    Recover,
    Play,
    StopPlaying,
    Discard,
}

impl Recovery {
    pub fn new(jobs: &[TranscriptionJobRecord]) -> Self {
        let root = recording_file::recordings_dir();
        // The app may have closed between finishing a job and cleaning up after it.
        for source in find_unfinished(&root).iter().filter_map(|r| r.job_source.as_deref()) {
            let done = jobs.iter().find(|j| j.source_path == source && j.status == JobStatus::Completed);
            if let Some(project) = done.and_then(|j| j.project_path.as_deref()) {
                recording_file::clean_up_finished(&root, source, Path::new(project), None);
            }
        }
        Self {
            found: find_unfinished(&root),
            root,
            looked_at: Instant::now(),
            going: Vec::new(),
            held: Vec::new(),
            in_memory: Vec::new(),
            loading: None,
            last_warning: None,
            device_lost: false,
        }
    }

    pub fn count(&self) -> usize {
        self.found.len() + self.in_memory.len()
    }

    /// Closing the app now would lose something.
    pub fn busy(&self) -> bool {
        self.loading.is_some() || !self.in_memory.is_empty()
    }

    pub fn startup_message(&self) -> Option<&'static str> {
        match self.found.len() {
            0 => None,
            1 => Some("A recording was not transcribed. You can recover it in Record."),
            _ => Some("Some recordings were not transcribed. You can recover them in Record."),
        }
    }

    #[cfg(test)]
    pub fn look_in(&mut self, root: PathBuf) {
        self.root = root;
        self.look();
    }

    #[cfg(test)]
    pub fn pretend_held(&mut self, title: &str, job_source: &str, samples: Vec<f32>) {
        self.held.push(Held { id: HeldId::new(), job_source: job_source.into(), title: title.into(), file: None, samples: Some(samples.into()) });
    }

    /// The first sample of each recording that no file holds.
    #[cfg(test)]
    pub fn levels_in_memory(&mut self) -> Vec<f32> {
        self.unsaved().filter_map(|h| h.samples.as_ref()?.first().copied()).collect()
    }

    /// As if Recover was clicked on the first recording, which is read for as long as this lives.
    #[cfg(test)]
    pub fn pretend_recovering(&mut self) -> Box<dyn std::any::Any> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.loading = Some((self.found[0].dir.clone(), rx));
        Box::new(tx)
    }

    /// Before the user's delete: nothing may hold the files of this job's recording.
    pub fn let_go(&mut self, job_source: &str) {
        drop(self.release(job_source));
    }

    pub fn root(&self) -> PathBuf {
        self.root.clone()
    }

    pub fn look(&mut self) {
        self.found = find_unfinished(&self.root);
        self.found.retain(|found| !self.going.contains(&found.dir));
        self.looked_at = Instant::now();
    }

    pub fn job_finished(&mut self, job_source: &str, project_file: &Path) {
        let file = self.release(job_source).and_then(|h| h.file);
        let (root, source, project) = (self.root.clone(), job_source.to_string(), project_file.to_path_buf());
        // Checking the copy and syncing it can take a moment for a long recording.
        std::thread::spawn(move || recording_file::clean_up_finished(&root, &source, &project, file));
    }

    /// While the job's own audio exists, Retry in Projects covers it. The recording stays
    /// on disk either way and is offered again at the next start.
    pub fn job_failed(&mut self, job_source: &str) {
        if Path::new(job_source).is_file() {
            return;
        }
        if let Some(held) = self.release(job_source) {
            if held.samples.is_some() {
                self.in_memory.push(held);
            } else {
                drop(held); // Unlocks the file, so it can be found again.
            }
            self.look();
        }
    }

    /// Recordings that no file holds completely: the ones listed as such, and any whose job
    /// has not saved its audio yet.
    fn unsaved(&mut self) -> impl Iterator<Item = &mut Held> {
        self.in_memory.iter_mut().chain(&mut self.held).filter(|h| h.only_in_memory())
    }

    pub fn has_unsaved(&self) -> bool {
        self.in_memory.iter().chain(&self.held).any(Held::only_in_memory)
    }

    pub fn keep_in_memory(&mut self, title: &str, samples: Vec<f32>, file: Option<RecordingFile>) -> HeldId {
        let id = HeldId::new();
        let title = if title.trim().is_empty() { "Recording" } else { title.trim() };
        self.in_memory.push(Held { id, job_source: String::new(), title: title.into(), file, samples: Some(samples.into()) });
        id
    }

    /// Tries to get every recording out of memory and onto the disk, for the next start.
    /// If that fails, it names the first one that is left, and how many more there are.
    pub fn store_in_memory(&mut self) -> Result<(), Unsaved> {
        let root = self.root.clone();
        let mut failed = Vec::new();
        for held in self.unsaved() {
            let samples = held.samples.as_ref().map(|s| s.as_slice()).unwrap_or_default();
            match recording_file::store(&root, &held.title, samples, &mut held.file) {
                Ok(file) => (held.file, held.samples) = (Some(file), None),
                Err(e) => failed.push((held.id, held.title.clone(), format!("It can't be saved to disk: {e}"))),
            }
        }
        self.drop_stored();
        let more = failed.len().saturating_sub(1);
        failed.into_iter().next().map_or(Ok(()), |(id, title, why)| Err(Unsaved::Recording { id, title, why, more }))
    }

    /// The sound of this recording, if no file holds it. It stays in memory until
    /// [`forget_exported`](Self::forget_exported).
    pub fn only_in_memory(&mut self, id: HeldId) -> anyhow::Result<Arc<Vec<f32>>> {
        let held = self.unsaved().find(|h| h.id == id).ok_or_else(|| anyhow::anyhow!("The recording is on disk now. Press Try Again."))?;
        Ok(held.samples.clone().unwrap_or_default())
    }

    /// All of this recording is safe where the user wanted it.
    pub fn forget_exported(&mut self, id: HeldId) {
        if let Some(held) = self.unsaved().find(|h| h.id == id) {
            held.samples = None;
        }
        self.drop_stored();
    }

    fn drop_stored(&mut self) {
        let before = self.in_memory.len();
        self.in_memory.retain(|h| h.samples.is_some());
        if self.in_memory.len() != before {
            self.look();
        }
    }

    fn release(&mut self, job_source: &str) -> Option<Held> {
        let at = self.held.iter().position(|h| h.job_source == job_source)?;
        Some(self.held.remove(at))
    }

    /// Returns the clicked button and its row.
    fn show(&self, ui: &mut Ui, playing: Option<&Path>, rows_h: f32) -> Option<(RowAction, Row)> {
        let mut clicked = None;
        ui.horizontal(|ui| {
            ui.label(section_title("Unfinished Recordings"));
            ui.add_space(8.0);
            ui.label(muted("These were not transcribed yet."));
        });
        ui.add_space(6.0);
        // The bar lies over the row's margin, so buttons stay put when it appears.
        ui.spacing_mut().scroll = overlay_bars();
        ScrollArea::vertical().id_salt("unfinished_scroll").max_height(rows_h).min_scrolled_height(rows_h.min(140.0)).auto_shrink([false, true]).show_following(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            let loading = self.loading.as_ref().map(|(dir, _)| dir);
            for held in &self.in_memory {
                let secs = held.samples.as_ref().map_or(0, |s| s.len()) as f64 / TARGET_SAMPLE_RATE as f64;
                let detail = format!("{}  ·  Only in memory. Free up disk space, then recover it.", format_timestamp(secs));
                if let Some(action) = row(ui, ("held", held.id), &held.title, &detail, true, None, loading.is_none(), false) {
                    clicked = Some((action, Row::InMemory(held.id)));
                }
            }
            for rec in &self.found {
                let length = format_timestamp(rec.duration_secs);
                let detail = match rec.started_at {
                    Some(at) => format!("{length}  ·  Started {}", at.with_timezone(&chrono::Local).format("%d %b %Y, %H:%M")),
                    None => length,
                };
                let playing = playing == Some(audio_path(&rec.dir).as_path());
                if let Some(action) = row(ui, &rec.dir, &rec.title, &detail, false, Some(playing), loading.is_none(), loading == Some(&rec.dir)) {
                    clicked = Some((action, Row::OnDisk(rec.clone())));
                }
            }
        });
        clicked
    }
}

enum Row {
    InMemory(HeldId),
    OnDisk(Unfinished),
}

#[allow(clippy::too_many_arguments)]
fn row(ui: &mut Ui, key: impl std::hash::Hash + std::fmt::Debug, title: &str, detail: &str, warn: bool, playing: Option<bool>, idle: bool, loading: bool) -> Option<RowAction> {
    let mut action = None;
    panel_frame().inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| components::own(ui, ("unfinished", key), |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let label = if loading { "Recovering…" } else { "Recover" };
                let recover = primary_button(label).min_size(Vec2::new(120.0, 34.0));
                if ui.add_enabled(idle, recover).on_hover_text("Transcribe this recording with the options above").clicked() {
                    action = Some(RowAction::Recover);
                }
                ui.add_enabled_ui(idle, |ui| {
                    if components::icon_button(ui, 30.0, true, if playing.is_some() { "Move to the Recycle Bin" } else { "Discard this recording" }, crate::paint::paint_trash)
                        .on_hover_text(if playing.is_some() { "Move to the Recycle Bin" } else { "Discard this recording" })
                        .clicked()
                    {
                        action = Some(RowAction::Discard);
                    }
                });
                if let Some(playing) = playing {
                    let play = secondary_button(if playing { "Stop" } else { "Play" }).min_size(Vec2::new(72.0, 34.0));
                    if ui.add_enabled(idle, play).clicked() {
                        action = Some(if playing { RowAction::StopPlaying } else { RowAction::Play });
                    }
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(egui::Label::new(semibold(title).color(INK)).truncate());
                    let detail = if warn { muted(detail).color(YELLOW) } else { muted(detail) };
                    ui.add(egui::Label::new(detail).truncate());
                });
            });
        });
    }));
    action
}

impl VerbatimApp {
    /// For tests: Stop & Transcribe without a microphone.
    #[doc(hidden)]
    pub fn stop_and_transcribe_for_test(&mut self, title: &str, samples: Vec<f32>) {
        let memory = std::sync::Arc::new(parking_lot::Mutex::new(samples.clone()));
        let file = recording_file::RecordingWriter::start(&recording_file::recordings_dir(), title, memory).finish();
        self.transcribe_recording(title.into(), samples, false, 0, Some(file));
    }

    /// Stop & Transcribe and Recover both end here.
    pub(super) fn transcribe_recording(
        &mut self,
        title: String,
        samples: Vec<f32>,
        diarize: bool,
        speaker_count: usize,
        file: Option<RecordingFile>,
    ) {
        if samples.len() > crate::audio::MAX_WAV_SAMPLES {
            return self.transcribe_in_parts(title, samples, diarize, speaker_count, file);
        }
        let mut job = TranscriptionJobRecord::new(title.clone(), String::new(), &self.settings);
        job.source_path = crate::models::projects_dir()
            .join(format!("rec-{}", job.id)).join("audio.wav")
            .to_string_lossy().into_owned();
        job.diarize = diarize;
        job.speaker_count = speaker_count;
        job.status = JobStatus::Queued;
        job.stage = "Saving recording...".into();
        if let Some(Err(e)) = file.as_ref().map(|f| f.set_job_source(&job.source_path)) {
            tracing::warn!("Could not note the job of a recording: {e}");
        }
        let on_disk = file.as_ref().is_some_and(|f| f.complete);
        self.recovery.held.push(Held {
            id: HeldId::new(),
            job_source: job.source_path.clone(),
            title,
            file,
            samples: (!on_disk).then(|| Arc::new(samples.clone())),
        });
        let command = WorkerCommand::TranscribeRecordedAudio {
            job: job.clone(),
            samples,
            settings: self.settings.clone(),
        };
        self.start_job(job, command, true);
    }

    /// For more than 37 hours, which is all that one WAV file can hold.
    fn transcribe_in_parts(&mut self, title: String, samples: Vec<f32>, diarize: bool, speaker_count: usize, file: Option<RecordingFile>) {
        let longest = crate::audio::MAX_WAV_SAMPLES;
        match recording_file::store_parts(&self.recovery.root, &title, &samples, longest) {
            Ok(parts) => {
                for ((title, part), samples) in parts.into_iter().zip(samples.chunks(longest)) {
                    self.transcribe_recording(title, samples.to_vec(), diarize, speaker_count, Some(part));
                }
                if let Some(Err(e)) = file.map(RecordingFile::delete) {
                    tracing::warn!("Kept a recording that is now in parts: {e}");
                }
            }
            Err(e) => {
                self.status_line = format!("Could not split the recording into parts: {e}");
                // A complete file is offered again as it is.
                if !file.as_ref().is_some_and(|f| f.complete) {
                    self.recovery.keep_in_memory(&title, samples, file);
                }
            }
        }
    }

    pub(super) fn poll_recovery(&mut self) {
        if let Some(slept) = self.recorder.poll() {
            self.status_line = format!("{} That time is not in the recording.", super::recorder_view::slept_note(slept));
        }
        if self.recorder.device_lost() != self.recovery.device_lost {
            self.recovery.device_lost = !self.recovery.device_lost;
            if self.recovery.device_lost {
                self.status_line = super::recorder_view::DEVICE_LOST.into();
            }
        }
        let warning = self.recorder.disk_warning();
        if warning != self.recovery.last_warning {
            self.recovery.last_warning = warning;
            if let Some(warning) = warning {
                self.status_line = format!("{warning} Recording continues in memory.");
            }
        }
        // A recording being loaded is locked by this process, and its row must stay.
        if !self.recorder.active && self.recovery.loading.is_none() && self.recovery.looked_at.elapsed() >= LOOK_EVERY {
            self.recovery.look();
        }
        let Some((_, rx)) = &self.recovery.loading else { return };
        let loaded = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            loaded => loaded.ok(),
        };
        self.recovery.loading = None;
        match loaded {
            Some(Loading { title, file, samples: Ok(samples) }) => {
                let (diarize, count) = (self.recorder_view.diarize_on_finish, self.recorder_view.speaker_count);
                self.transcribe_recording(title, samples, diarize, count, Some(file));
            }
            Some(Loading { samples: Err(e), .. }) => self.status_line = format!("Could not read the recording: {e}"),
            None => self.status_line = "Could not read the recording.".into(),
        }
        self.recovery.look();
    }

    /// Unfinished recordings go below the recording controls, which never move.
    pub(super) fn show_record_page(&mut self, ui: &mut Ui) -> RecorderAction {
        let playing = self.player.last_meta.as_ref()
            .filter(|_| self.player.is_playing())
            .map(|m| m.audio_path.clone());
        let offer = !self.recorder.active && self.recovery.count() > 0;
        if self.recorder.active && playing.as_ref().is_some_and(|p| p.starts_with(&self.recovery.root)) {
            // Its Stop button is hidden now, and loopback would record it.
            self.player.stop();
        }
        if !offer {
            return self.recorder_view.show(ui, &self.settings, &mut self.recorder, offer);
        }
        let height = ui.available_height();
        let mut clicked = None;
        let action = if height < 640.0 {
            // No room for both, so the page scrolls and a button at the top leads there.
            let right = ui.max_rect().right();
            ui.spacing_mut().scroll = overlay_bars();
            let action = ScrollArea::vertical().id_salt("record_page").auto_shrink([false, false]).show_following(ui, |ui| {
                let button = Rect::from_min_size(egui::pos2(right - 150.0, ui.max_rect().top()), Vec2::new(150.0, 30.0));
                // Drawn over the empty end of the page title, taking no space of its own.
                let mut corner = ui.new_child(egui::UiBuilder::new().max_rect(button).layout(Layout::right_to_left(Align::Center)));
                let jump = corner.add(components::ghost_button("Show Unfinished", accent())).clicked();
                let action = self.recorder_view.show(ui, &self.settings, &mut self.recorder, offer);
                ui.add_space(12.0);
                let list = ui.scope(|ui| clicked = self.recovery.show(ui, playing.as_deref(), f32::INFINITY)).response;
                if jump {
                    list.scroll_to_me(Some(Align::Max));
                }
                action
            });
            action.inner
        } else {
            // Room for two recordings, or one in a lower window. The rest scroll.
            let rows_h = if height < 720.0 { 66.0 } else { 140.0 };
            egui::Panel::bottom("unfinished_recordings")
                .frame(egui::Frame::NONE.inner_margin(Margin { top: 12, ..Margin::ZERO }))
                .show_separator_line(false)
                .resizable(false)
                .show(ui, |ui| clicked = self.recovery.show(ui, playing.as_deref(), rows_h));
            self.recorder_view.show(ui, &self.settings, &mut self.recorder, offer)
        };
        match clicked {
            Some((action, Row::InMemory(id))) => self.on_memory_row(action, id),
            Some((action, Row::OnDisk(rec))) => self.on_file_row(action, rec, ui.ctx()),
            None => {}
        }
        action
    }

    fn on_memory_row(&mut self, action: RowAction, id: HeldId) {
        let Some(at) = self.recovery.in_memory.iter().position(|h| h.id == id) else { return };
        let mut held = self.recovery.in_memory.remove(at);
        match action {
            RowAction::Recover => {
                let (diarize, count) = (self.recorder_view.diarize_on_finish, self.recorder_view.speaker_count);
                self.transcribe_recording(held.title, held.samples.map(Arc::unwrap_or_clone).unwrap_or_default(), diarize, count, held.file);
            }
            _ => {
                let Held { file, title, .. } = &mut held;
                let (file, title) = (file.take(), title.clone());
                self.discard_recording(title, file, Some(held));
            }
        }
    }

    fn on_file_row(&mut self, action: RowAction, rec: Unfinished, ctx: &egui::Context) {
        let audio = audio_path(&rec.dir);
        if !matches!(action, RowAction::Play) && self.player.last_meta.as_ref().is_some_and(|m| m.audio_path == audio) {
            self.player.stop();
            // Its file is about to go, so the player bar must not offer it again.
            self.player.last_meta = None;
        }
        match action {
            RowAction::StopPlaying => {}
            RowAction::Play => {
                let result = recording_file::repair_header(&rec.dir).map_err(Into::into).and_then(|()| {
                    self.player.play_segment(
                        &audio, usize::MAX, 0.0, rec.duration_secs.min(PLAY_SECS), PLAY_SECS,
                        "Recording".into(), "audio".into(), rec.title.clone(),
                    )
                });
                if let Err(e) = result {
                    self.status_line = format!("Could not play the recording: {e}");
                }
            }
            RowAction::Recover => match RecordingFile::claim(&rec.dir) {
                Ok(file) => {
                    let (tx, rx) = std::sync::mpsc::channel();
                    let (ctx, dir) = (ctx.clone(), rec.dir.clone());
                    std::thread::spawn(move || {
                        let samples = file.read_samples().map_err(|e| e.to_string());
                        let _ = tx.send(Loading { title: rec.title, file, samples });
                        ctx.request_repaint();
                    });
                    self.recovery.loading = Some((dir, rx));
                }
                Err(e) => self.status_line = format!("Could not recover the recording: {e}"),
            },
            RowAction::Discard => match RecordingFile::claim(&rec.dir) {
                Ok(file) => {
                    self.discard_recording(rec.title, Some(file), None);
                }
                Err(e) => self.status_line = format!("Could not discard the recording: {e}"),
            },
        }
    }

    /// Its row goes at once. It comes back if Windows can't recycle the files, and so does what
    /// was `held` in memory.
    fn discard_recording(&mut self, title: String, file: Option<RecordingFile>, held: Option<Held>) {
        let dir = file.as_ref().map(|f| f.dir.clone());
        self.recovery.going.extend(dir.clone());
        self.recovery.look();
        self.write_behind(move || file.map_or(Ok(()), RecordingFile::discard), move |app, result| {
            app.recovery.going.retain(|going| Some(going) != dir.as_ref());
            let result = result.unwrap_or_else(|stopped| Err(stopped.into()));
            if result.is_err() {
                app.recovery.in_memory.extend(held);
            }
            match (result, dir) {
                (Err(e), Some(dir)) => app.delete_failed(&e, &title, Doomed::Recording(dir)),
                _ => app.status_line = "Discarded the recording.".into(),
            }
            app.recovery.look();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_save_offers_the_recording_again_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("audio.wav");
        let held = |samples: Option<Vec<f32>>| Held { id: HeldId::new(), job_source: source.to_string_lossy().into(), title: "Call".into(), file: None, samples: samples.map(Arc::new) };
        let mut recovery = Recovery {
            root: dir.path().join("recordings"), found: vec![], looked_at: Instant::now(),
            going: vec![], held: vec![held(Some(vec![0.5; 16000]))], in_memory: vec![], loading: None, last_warning: None, device_lost: false,
        };
        // Saved, but the transcription failed: Retry has the audio.
        std::fs::write(&source, "audio").unwrap();
        recovery.job_failed(&source.to_string_lossy());
        assert_eq!((recovery.held.len(), recovery.count(), recovery.busy()), (1, 0, false));
        // Never saved: the only copy is the one in memory, and an update must not close the app.
        std::fs::remove_file(&source).unwrap();
        recovery.job_failed(&source.to_string_lossy());
        assert_eq!((recovery.held.len(), recovery.count(), recovery.busy()), (0, 1, true));
        assert_eq!(recovery.in_memory[0].samples.as_ref().unwrap().len(), 16000);
    }
}
