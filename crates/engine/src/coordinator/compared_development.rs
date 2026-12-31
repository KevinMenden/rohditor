//! The development that a comparison has for itself, next to the edit's: that of a **Candidate**,
//! or of the edit with another demosaic method.
//!
//! A cache holds one camera source, so rendering such a comparison through the edit's cache would
//! evict the edit's development on every switch. There is only ever one of these, which belongs to
//! the comparison that rendered last, so at most two developments are in memory.
//!
//! While the edit is compared with its neural demosaic, the classic stand-in is never shown for
//! it. The preview waits here until the background pass has ended.

use super::neural_worker::{ComparedRoute, NeuralStage};
use super::*;
use crate::preview_cache::PreviewCacheKeys;
use crate::wake::EventSink;

/// The document and the comparison of it (see [`Development::Compared`]) that a development is for.
type Owner = (u64, u64);

#[derive(Default)]
pub(super) struct ComparedDevelopment {
    owner: Option<Owner>,
    /// Without a capture device: these comparisons render on the CPU.
    pub(super) cache: PreviewCache,
    /// The preview to render once the neural pass has ended.
    waiting: Option<PreviewJob>,
}

impl ComparedDevelopment {
    /// Get ready to render for `owner`: what another comparison left is dropped. This can come
    /// before the request to release that one, as previews have a queue of their own.
    pub(super) fn claim(&mut self, owner: Owner, neural: &mut NeuralStage) {
        if self.owner != Some(owner) {
            self.clear(neural);
            self.owner = Some(owner);
        }
        // Only the newest request is worth rendering.
        self.waiting = None;
    }

    /// Free what is kept for `owner`, unless a later comparison has taken its place.
    pub(super) fn release(&mut self, owner: Owner, neural: &mut NeuralStage) {
        if self.owner == Some(owner) {
            self.clear(neural);
        }
    }

    pub(super) fn clear(&mut self, neural: &mut NeuralStage) {
        neural.cancel(PreviewLane::Comparison);
        *self = Self::default();
    }

    /// Set the demosaic that `job`, the edit with another method, runs with. While its neural pass
    /// is running the job is kept here instead, for [`Self::resume`].
    pub(super) fn route(
        &mut self,
        job: &mut PreviewJob,
        neural: &mut NeuralStage,
        pipeline: &CpuPipeline,
        sink: &EventSink<WorkerEvent>,
    ) -> ComparedRoute {
        let options = job.options;
        let route = neural.route_compared(pipeline, job, &self.cache);
        if matches!(route, ComparedRoute::Running) {
            // A finished pass is only kept for the photo that the cache holds.
            let keys = PreviewCacheKeys::new_for_pipeline(
                job.photo_id,
                &job.frame,
                &job.recipe,
                job.options,
                pipeline,
            )
            .for_lane(job.ticket.lane);
            self.cache.prepare(&keys, &job.frame);
            sink.preview_progress(job.ticket, DEVELOPING_NEURAL);
            self.waiting = Some(PreviewJob {
                options,
                ..job.clone()
            });
        }
        route
    }

    /// The preview that waited for the neural pass, once none is running.
    pub(super) fn resume(&mut self, neural: &NeuralStage) -> Option<PreviewJob> {
        if neural.is_running(PreviewLane::Comparison) {
            return None;
        }
        self.waiting.take()
    }
}
