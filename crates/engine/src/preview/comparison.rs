//! The reference side of a before/after comparison.
//!
//! A [`ComparisonPreview`] is a second preview lane of a document
//! ([`PreviewLane::Reference`]) with its own tickets and revisions, so none of
//! its results can be mistaken for the edit's preview. It renders only when
//! what it shows changes (its recipe, the preview options, or the
//! presentation), not on every edit of the photo.
//!
//! On the GPU the reference renders from the edit's resident source whenever
//! that source can serve it, so only the adjustment pass runs a second time.
//! Otherwise it is routed like any preview: a GPU base prepared by the
//! worker, or a CPU render, both of which reuse the worker's cached
//! reconstruction when the reference shares it.
//!
//! The reference always renders the fitted preview; Source 1:1 is not compared.

use std::sync::Arc;

use rohditor_core::{Histogram, PreviewOptions};
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;
use tracing::info;

use super::gpu::{GpuDocumentPreview, GpuDocumentSource};
use super::routing::{gpu_base_algorithm_matches, gpu_supports_recipe};
use super::{DocumentPreview, PreviewOutcome, PreviewRequest, PreviewRuntime, PreviewSource};
use crate::coordinator::{PreviewResolution, RenderCoordinator};
use crate::document::{PreviewIntent, PreviewLane, PreviewTicket};

/// The reference frame of a before/after comparison and the request behind it.
pub struct ComparisonPreview {
    preview: DocumentPreview,
    /// What the shown or pending reference frame was asked for. Its revision
    /// counts the reference's own changes.
    request: Option<PreviewRequest>,
}

impl ComparisonPreview {
    pub fn new(document_id: u64) -> Self {
        Self {
            preview: DocumentPreview::for_lane(document_id, PreviewLane::Reference),
            request: None,
        }
    }

    /// The reference lane's preview state: its frame, source and status.
    pub const fn preview(&self) -> &DocumentPreview {
        &self.preview
    }

    pub const fn preview_mut(&mut self) -> &mut DocumentPreview {
        &mut self.preview
    }

    /// The request of the shown or pending reference frame.
    pub const fn request(&self) -> Option<&PreviewRequest> {
        self.request.as_ref()
    }

    /// Whether a reference frame is shown and answers the latest request.
    pub fn is_current(&self) -> bool {
        self.preview.source.is_some() && self.preview.status.is_none()
    }

    /// Whether no reference work is in flight for the latest request.
    pub fn is_settled(&self) -> bool {
        self.request.is_some() && self.preview.status.is_none()
    }

    /// Show `recipe` as the reference, presented like `edited` (with or
    /// without the crop). Returns whether the reference must be rendered
    /// again: a new request was made that [`PreviewRuntime::queue_comparison`]
    /// must queue.
    pub fn update(
        &mut self,
        edited: &DocumentPreview,
        frame: Option<Arc<RawFrame>>,
        recipe: EditRecipe,
        options: PreviewOptions,
    ) -> bool {
        let Some(frame) = frame else {
            return false;
        };
        let presentation_changed = self.preview.full_frame_requested()
            != edited.full_frame_requested()
            || self.preview.neural_ready != edited.neural_ready;
        self.preview
            .request_full_frame(edited.full_frame_requested());
        self.preview.neural_ready = edited.neural_ready;
        let unchanged = self.request.as_ref().is_some_and(|request| {
            request.recipe == recipe
                && request.options == options
                && request
                    .frame
                    .as_ref()
                    .is_some_and(|shown| Arc::ptr_eq(shown, &frame))
        });
        if unchanged && !presentation_changed {
            return false;
        }
        let revision = self
            .request
            .as_ref()
            .map_or(0, |request| request.revision.wrapping_add(1));
        self.request = Some(PreviewRequest {
            frame: Some(frame),
            recipe,
            revision,
            options,
            histogram_always: false,
        });
        true
    }

    /// Whether a worker result carrying `ticket` answers the latest request.
    pub fn accepts(&self, ticket: PreviewTicket) -> bool {
        self.request.as_ref().is_some_and(|request| {
            self.preview
                .accepts(request.revision, ticket, PreviewIntent::CommittedFit)
        })
    }

