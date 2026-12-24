use crate::focus::Named;
use crate::audio::{
    builtin_decodable_tracks, default_track_selection, probe_audio_tracks, AudioTrackInfo,
};
use crate::storage::{AppSettings, TrackSelection, TranscriptionJobRecord};
use crate::focus::Following;
use crate::theme::{muted, semibold};
use egui::{Align, ComboBox, Layout, ScrollArea, Ui, Vec2};
use std::path::Path;

pub struct FileTracks {
    tracks: Vec<AudioTrackInfo>,
    layout: String,
    selection: TrackSelection,
    builtin: Option<Vec<bool>>,
}

impl FileTracks {
    fn probe(path: &Path, settings: &AppSettings, ffmpeg: bool) -> Self {
        let tracks = probe_audio_tracks(path, &settings.ffmpeg_override);
        let mut file = Self::new(tracks, settings);
        if !ffmpeg {
            file.builtin = Some(builtin_decodable_tracks(path));
        }
        file
    }

    /// Looks into all of these files, a few at a time. Each asks another program, which can take
    /// seconds.
    pub fn probe_all(files: &[std::path::PathBuf], settings: &AppSettings, ffmpeg: bool) -> Vec<Self> {
        files.chunks(4).flat_map(|some| {
            std::thread::scope(|scope| {
                let looking: Vec<_> = some.iter().map(|path| scope.spawn(|| Self::probe(path, settings, ffmpeg))).collect();
                looking.into_iter().map(|file| file.join().unwrap_or_else(|_| Self::new(vec![], settings))).collect::<Vec<_>>()
            })
        }).collect()
    }

    pub fn from_merged_files(files: &[std::path::PathBuf], settings: &AppSettings) -> Self {
        let tracks: Vec<AudioTrackInfo> = files
            .iter()
            .enumerate()
            .map(|(i, p)| AudioTrackInfo {
                index: i,
                codec: "audio".into(),
                channels: 2,
                is_default: i == 0,
                language: String::new(),
                title: p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Track")
                    .to_string(),
                bitrate_kbps: 0,
            })
            .collect();
        let mut file = Self::new(tracks, settings);
        file.selection.checked = (0..files.len()).collect();
        file
    }

    fn new(tracks: Vec<AudioTrackInfo>, settings: &AppSettings) -> Self {
        // Keep different track counts and language orders independent.
        let languages: Vec<_> = tracks
            .iter()
            .map(|t| {
                let code = t.language.to_ascii_lowercase();
                if code == "und" {
                    String::new()
                } else {
                    code
                }
            })
            .collect();
        let layout = format!("{}:{}", tracks.len(), languages.join(","));
        let mut selection =
            settings
                .track_selections
                .get(&layout)
                .cloned()
                .unwrap_or(TrackSelection {
                    checked: vec![],
                    mic: None,
                });
        selection.checked.retain(|&i| i < tracks.len());
        selection.checked.sort_unstable();
        selection.checked.dedup();
        selection.mic = selection.mic.filter(|i| selection.checked.contains(i));
        if selection.checked.is_empty() {
            selection.checked.extend(default_track_selection(&tracks));
        }
        Self {
            tracks,
            layout,
            selection,
            builtin: None,
        }
    }

    /// Selects these tracks if the file has them all.
    pub fn choose(&mut self, wanted: &TrackSelection) {
        if !wanted.checked.is_empty() && wanted.checked.iter().chain(&wanted.mic).all(|&i| i < self.tracks.len()) {
            self.selection = TrackSelection { checked: vec![], mic: None };
            for &i in wanted.checked.iter().chain(&wanted.mic) {
                self.set_checked(i, true);
            }
            self.selection.mic = wanted.mic;
        }
    }

    pub fn remember(&self, settings: &mut AppSettings) {
        settings
            .track_selections
            .insert(self.layout.clone(), self.selection.clone());
    }

