//! Writing the smart previews of a whole folder, which the user asked for.
//!
//! Only one folder is written at a time. The smart previews of opened and edited photos are in
//! `saving.rs`.

use std::path::PathBuf;

use gpui::Context;
use rohditor_engine::smart_previews::{FolderEvent, FolderRun, FolderSummary};

use super::Session;

/// How far the smart previews of a folder are. The end stays until it is dismissed, because a
/// folder can take long enough to walk away from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderPreviews {
    Running {
        done: usize,
        /// `None` while the folder is looked through.
        total: Option<usize>,
        cancelling: bool,
    },
    /// An error when the folder could not be read.
    Ended(Result<FolderSummary, String>),
}

/// The folder last asked for.
pub(super) struct ActiveFolder {
    progress: FolderPreviews,
    /// Held back until the queued sidecar saves are on disk.
    waiting: Option<PathBuf>,
    run: Option<FolderRun>,
}

impl Session {
    pub fn folder_previews(&self) -> Option<&FolderPreviews> {
        self.folder_previews.as_ref().map(|folder| &folder.progress)
    }

    /// Whether the smart previews of a folder are being written.
    pub fn writing_folder_previews(&self) -> bool {
        matches!(self.folder_previews(), Some(FolderPreviews::Running { .. }))
    }

    /// Write the missing and outdated smart previews of `folder` and its subfolders, also when the
    /// setting "Write smart previews" is off. Does nothing while another folder is written.
    pub fn write_folder_previews(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if self.writing_folder_previews() {
            return;
        }
        // They follow the saved edits, and the open photo may be in the folder.
        self.save_now();
        self.saves.retry();
        self.folder_previews = Some(ActiveFolder {
            progress: FolderPreviews::Running {
                done: 0,
                total: None,
                cancelling: false,
            },
            waiting: Some(folder),
            run: None,
        });
        self.begin_folder_previews();
        cx.notify();
    }

    /// Start once no sidecar save is in flight. Called again from `tick` while waiting.
    pub(super) fn begin_folder_previews(&mut self) {
        if self.saves.pending() {
            return;
        }
        let Some(active) = self.folder_previews.as_mut() else {
            return;
        };
        if let Some(folder) = active.waiting.take() {
            let settings = &self.renderer.settings;
            active.run = Some(self.smart_previews.write_folder(
                folder,
                settings.render_options(),
                settings.auto_noise_reduction(),
                self.wake.clone(),
            ));
        }
    }

    /// Stop after the photo being written. The smart previews written so far stay.
    pub fn cancel_folder_previews(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.folder_previews.as_mut() else {
            return;
        };
        if let FolderPreviews::Running { cancelling, .. } = &mut active.progress {
            *cancelling = true;
        }
        match &active.run {
            Some(run) => run.cancel(),
            // Not started yet.
            None => self.folder_previews = None,
        }
        cx.notify();
    }

    /// Stop showing how the last folder ended.
    pub fn dismiss_folder_previews(&mut self, cx: &mut Context<Self>) {
        if !self.writing_folder_previews() {
            self.folder_previews = None;
            cx.notify();
        }
    }

    /// Take over what the writer reported since the last call.
    pub(super) fn process_folder_previews(&mut self) {
        let Some(active) = self.folder_previews.as_mut() else {
            return;
        };
        let events: Vec<_> = (active.run.iter())
            .flat_map(FolderRun::try_events)
            .collect();
        for event in events {
            match event {
                FolderEvent::Progress { done, total } => {
                    if let FolderPreviews::Running {
                        done: shown,
                        total: known,
                        ..
                    } = &mut active.progress
                    {
                        (*shown, *known) = (done, Some(total));
                    }
                }
                FolderEvent::Finished(result) => {
                    active.progress = FolderPreviews::Ended(result);
                    active.run = None;
                }
            }
        }
    }
}
