//! The before/after comparison of an open document.
//!
//! The before is a second preview lane ([`ComparisonPreview`]) rendered by the
//! worker behind the edit's own previews. It follows the edit: every time the
//! frontend queues the edit's preview it also calls
//! [`OpenDocument::follow_comparison`], which does nothing unless the before
//! itself changed. The before is the recipe of a [`BeforeBaseline`] developed
//! with the edit's framing and detail settings (see [`before_recipe`]).
//!
//! The frontend only starts and stops the comparison, forwards worker events
//! through [`OpenDocument::comparison_worker_event`] and shows the frames.
//! Failures of the before are warnings: the edit stays usable.

use rohditor_core::{PreviewOptions, before_recipe};
use rohditor_edit::EditRecipe;

use super::OpenDocument;
use crate::coordinator::{RenderCoordinator, WorkerEvent, WorkerImage};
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
    /// About the comparison and consumed. `image` is a new before frame for
    /// the frontend to show, when the event delivered one.
    Handled { image: Option<WorkerImage> },
}

impl OpenDocument {
    pub const fn is_comparing(&self) -> bool {
        self.comparison.is_some()
    }

    /// The comparison's before frame state, while comparing.
    pub const fn comparison(&self) -> Option<&ComparisonPreview> {
        self.comparison.as_ref()
    }

    pub const fn before_baseline(&self) -> BeforeBaseline {
        self.before_baseline
    }

    /// Start comparing the edit with the before of `baseline`. The caller then
    /// renders it with [`Self::follow_comparison`].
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

    /// Stop comparing: the before frame, its pending work and the levels the
    /// worker cached for it go away. The edit's own are untouched.
    pub fn stop_comparison(&mut self, coordinator: &RenderCoordinator) {
        if let Some(comparison) = self.comparison.take() {
            // A late result of this comparison must not answer the next one.
            self.comparison_revision = comparison.next_revision();
            coordinator.end_comparison(self.id);
        }
    }

    /// Bring the before in line with the current edit, rendering it when it
    /// changed. Cheap while it is unchanged, so call it after every preview
    /// operation of the edit. Returns whether a render was queued.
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
        if self.comparison.is_none() {
            return false;
        }
        let before = before_recipe(self.edits.recipe(), self.baseline_recipe());
        let frame = self.frame.clone();
        let Some(comparison) = self.comparison.as_mut() else {
            return false;
        };
        if self.edits.gesture_active() {
            comparison.hold_back(&self.preview, frame.as_ref(), &before, options);
            return false;
        }
        if !comparison.update(&self.preview, frame, before, options) {
            return false;
        }
        match comparison.queue(coordinator) {
            Ok(()) => true,
            Err(error) => {
                self.warning = Some(format!("The comparison could not be rendered: {error}"));
                false
            }
        }
    }

    /// Consume the worker events about the comparison; every other event is
    /// handed back. Progress and failures of the before arrive as
    /// [`WorkerEvent::Progress`] and [`WorkerEvent::Failed`] of
    /// [`JobKind::Comparison`](crate::coordinator::JobKind::Comparison) and
    /// belong to [`Self::job_progress`] and [`Self::job_failed`].
    pub fn comparison_worker_event(&mut self, event: WorkerEvent) -> ComparisonEvent {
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
            // The before is never prepared for the GPU while it renders on the CPU.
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
