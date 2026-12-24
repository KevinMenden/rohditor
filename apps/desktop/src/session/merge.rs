//! Merging photos in the background with the engine's merge job.
//!
//! Only one merge runs at a time.

use std::sync::Arc;

use gpui::{Context, EventEmitter};
use rohditor_engine::merge_photos::{
    MergeEvent, MergeMode, MergeOutcome, MergeRequest, MergeStep, PhotoMerge,
};
use rohditor_raw::RawlerDecoder;
use rohditor_sidecar::PhotoId;

use super::Session;

/// A merge ended.
pub struct MergeEnded(pub MergeOutcome);

impl EventEmitter<MergeEnded> for Session {}

/// What was chosen in the merge dialog.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MergeChoices {
    pub mode: MergeMode,
    /// The position of the **Base photo**; `None` takes the best one for the mode.
    pub base: Option<usize>,
}

/// How far the running merge is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeProgress {
    /// Nothing yet while the edits are being saved.
    pub step: Option<MergeStep>,
    pub cancelling: bool,
}

pub(super) struct ActiveMerge {
    progress: MergeProgress,
    /// Held back until the queued sidecar saves are on disk.
    request: Option<MergeRequest>,
    job: Option<PhotoMerge>,
}

impl Session {
    pub fn merge(&self) -> Option<MergeProgress> {
        self.merge.as_ref().map(|merge| merge.progress)
    }

    /// Merge `photos`, each of another file. Does nothing while another merge runs.
    pub fn start_merge(
        &mut self,
        photos: Vec<PhotoId>,
        choices: MergeChoices,
        cx: &mut Context<Self>,
    ) {
        if self.merge.is_some() {
            return;
        }
        // The merged photo gets the latest edits of the base photo, which may be the open one.
        self.apply_tool(cx);
        self.save_now();
        self.saves.retry();
        self.merge = Some(ActiveMerge {
            progress: MergeProgress {
                step: None,
                cancelling: false,
            },
            request: Some(MergeRequest {
                photos,
                base: choices.base,
                mode: choices.mode,
                render_options: self.renderer.settings.render_options(),
            }),
            job: None,
        });
        self.begin_merge(cx);
        cx.notify();
    }

    /// Start the job once no sidecar save is in flight: it reads the base photo's edits from
    /// disk. Called again from `tick` while waiting.
    pub(super) fn begin_merge(&mut self, cx: &mut Context<Self>) {
        if self.saves.pending() {
            return;
        }
        let Some(merge) = self.merge.as_mut() else {
            return;
        };
        let Some(request) = merge.request.take() else {
            return;
        };
        if merge.progress.cancelling {
            return self.end_merge(MergeOutcome::Cancelled, cx);
        }
        // Only the edits of the base photo matter, which may not be chosen yet.
        let bases = request.base.map_or(request.photos.as_slice(), |base| {
            &request.photos[base..=base]
        });
        if let Err(reason) = self.saves.check_saved(bases.iter()) {
            return self.end_merge(MergeOutcome::Failed(reason), cx);
        }
        let decoder = Arc::new(RawlerDecoder::default());
        match PhotoMerge::start(request, decoder, self.wake.clone()) {
            Ok(job) => merge.job = Some(job),
            Err(error) => self.end_merge(MergeOutcome::Failed(error.to_string()), cx),
        }
    }

    pub fn cancel_merge(&mut self, cx: &mut Context<Self>) {
        if let Some(merge) = self.merge.as_mut() {
            merge.progress.cancelling = true;
            if let Some(job) = &merge.job {
                job.cancel();
            }
            cx.notify();
        }
    }

    /// Take over what the merge reported since the last call.
    pub(super) fn process_merge_events(&mut self, cx: &mut Context<Self>) {
        let Some(merge) = self.merge.as_mut() else {
            return;
        };
        let events: Vec<_> = (merge.job.iter())
            .flat_map(PhotoMerge::try_events)
            .collect();
        for event in events {
            match event {
                MergeEvent::Progress(step) => merge.progress.step = Some(step),
                MergeEvent::Finished(outcome) => return self.end_merge(outcome, cx),
            }
        }
    }

    fn end_merge(&mut self, outcome: MergeOutcome, cx: &mut Context<Self>) {
        self.merge = None;
        cx.emit(MergeEnded(outcome));
        cx.notify();
    }
}
