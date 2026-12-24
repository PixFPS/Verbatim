//! A project file that can't be read, and the backup from its last save.
use super::{components, VerbatimApp};
use crate::project::backup_path;
use crate::theme::{self, muted, INK};
use egui::{Context, RichText, Vec2};
use std::path::{Path, PathBuf};

pub(super) struct Damaged(pub(super) PathBuf);

impl Damaged {
    /// A project that didn't open but has a backup beside it.
    pub(super) fn check(path: &Path) -> Option<Self> {
        (path.is_file() && backup_path(path).is_file()).then(|| Self(path.into()))
    }
}

impl VerbatimApp {
    pub(super) fn show_damaged(&mut self, ctx: &Context) {
        let Some(Damaged(path)) = &self.damaged else { return };
        let path = path.clone();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let (mut open, mut cancel) = (false, false);
        let closed = components::modal_shell(ctx, "Damaged Project", "Project Can't Be Read", None, 480.0, |ui| {
            ui.label(RichText::new(format!("“{name}” is damaged. There is a backup from before its last save.")).color(INK));
            ui.add_space(4.0);
            ui.label(muted("Opening the backup makes a new file. The damaged file stays where it is."));
            components::modal_footer(ui, |ui| {
                open = ui.add(theme::primary_button("Open Backup").min_size(Vec2::new(116.0, 36.0))).clicked();
                cancel = ui.add(theme::secondary_button("Cancel").min_size(Vec2::new(86.0, 36.0))).clicked();
            });
        });
        if open || cancel || closed {
            self.damaged = None;
        }
        if open {
            // Another project may have been opened in the meantime, and is saved first.
            self.open(path, super::opening::How::Backup);
        }
    }
}
