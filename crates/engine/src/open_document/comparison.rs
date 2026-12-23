//! The comparison of an open document with another picture.
//!
//! The other side is a second preview lane ([`ComparisonPreview`]) rendered by
//! the worker behind the edit's own previews. It shows the before of the edit,
//! or a candidate photo (see [`OpenDocument::set_candidate`]). Every time the
//! frontend queues the edit's preview it also calls
//! [`OpenDocument::follow_comparison`], which does nothing unless the other side
//! itself changed. The before follows the edit: it is the recipe of a
//! [`BeforeBaseline`] developed with the edit's framing and detail settings (see
//! [`before_recipe`]).
//!
//! The frontend only starts and stops the comparison, forwards worker events
//! through [`OpenDocument::comparison_worker_event`] and shows the frames.
//! Failures of the other side are warnings: the edit stays usable.

use rohditor_core::{PluginSet, PreviewOptions, before_recipe};
use rohditor_edit::EditRecipe;

mod candidate;

use super::OpenDocument;
use crate::coordinator::{JobKind, RenderCoordinator, WorkerEvent, WorkerImage};
use crate::document::PreviewLane;
use crate::preview::ComparisonPreview;

/// What the before of a comparison shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BeforeBaseline {
    /// The photo's default recipe: camera white balance and automatic noise
    /// reduction.
    #[default]
    Default,
    /// The recipe the photo was opened with, in this session.
    AtOpen,
}

/// What [`OpenDocument::comparison_worker_event`] did with a worker event.
#[derive(Debug)]
pub enum ComparisonEvent {
    /// Not about the comparison: the frontend handles it as usual.
    Other(Box<WorkerEvent>),
    /// About the comparison and consumed. `image` is a new frame of the other
    /// side for the frontend to show, when the event delivered one.
    Handled { image: Option<WorkerImage> },
}

impl OpenDocument {
    pub const fn is_comparing(&self) -> bool {
        self.comparison.is_some()
    }

    /// The state of the comparison's other frame, while comparing.
    pub const fn comparison(&self) -> Option<&ComparisonPreview> {
        self.comparison.as_ref()
    }

    pub const fn before_baseline(&self) -> BeforeBaseline {
        self.before_baseline
    }

    /// Start comparing the edit with the before of `baseline`. The caller then
    /// renders it with [`Self::follow_comparison`]. While a candidate is shown
    /// the baseline is only remembered.
    pub fn start_comparison(&mut self, baseline: BeforeBaseline) {
        self.before_baseline = baseline;
        if self.comparison.is_none() {
            self.comparison = Some(ComparisonPreview::new(self.id, self.comparison_revision));
        }
    }

    /// Compare with another baseline. Takes effect with the next
    /// [`Self::follow_comparison`].
    pub fn set_before_baseline(&mut self, baseline: BeforeBaseline) {
        self.before_baseline = baseline;
    }

    /// Stop comparing: the other frame, its pending work, the levels the worker
    /// cached for it and a candidate go away. The edit's own are untouched.
    pub fn stop_comparison(&mut self, coordinator: &RenderCoordinator) {
        self.candidate_unlinked = false;
        if let Some(candidate) = self.candidate.take() {
            coordinator.abandon(candidate.id);
        }
        if let Some(comparison) = self.comparison.take() {
            // A late result of this comparison must not answer the next one.
            self.comparison_revision = comparison.next_revision();
            coordinator.end_comparison(self.id);
        }
    }

    /// Bring the other side up to date, rendering it when it changed: the before
    /// with the current edit, or the candidate once it is decoded. Cheap while it
    /// is unchanged, so call it after every preview operation of the edit.
    /// Returns whether a render was queued.
    ///
    /// While the edit is being dragged the before keeps its frame: a drag that
    /// changes it (the crop, say) makes it follow once the drag ends and the
    /// frontend queues the committed preview, and until then it is reported as
    /// not current.
    pub fn follow_comparison(
        &mut self,
        coordinator: &RenderCoordinator,
        options: PreviewOptions,
    ) -> bool {
        self.follow_comparison_with_plugins(coordinator, options, &PluginSet::default())
    }