    pub fn apply(&self, job: &mut TranscriptionJobRecord) {
        job.mic_track = self.selection.mic;
        job.audio_tracks = self
            .selection
            .checked
            .iter()
            .copied()
            .filter(|&i| Some(i) != job.mic_track)
            .collect();
    }

    pub fn needs_ffmpeg(&self) -> bool {
        self.builtin.as_ref().is_some_and(|supported| {
            self.selection
                .checked
                .iter()
                .any(|&i| !supported.get(i).copied().unwrap_or(false))
        })
    }

    pub fn has_mic(&self) -> bool {
        self.selection.mic.is_some()
    }

    pub fn main_count(&self) -> usize {
        self.selection.checked.len() - usize::from(self.has_mic())
    }

    pub fn count(&self) -> usize {
        self.tracks.len()
    }

    pub fn empty(&self) -> bool {
        self.selection.checked.is_empty()
    }

    fn set_checked(&mut self, index: usize, checked: bool) {
        let selection = &mut self.selection;
        if checked {
            if let Err(pos) = selection.checked.binary_search(&index) {
                selection.checked.insert(pos, index);
            }
        } else {
            selection.checked.retain(|&i| i != index);
            if selection.mic == Some(index) {
                selection.mic = None;
            }
        }
    }

    /// Two rows of a grid. They take the same room for every file, also for one that is still
    /// being looked at, so nothing below them moves when the tracks are known.
    pub fn rows(mut file: Option<&mut Self>, ui: &mut Ui) {
        ui.label(semibold("Audio Tracks"));
        let height = ui.spacing().interact_size.y;
        ui.allocate_ui_with_layout(Vec2::new(340.0, height), Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_size(Vec2::new(340.0, height));
            match &file {
                None => { ui.label(muted("Looking for audio tracks…")); }
                Some(file) if file.tracks.is_empty() => { ui.label("No audio tracks detected."); }
                Some(_) => {}
            }
            if let Some(file) = file.as_deref_mut().filter(|f| !f.tracks.is_empty()) {
                file.checkboxes(ui);
            }
        });
        ui.end_row();

