//! Merge photos of the same scene into one new photo, in the background.
//!
//! A frontend builds a [`MergeRequest`], starts a [`PhotoMerge`] and polls its [`MergeEvent`]s
//! (it is woken through the same [`WakeFn`] as for the other workers).
//!
//! * The merged photo is a DNG beside the **Base photo**, `<name>-merged.dng`, with a number when
//!   that name is taken: an existing file is never replaced.
//! * It starts with the base photo's edits, except for the noise reduction, which is estimated
//!   again. A base photo without edits leaves it without a **Sidecar**, so it opens with the
//!   defaults of a new photo.
//! * [`PhotoMerge::cancel`] stops within the photo being merged. The DNG is only written at the
//!   very end, transactionally, so no partial file is left behind.
//!
//! The merge itself is in `rohditor-merge`; [`BurstFiles`] feeds it from files.

mod burst;
mod job;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::{io, thread};

use rohditor_core::RenderOptions;
use rohditor_merge::MergeStrength;
use rohditor_raw::RawDecoder;
use rohditor_sidecar::PhotoId;

use crate::pipeline::session_pipeline;
use crate::wake::WakeFn;
pub use burst::{BurstFiles, MergePhotosError, MergeStep, merged_path, middle_exposure};

/// What photos are merged for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MergeMode {
    /// Average photos of the same exposure.
    LessNoise(MergeStrength),
    /// Combine photos of different exposures into one with their highlights and shadows.
    Hdr,
}

/// What to merge and how.
#[derive(Debug, Clone)]
pub struct MergeRequest {
    /// At least two photos, each file once (see [`distinct_files`]).
    pub photos: Vec<PhotoId>,
    /// The position of the **Base photo**; `None` takes the sharpest one, or the one in the middle
    /// of the exposures for [`MergeMode::Hdr`].
    pub base: Option<usize>,
    pub mode: MergeMode,
    /// How photos are developed, which the noise estimate follows.
    pub render_options: RenderOptions,
}

/// How a merge ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    Merged {
        path: PathBuf,
        /// Why the merged photo did not get the edits of the base photo.
        edits_error: Option<String>,
    },
    Cancelled,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeEvent {
    Progress(MergeStep),
    /// Always the last event.
    Finished(MergeOutcome),
}

/// `photos` with every file once. A photo and its **Virtual copies** share one file, which
/// cannot be merged with itself; the first of them stays.
#[must_use]
pub fn distinct_files(photos: Vec<PhotoId>) -> Vec<PhotoId> {
    let mut seen = HashSet::new();
    photos
        .into_iter()
        .filter(|photo| seen.insert(photo.path().to_owned()))
        .collect()
}

/// A running merge. Dropping it cancels the merge.
pub struct PhotoMerge {
    events: mpsc::Receiver<MergeEvent>,
    cancel: Arc<AtomicBool>,
}

impl PhotoMerge {
    /// Start merging in the background. The edits of the base photo are read from its sidecar,
    /// so save them first.
    ///
    /// # Errors
    /// When the thread cannot be started.
    pub fn start(
        request: MergeRequest,
        decoder: Arc<dyn RawDecoder>,
        wake: WakeFn,
    ) -> io::Result<Self> {
        let (sender, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::clone(&cancel);
        thread::Builder::new()
            .name("rohditor-merge".to_owned())
            .spawn(move || {
                let emit = |event| {
                    // The receiver is gone when the handle was dropped.
                    if sender.send(event).is_ok() {
                        wake();
                    }
                };
                let is_cancelled = || cancelled.load(Ordering::Relaxed);
                let result = catch_unwind(AssertUnwindSafe(|| {
                    job::run(
                        &request,
                        decoder.as_ref(),
                        // The noise estimate never uses the neural demosaic.
                        || session_pipeline(None),
                        &is_cancelled,
                        &mut |step| emit(MergeEvent::Progress(step)),
                    )
                }));
                emit(MergeEvent::Finished(match result {
                    Ok(Ok(outcome)) => outcome,
                    Ok(Err(MergePhotosError::Cancelled)) => MergeOutcome::Cancelled,
                    Ok(Err(error)) => MergeOutcome::Failed(error.to_string()),
                    Err(_) => MergeOutcome::Failed("the merge stopped unexpectedly".to_owned()),
                }));
            })?;
        Ok(Self { events, cancel })
    }

    /// Stop soon. The merge still ends with [`MergeEvent::Finished`].
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn try_events(&self) -> impl Iterator<Item = MergeEvent> + '_ {
        self.events.try_iter()
    }
}

impl Drop for PhotoMerge {
    fn drop(&mut self) {
        self.cancel();
    }
}
