//! The comparison of an open document with another picture.
//!
//! The other side is a second preview lane ([`ComparisonPreview`]), rendered from the
//! edit's GPU source or by the worker behind the edit's own previews. It shows the before of the edit,
//! the edit with another demosaic method, or a candidate photo (see
//! [`OpenDocument::set_candidate`]). Every time the
//! frontend queues the edit's preview it also calls
//! [`OpenDocument::follow_comparison_with_plugins`], which does nothing unless the other side
//! itself changed. The before follows the edit: it is the recipe of a
//! [`BeforeBaseline`] developed with the edit's framing and detail settings (see
//! [`before_recipe`]).
//!
//! The frontend only starts and stops the comparison, forwards worker events
//! through [`OpenDocument::comparison_worker_event`] and shows the frames.
//! Failures of the other side are warnings: the edit stays usable.

use rohditor_core::{PluginSet, PreviewOptions, before_recipe};
use rohditor_edit::{DemosaicMethod, EditRecipe};

mod candidate;
mod demosaic;

pub use demosaic::ComparedDemosaic;

use super::OpenDocument;
use crate::coordinator::{JobKind, RenderCoordinator, WorkerEvent, WorkerImage};
use crate::document::PreviewLane;
use crate::preview::{ComparisonPreview, CopyPoll, PreviewRuntime};

/// What a comparison shows as the other side of the edit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum BeforeBaseline {
    /// The photo's default recipe: camera white balance and automatic noise
    /// reduction.
    #[default]
    Default,
    /// The recipe the photo was opened with, in this session.
    AtOpen,
    /// Not a before: the current edit, developed with this method. Only for a photo that can use
    /// it (see [`OpenDocument::can_compare_demosaic`]); another falls back to [`Self::Default`].
    Demosaic(DemosaicMethod),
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

    pub const fn before_baseline(&self) -> &BeforeBaseline {
        &self.before_baseline
    }

    /// Start comparing the edit with the before of `baseline`. The caller then
    /// renders it with [`Self::follow_comparison_with_plugins`]. While a candidate is shown
    /// the baseline is only remembered.
    pub fn start_comparison(&mut self, baseline: BeforeBaseline) {
        self.before_baseline = baseline;
        if self.comparison.is_none() {
            self.comparison = Some(match self.before_baseline {
                BeforeBaseline::Demosaic(_) => {
                    ComparisonPreview::of_demosaic(self.id, self.comparison_revision)
                }
                BeforeBaseline::Default | BeforeBaseline::AtOpen => {
                    ComparisonPreview::new(self.id, self.comparison_revision)
                }
            });
        }
    }

    /// Compare with another baseline. Takes effect with the next
    /// [`Self::follow_comparison_with_plugins`]. To or from another demosaic method the frame
    /// goes away at once, with the development behind it: it must not be taken for the new one.
    pub fn set_before_baseline(
        &mut self,
        coordinator: &RenderCoordinator,
        baseline: BeforeBaseline,
    ) {
        let own_development = |one: &BeforeBaseline| matches!(one, BeforeBaseline::Demosaic(_));
        let restart = self.comparison.is_some()
            && self.candidate.is_none()
            && self.before_baseline != baseline
            && (own_development(&self.before_baseline) || own_development(&baseline));
        if restart {
            self.stop_comparison(coordinator);
            self.start_comparison(baseline);
        } else {
            self.before_baseline = baseline;
        }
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
            coordinator.end_comparison(self.id, comparison.first_revision());
        }
    }

    /// Another neural model develops the photo from now on, or none does any more.
    pub fn neural_model_changed(&mut self) {
        self.preview.neural_model_changed();
        if let Some(comparison) = &mut self.comparison {
            comparison.neural_model_changed();
        }
    }

    /// Bring the other side up to date, rendering it when it changed: the before
    /// with the current edit, or the candidate once it is decoded. Cheap while it
    /// is unchanged, so call it after every preview operation of the edit.
    /// Returns whether it was rendered or a render was queued.
    ///
    /// The before is rendered from the GPU source of the edit when `runtime` has one that can
    /// serve it. While that is being prepared the before waits, so call this also when the edit's
    /// preview arrived or failed.
    ///
    /// While the edit is being dragged the before keeps its frame: a drag that
    /// changes it (the crop, say) makes it follow once the drag ends and the
    /// frontend queues the committed preview, and until then it is reported as
    /// not current.
    ///
    /// `plugins` is the frontend's immutable plugin snapshot.
    pub fn follow_comparison_with_plugins(
        &mut self,
        runtime: &mut PreviewRuntime,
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
        self.drop_unusable_demosaic(coordinator, options.render);
        let before = self.other_side_recipe();
        let frame = self.frame.clone();
        let Some(comparison) = self.comparison.as_mut() else {
            return false;
        };
        let changed = if self.edits.gesture_active() {
            comparison.hold_back_with_plugins(
                &self.preview,
                frame.as_ref(),
                &before,
                options,
                plugins,
            );
            false
        } else {
            comparison.update_with_plugins(&self.preview, frame, before, options, plugins.clone())
        };
        if !changed && !comparison.is_outstanding(runtime) {
            return false;
        }
        if matches!(self.before_baseline, BeforeBaseline::Demosaic(_)) {
            return self.queue_comparison(coordinator);
        }
        let rendered =
            comparison.render_before(runtime, coordinator, &self.preview, self.edits.recipe());
        rendered.unwrap_or_else(|error| {
            self.warn_about_comparison(&error);
            false
        })
    }

    /// [`Self::follow_comparison_with_plugins`] on the CPU, without plugins, for the tests.
    #[cfg(test)]
    fn follow_comparison(
        &mut self,
        coordinator: &RenderCoordinator,
        options: PreviewOptions,
    ) -> bool {
        let mut cpu = PreviewRuntime::new(crate::preview::ProcessorPreference::Cpu, None);
        self.follow_comparison_with_plugins(&mut cpu, coordinator, options, &PluginSet::default())
    }

    /// Advance the copy of the before's GPU frame, for a frontend that shows copies of the GPU
    /// frames ([`PreviewRuntime::poll_display_copy`]).
    pub fn poll_comparison_copy(&mut self, runtime: &PreviewRuntime) -> CopyPoll {
        self.comparison
            .as_mut()
            .map(|comparison| comparison.poll_display_copy(runtime))
            .unwrap_or_default()
    }

    /// Send the new request of a side with its own development to the worker. Returns whether it was queued.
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
    /// belong to [`Self::worker_event`].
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
            // The worker never prepares a GPU source for the comparison: it shares the edit's.
            WorkerEvent::GpuUploadReady { ticket, .. }
            | WorkerEvent::GpuSpatialFailed { ticket, .. }
                if ticket.lane == PreviewLane::Comparison =>
            {
                ComparisonEvent::Handled { image: None }
            }
            other => ComparisonEvent::Other(Box::new(other)),
        }
    }

    /// The recipe that the other side shows, unless it is a candidate.
    fn other_side_recipe(&self) -> EditRecipe {
        let edit = self.edits.recipe();
        match &self.before_baseline {
            BeforeBaseline::Default => before_recipe(edit, self.default_recipe()),
            BeforeBaseline::AtOpen => before_recipe(edit, self.edits.opened_recipe().clone()),
            BeforeBaseline::Demosaic(method) => EditRecipe {
                demosaic: Some(method.clone()),
                ..edit.clone()
            },
        }
    }
}

#[cfg(test)]
mod tests;