        ui.label(semibold("Mic Track"));
        let mut none = Self { tracks: vec![], layout: String::new(), selection: TrackSelection { checked: vec![], mic: None }, builtin: None };
        let file = file.unwrap_or(&mut none);
        ui.add_enabled_ui(file.tracks.len() > 1 || file.has_mic(), |ui| {
            let label = file
                .selection
                .mic
                .map(|i| file.tracks[i].display_label())
                .unwrap_or_else(|| "None".to_owned());
            ComboBox::from_id_salt("dlg_mic_track").show_named(ui, "Your Microphone Track", 340.0, label, |ui| {
                    ui.selectable_value(&mut file.selection.mic, None, "None");
                    for &i in &file.selection.checked {
                        ui.selectable_value(
                            &mut file.selection.mic,
                            Some(i),
                            file.tracks[i].display_label(),
                        );
                    }
                });
        });
        ui.end_row();
    }

    fn checkboxes(&mut self, ui: &mut Ui) {
        // More than fit in one row scroll sideways.
        const FIT: usize = 7;
        if self.tracks.len() > FIT {
            ui.spacing_mut().interact_size.y = 20.0;
            ScrollArea::horizontal().id_salt("dlg_tracks").max_width(340.0).show_following(ui, |ui| ui.horizontal(|ui| self.each_checkbox(ui)));
        } else {
            self.each_checkbox(ui);
        }
    }

    fn each_checkbox(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.x = 14.0;
        for i in 0..self.tracks.len() {
            let mut checked = self.selection.checked.contains(&i);
            let response = ui
                .checkbox(&mut checked, (i + 1).to_string())
                .on_hover_text(self.tracks[i].display_label());
            if response.changed() {
                self.set_checked(i, checked);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tracks(count: usize) -> Vec<AudioTrackInfo> {
        (0..count)
            .map(|index| AudioTrackInfo {
                index,
                title: String::new(),
                codec: "aac".into(),
                channels: 2,
                bitrate_kbps: 0,
                language: String::new(),
                is_default: index == 1,
            })
            .collect()
    }

    #[test]
    fn five_checkboxes_appear_in_one_row_above_the_mic_picker() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts_and_theme(&ctx);
        let mut file = FileTracks::new(tracks(5), &AppSettings::default());
        let frame = |file: &mut FileTracks| {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(540.0, 360.0),
            ));
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::Grid::new("tracks")
                        .num_columns(2)
                        .show(ui, |ui| FileTracks::rows(Some(file), ui));
                });
            });
            output.textures_delta.clear();
            output
        };
        let _ = frame(&mut file);
        let output = frame(&mut file);
        let labels: std::collections::HashMap<_, _> = output
            .shapes
            .iter()
            .filter_map(|s| {
                if let egui::Shape::Text(t) = &s.shape {
                    Some((t.galley.text(), t.pos))
                } else {
                    None
                }
            })
            .collect();
        for i in ["1", "2", "3", "4", "5"] {
            assert_eq!(labels[i].y, labels["1"].y);
            assert!(labels[i].y < labels["Mic Track"].y);
            assert!(labels[i].x < 540.0);
        }
    }

    #[test]
    fn only_checked_tracks_are_used_and_the_mic_is_never_duplicated() {
        let mut settings = AppSettings::default();
        let mut file = FileTracks::new(tracks(5), &settings);
        assert_eq!(file.selection.checked, vec![1]);
        file.set_checked(3, true);
        file.set_checked(4, true);
        file.selection.mic = Some(3);
        file.remember(&mut settings);
        let saved = serde_json::to_string(&settings).unwrap();
        let settings: AppSettings = serde_json::from_str(&saved).unwrap();
        let mut reopened = FileTracks::new(tracks(5), &settings);
        let mut job = TranscriptionJobRecord::new("test".into(), "test.mkv".into(), &settings);
        reopened.apply(&mut job);
        assert_eq!(job.audio_tracks, [1, 4]);
        assert_eq!(job.mic_track, Some(3));
        reopened.set_checked(3, false);
        reopened.apply(&mut job);
        assert_eq!(job.mic_track, None);
        assert_eq!(job.audio_tracks, [1, 4]);
        assert_eq!(FileTracks::new(tracks(1), &settings).selection.checked, [0]);
    }

    #[test]
    fn a_choice_made_ahead_needs_all_of_its_tracks() {
        let wanted = TrackSelection { checked: vec![1], mic: Some(0) };
        let mut two = FileTracks::new(tracks(2), &AppSettings::default());
        two.choose(&wanted);
        assert_eq!(two.selection, TrackSelection { checked: vec![0, 1], mic: Some(0) });
        assert_eq!(two.main_count(), 1);
        let mut one = FileTracks::new(tracks(1), &AppSettings::default());
        one.choose(&wanted);
        assert_eq!(one.selection, TrackSelection { checked: vec![0], mic: None });
    }

    #[test]
    fn unchecked_unsupported_tracks_do_not_require_ffmpeg() {
        let mut file = FileTracks::new(tracks(3), &AppSettings::default());
        file.builtin = Some(vec![false, true, false]);
        assert!(!file.needs_ffmpeg());
        file.set_checked(2, true);
        assert!(file.needs_ffmpeg());
        file.set_checked(2, false);
        file.set_checked(1, false);
        assert!(file.empty());
    }

    #[test]
    fn alternate_languages_follow_default_until_selected() {
        let mut entries = tracks(2);
        entries[0].language = "jpn".into();
        entries[1].language = "eng".into();
        let file = FileTracks::new(entries, &AppSettings::default());
        assert_eq!(file.selection.checked, [1]);
        assert!(!file.has_mic());
    }
}