    /// Follow the other side with the frontend's immutable plugin snapshot.
    pub fn follow_comparison_with_plugins(
        &mut self,
        coordinator: &RenderCoordinator,
        options: PreviewOptions,
        plugins: &PluginSet,
    ) -> bool {
        if self.comparison.is_none() {
            return false;
        }
        if self.candidate.is_some() {
            return self.follow_candidate_with_plugins(coordinator, options, plugins);
        }
        let before = before_recipe(self.edits.recipe(), self.baseline_recipe());
        let frame = self.frame.clone();
        let Some(comparison) = self.comparison.as_mut() else {
            return false;
        };
        if self.edits.gesture_active() {
            comparison.hold_back_with_plugins(
                &self.preview,
                frame.as_ref(),
                &before,
                options,
                plugins,
            );
            return false;
        }
        comparison.update_with_plugins(&self.preview, frame, before, options, plugins.clone())
            && self.queue_comparison(coordinator)
    }

    /// Send the comparison's new request to the worker. Returns whether it was queued.
    pub(super) fn queue_comparison(&mut self, coordinator: &RenderCoordinator) -> bool {
        let Some(comparison) = self.comparison.as_mut() else {
            return false;
        };
        match comparison.queue(coordinator) {
            Ok(()) => true,
            Err(error) => {
                self.warn_about_comparison(&error);
                false
            }
        }
    }

    pub(super) fn warn_about_comparison(&mut self, reason: &str) {
        self.warning = Some(format!("The comparison could not be rendered: {reason}"));
    }

    /// Whether nothing is left to happen on the comparison's side, if there is one.
    pub(super) fn is_comparison_settled(&self) -> bool {
        let rendered = self
            .comparison
            .as_ref()
            .is_none_or(ComparisonPreview::is_settled);
        match &self.candidate {
            // A candidate that cannot be opened never renders.
            Some(candidate) => {
                candidate.error.is_some() || (rendered && !candidate.camera_look_pending())
            }
            None => rendered,
        }
    }

    /// Consume the worker events about the comparison; every other event is
    /// handed back. Progress and failures of the before arrive as
    /// [`WorkerEvent::Progress`] and [`WorkerEvent::Failed`] of
    /// [`JobKind::Comparison`](crate::coordinator::JobKind::Comparison) and
    /// belong to [`Self::job_progress`] and [`Self::job_failed`].
    ///
    /// A candidate's decode, noise and look results carry its own document id,
    /// so the frontend passes those events here too.
    pub fn comparison_worker_event(&mut self, event: WorkerEvent) -> ComparisonEvent {
        let Some(event) = self.candidate_worker_event(event) else {
            return ComparisonEvent::Handled { image: None };
        };
        match event {
            WorkerEvent::PreviewReady {
                ticket,
                resolution,
                image,
                histogram,
                diagnostics,
            } if ticket.lane == PreviewLane::Comparison => {
                let shown = self.comparison.as_mut().is_some_and(|comparison| {
                    comparison.cpu_frame_ready(ticket, resolution, *histogram, diagnostics)
                });
                ComparisonEvent::Handled {
                    image: shown.then_some(image),
                }
            }
            WorkerEvent::Failed {
                document_id,
                job: JobKind::Comparison,
                revision,
                message,
                ..
            } if document_id == self.id && self.source_scale_failed(revision, &message) => {
                ComparisonEvent::Handled { image: None }
            }
            // The comparison is never prepared for the GPU while it renders on the CPU.
            WorkerEvent::GpuUploadReady { ticket, .. }
            | WorkerEvent::GpuSpatialFailed { ticket, .. }
                if ticket.lane == PreviewLane::Comparison =>
            {
                ComparisonEvent::Handled { image: None }
            }
            other => ComparisonEvent::Other(Box::new(other)),
        }
    }

    fn baseline_recipe(&self) -> EditRecipe {
        match self.before_baseline {
            BeforeBaseline::Default => self.default_recipe(),
            BeforeBaseline::AtOpen => self.edits.opened_recipe().clone(),
        }
    }
}

#[cfg(test)]
mod tests;
