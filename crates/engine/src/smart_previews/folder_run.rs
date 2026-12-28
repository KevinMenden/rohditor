//! Writing the smart previews of a whole folder because the user asked for it.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::vec;

use rohditor_catalog::{ScanError, list_folder};
use rohditor_core::{CancellationToken, PipelineError, RenderOptions};

use super::{RefreshError, is_rejected};
use crate::wake::{EventSink, WakeFn};

/// What became of the photos of a folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderSummary {
    /// The photos in the folder and its subfolders, also those a cancelled run did not get to.
    pub total: usize,
    pub written: usize,
    pub up_to_date: usize,
    /// Rejected photos, which were left alone.
    pub rejected: usize,
    /// The photos without a new smart preview, and why.
    pub failed: Vec<(PathBuf, String)>,
    /// Subfolders that could not be read, so that their photos are in none of the numbers.
    pub unreadable_folders: usize,
    pub cancelled: bool,
}

impl FolderSummary {
    /// The photos that were dealt with.
    #[must_use]
    pub const fn done(&self) -> usize {
        self.written + self.up_to_date + self.rejected + self.failed.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderEvent {
    /// `done` of `total` photos were dealt with.
    Progress { done: usize, total: usize },
    /// Always the last event. An error when the folder itself could not be read.
    Finished(Result<FolderSummary, String>),
}

/// A folder whose smart previews are being written (see
/// [`SmartPreviewWriter::write_folder`](super::SmartPreviewWriter::write_folder)). Dropping it
/// cancels the rest.
pub struct FolderRun {
    events: Receiver<FolderEvent>,
    cancellation: CancellationToken,
}

impl FolderRun {
    /// Stop soon. The run still ends with [`FolderEvent::Finished`].
    pub fn cancel(&self) {
        self.cancellation.cancel();
    }

    pub fn try_events(&self) -> impl Iterator<Item = FolderEvent> + '_ {
        self.events.try_iter()
    }
}

impl Drop for FolderRun {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// The photos in a folder and all its subfolders.
#[derive(Debug, Default)]
pub struct FolderPhotos {
    /// Folder by folder, each in the order the library shows.
    pub photos: Vec<PathBuf>,
    /// How many subfolders could not be read. They are skipped.
    pub unreadable_folders: usize,
}

/// List the RAW files in `folder` and its subfolders. Hidden folders and symbolic links are
/// skipped. Once `cancellation` is triggered, the list ends early.
///
/// # Errors
///
/// When `folder` itself cannot be read.
pub fn photos_below(
    folder: &Path,
    cancellation: &CancellationToken,
) -> Result<FolderPhotos, ScanError> {
    let top = list_folder(folder)?;
    let mut found = FolderPhotos {
        photos: top.files,
        unreadable_folders: 0,
    };
    let mut waiting = top.folders;
    waiting.reverse();
    while let Some(folder) = waiting.pop() {
        if cancellation.is_cancelled() {
            break;
        }
        match list_folder(&folder) {
            Ok(listing) => {
                found.photos.extend(listing.files);
                waiting.extend(listing.folders.into_iter().rev());
            }
            Err(error) => {
                tracing::warn!(%error, "skipping a subfolder");
                found.unreadable_folders += 1;
            }
        }
    }
    Ok(found)
}

/// The worker's side of a [`FolderRun`].
pub(super) struct FolderJob {
    folder: PathBuf,
    /// The editor's settings when the run was started.
    pub(super) render_options: RenderOptions,
    pub(super) automatic_noise_reduction: bool,
    pub(super) cancellation: CancellationToken,
    /// The photos still to be dealt with; `None` until the folder was looked through.
    waiting: Option<vec::IntoIter<PathBuf>>,
    summary: FolderSummary,
    events: EventSink<FolderEvent>,
}

impl FolderJob {
    pub(super) fn new(
        folder: PathBuf,
        render_options: RenderOptions,
        automatic_noise_reduction: bool,
        wake: WakeFn,
    ) -> (Self, FolderRun) {
        let (sender, events) = mpsc::channel();
        let cancellation = CancellationToken::new();
        let job = Self {
            folder,
            render_options,
            automatic_noise_reduction,
            cancellation: cancellation.clone(),
            waiting: None,
            summary: FolderSummary::default(),
            events: EventSink::new(sender, wake),
        };
        let run = FolderRun {
            events,
            cancellation,
        };
        (job, run)
    }

    /// Look through the folder, or deal with one photo. `refresh` brings the smart preview of a
    /// photo up to date and returns whether it was written. Returns whether there is more to do.
    pub(super) fn step(
        &mut self,
        refresh: impl FnOnce(&Path) -> Result<bool, RefreshError>,
    ) -> bool {
        let Some(waiting) = &mut self.waiting else {
            return self.look_through();
        };
        if self.cancellation.is_cancelled() {
            return self.finish();
        }
        let Some(photo) = waiting.next() else {
            return self.finish();
        };
        if is_rejected(&photo) {
            self.summary.rejected += 1;
        } else {
            match refresh(&photo) {
                Ok(true) => self.summary.written += 1,
                Ok(false) => self.summary.up_to_date += 1,
                Err(RefreshError::Develop(PipelineError::Cancelled)) => return self.finish(),
                Err(error) => self.summary.failed.push((photo, error.to_string())),
            }
        }
        self.report_progress();
        true
    }

    fn look_through(&mut self) -> bool {
        match photos_below(&self.folder, &self.cancellation) {
            Ok(found) => {
                self.summary.total = found.photos.len();
                self.summary.unreadable_folders = found.unreadable_folders;
                // The list may then be cut short, also to nothing.
                self.summary.cancelled = self.cancellation.is_cancelled();
                self.waiting = Some(found.photos.into_iter());
                self.report_progress();
                true
            }
            Err(error) => {
                self.events
                    .send(FolderEvent::Finished(Err(error.to_string())));
                false
            }
        }
    }

    fn report_progress(&self) {
        self.events.send(FolderEvent::Progress {
            done: self.summary.done(),
            total: self.summary.total,
        });
    }

    fn finish(&mut self) -> bool {
        // A cancel after the last photo changed nothing.
        self.summary.cancelled |=
            self.cancellation.is_cancelled() && self.summary.done() < self.summary.total;
        let summary = std::mem::take(&mut self.summary);
        self.events.send(FolderEvent::Finished(Ok(summary)));
        false
    }
}