    /// The worker finished a CPU reference frame. Returns whether the
    /// frontend should show its pixels.
    pub fn cpu_frame_ready(
        &mut self,
        ticket: PreviewTicket,
        resolution: PreviewResolution,
        algorithm: rohditor_demosaic::DemosaicAlgorithm,
        histogram: Histogram,
    ) -> bool {
        if resolution != PreviewResolution::Fit || !self.accepts(ticket) {
            return false;
        }
        self.preview.release_gpu();
        self.preview.source = Some(PreviewSource::developed(algorithm, false));
        self.preview.cpu_frame_installed(histogram, ticket.revision);
        self.preview.status = None;
        true
    }

    /// The worker reported progress or a failure of a reference job.
    /// Returns whether it was about the latest request.
    pub fn job_report(&mut self, revision: Option<u64>, detail: Option<String>) -> bool {
        let current =
            revision.is_some() && self.request.as_ref().map(|request| request.revision) == revision;
        if current {
            self.preview.status = detail.map(|detail| (revision.unwrap_or_default(), detail));
        }
        current
    }
}

impl PreviewRuntime {
    /// Keep the comparison's reference frame in line with its request.
    ///
    /// `changed` says that [`ComparisonPreview::update`] made a new request:
    /// it is rendered from the edit's resident GPU source when that can serve
    /// it, and queued like any preview otherwise. Without a change, a
    /// reference still waiting for the worker only moves onto the edit's GPU
    /// source once one can serve it; worker jobs are never restarted, so call
    /// this after every preview operation of the edit. `edited` is the
    /// document's edit preview.
    pub fn queue_comparison(
        &mut self,
        coordinator: &RenderCoordinator,
        edited: &DocumentPreview,
        comparison: &mut ComparisonPreview,
        changed: bool,
    ) -> PreviewOutcome {
        let Some(request) = comparison.request.clone() else {
            return PreviewOutcome::default();
        };
        if !changed && comparison.is_current() {
            return PreviewOutcome::default();
        }
        let preview = &mut comparison.preview;
        let own_base_is_current = preview.gpu.as_ref().is_some_and(|resident| {
            resident.source.matches_recipe(&request.recipe)
                && resident
                    .source
                    .optics_matches_recipe(&request.recipe.optics)
        });
        if changed && own_base_is_current {
            return self.queue_preview(coordinator, preview, &request);
        }
        if let Some(outcome) =
            self.render_from_edited_source(coordinator, edited, preview, &request)
        {
            return outcome;
        }
        if changed {
            self.queue_preview(coordinator, preview, &request)
        } else {
            PreviewOutcome::default()
        }
    }

    /// Render the reference from the edit's resident GPU source, when it can
    /// serve the reference's recipe. `None` when it cannot.
    fn render_from_edited_source(
        &mut self,
        coordinator: &RenderCoordinator,
        edited: &DocumentPreview,
        preview: &mut DocumentPreview,
        request: &PreviewRequest,
    ) -> Option<PreviewOutcome> {
        let presented = preview.presented(request).into_owned();
        let recipe = &presented.recipe;
        let runtime = self.gpu.as_ref()?;
        let resident = edited.gpu.as_ref()?;
        let GpuDocumentSource::Reduced(source) = &resident.source else {
            return None;
        };
        let serves = gpu_supports_recipe(recipe)
            && gpu_base_algorithm_matches(
                resident.algorithm,
                presented.options.render.demosaic,
                preview.neural_ready,
            )
            && source.matches_recipe(recipe)
            && source.optics_matches_recipe(&recipe.optics);
        if !serves {
            return None;
        }
        let source = Arc::clone(source);
        let algorithm = resident.algorithm;
        let ticket = preview.begin_request(presented.revision, PreviewIntent::CommittedFit);
        coordinator.cancel_preview(preview.document_id(), preview.lane());
        let reusable = preview.gpu.take().map(|resident| resident.frame);
        let output_policy = presented.options.render.output_policy;
        match runtime
            .processor()
            .render(&source, recipe, output_policy, reusable)
        {
            Ok(frame) => {
                info!(
                    document_id = ticket.document_id,
                    revision = ticket.revision,
                    submission_us = frame.submission_time().as_micros(),
                    "comparison reference rendered from the edit's GPU source"
                );
                preview.last_time = Some(frame.submission_time());
                preview.install_gpu(
                    GpuDocumentPreview {
                        ticket,
                        algorithm,
                        resolution: PreviewResolution::Fit,
                        source: GpuDocumentSource::Reduced(source),
                        frame,
                    },
                    false,
                );
                Some(PreviewOutcome {
                    repaint: true,
                    ..PreviewOutcome::default()
                })
            }
            Err(error) => {
                preview.release_gpu();
                Some(self.handle_gpu_failure(coordinator, preview, request, error.to_string()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rohditor_core::default_recipe;

    use super::*;
    use crate::coordinator::tests_support::fake_frame;

    fn update(
        comparison: &mut ComparisonPreview,
        edited: &DocumentPreview,
        frame: &Arc<RawFrame>,
        exposure: f32,
    ) -> bool {
        let mut recipe = default_recipe(None);
        recipe.light.exposure_ev = exposure;
        comparison.update(
            edited,
            Some(Arc::clone(frame)),
            recipe,
            PreviewOptions::default(),
        )
    }

    #[test]
    fn the_reference_renders_again_only_when_what_it_shows_changes() {
        let frame = Arc::new(fake_frame());
        let mut edited = DocumentPreview::new(3);
        let mut comparison = ComparisonPreview::new(3);
        assert!(!comparison.update(
            &edited,
            None,
            default_recipe(None),
            PreviewOptions::default()
        ));

        assert!(update(&mut comparison, &edited, &frame, 0.0));
        let first = comparison.request().map(|request| request.revision);
        assert!(
            !update(&mut comparison, &edited, &frame, 0.0),
            "nothing changed"
        );

        assert!(
            update(&mut comparison, &edited, &frame, 0.5),
            "another recipe"
        );
        assert_ne!(comparison.request().map(|request| request.revision), first);

        edited.request_full_frame(true);
        assert!(
            update(&mut comparison, &edited, &frame, 0.5),
            "shown without the crop"
        );
        assert!(comparison.preview().full_frame_requested());

        let reloaded = Arc::new(fake_frame());
        assert!(
            update(&mut comparison, &edited, &reloaded, 0.5),
            "another decoded frame"
        );
    }

    #[test]
    fn reference_results_never_answer_the_edit_and_the_other_way_round() {
        let frame = Arc::new(fake_frame());
        let mut edited = DocumentPreview::new(5);
        let mut comparison = ComparisonPreview::new(5);
        assert!(update(&mut comparison, &edited, &frame, 0.0));
        let revision = comparison
            .request()
            .map(|request| request.revision)
            .expect("requested");

        // Both lanes start at the same revision and sequence.
        let edit_ticket = edited.begin_request(revision, PreviewIntent::CommittedFit);
        let reference_ticket = comparison
            .preview_mut()
            .begin_request(revision, PreviewIntent::CommittedFit);
        assert_eq!(reference_ticket.lane, PreviewLane::Reference);
        assert!(comparison.accepts(reference_ticket));
        assert!(!comparison.accepts(edit_ticket));
        assert!(!edited.accepts(revision, reference_ticket, PreviewIntent::CommittedFit));

        let algorithm = PreviewOptions::default().render.demosaic;
        assert!(!comparison.cpu_frame_ready(
            edit_ticket,
            PreviewResolution::Fit,
            algorithm,
            Histogram::default()
        ));
        assert!(!comparison.cpu_frame_ready(
            reference_ticket,
            PreviewResolution::SourceScale,
            algorithm,
            Histogram::default()
        ));
        assert!(!comparison.is_current());
        assert!(comparison.cpu_frame_ready(
            reference_ticket,
            PreviewResolution::Fit,
            algorithm,
            Histogram::default()
        ));
        assert!(comparison.is_current());

        // A newer request makes the shown frame's late results stale.
        assert!(update(&mut comparison, &edited, &frame, 1.0));
        assert!(!comparison.accepts(reference_ticket));
    }

    #[test]
    fn only_reports_about_the_latest_request_change_the_status() {
        let frame = Arc::new(fake_frame());
        let edited = DocumentPreview::new(1);
        let mut comparison = ComparisonPreview::new(1);
        assert!(update(&mut comparison, &edited, &frame, 0.0));
        assert!(update(&mut comparison, &edited, &frame, 1.0));
        let latest = comparison.request().map(|request| request.revision);

        assert!(
            !comparison.job_report(latest.map(|revision| revision - 1), Some("old".to_owned()))
        );
        assert_eq!(comparison.preview().status, None);
        assert!(comparison.job_report(latest, Some("Developing".to_owned())));
        assert_eq!(
            comparison
                .preview()
                .status
                .as_ref()
                .map(|(_, detail)| detail.as_str()),
            Some("Developing")
        );
        assert!(comparison.job_report(latest, None));
        assert_eq!(comparison.preview().status, None);
    }
}
