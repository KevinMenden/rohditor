//! A candidate: another photo shown as the other side of a comparison, instead of the before.
//!
//! A candidate is an [`OpenDocument`] of its own, held by the open document, so it gets the same
//! default recipe, noise estimate and camera look as when it is opened. Its renders go through the
//! comparison lane of the open document; its decode, noise and look jobs carry its own id. Nothing
//! about the edit changes it, except that while linked it follows the edit's Source 1:1.

use rohditor_core::{OutputGeometry, PluginSet, PreviewOptions};

use super::OpenDocument;
use crate::coordinator::{JobKind, RenderCoordinator, WorkerEvent, WorkerImage};
use crate::preview::{ComparisonPreview, DocumentPreview, PreviewSource};
use crate::view::{CandidateFrame, SourceScaleFrame};

impl OpenDocument {
    /// The photo the comparison shows instead of the before, if any.
    pub fn candidate(&self) -> Option<&OpenDocument> {
        self.candidate.as_deref()
    }

    /// Show `candidate` as the other side of the comparison, starting one if needed, and decode it
    /// unless it has its frame already.
    ///
    /// Build `candidate` as when opening a photo ([`Self::opening`], and [`Self::mark_new_photo`]
    /// without saved edits), with a fresh id: ids are never reused, also when a photo becomes the
    /// candidate again. Render it with [`Self::follow_comparison_with_plugins`], and call that again after
    /// every [`ComparisonEvent::Handled`](super::ComparisonEvent::Handled). Call
    /// [`Self::stop_comparison`] before closing the document.
    ///
    /// When it takes the place of another candidate it stays unlinked, and at Source 1:1, as that
    /// one was.
    pub fn set_candidate(&mut self, coordinator: &RenderCoordinator, mut candidate: OpenDocument) {
        let unlinked = self.candidate_unlinked;
        if let Some(replaced) = &self.candidate {
            candidate.preview.source_scale_requested = replaced.preview.source_scale_requested;
        }
        // Free the before or an earlier candidate before another photo is decoded.
        self.stop_comparison(coordinator);
        self.candidate_unlinked = unlinked;
        self.comparison = Some(ComparisonPreview::of_candidate(
            self.id,
            candidate.id,
            self.comparison_revision,
        ));
        let request = match candidate.frame {
            Some(_) => Ok(()),
            None => coordinator.open(candidate.id, candidate.path.clone()),
        };
        self.candidate = Some(Box::new(candidate));
        if let Err(message) = request {
            self.candidate_failed(message);
        }
    }

    /// Drop the candidate; the comparison goes on with the before. Without a candidate nothing
    /// happens.
    pub fn clear_candidate(&mut self, coordinator: &RenderCoordinator) {
        if self.candidate.is_some() {
            self.stop_comparison(coordinator);
            self.start_comparison(self.before_baseline.clone());
        }
    }

    /// Tell whether the candidate is shown with the edit's zoom and pan, as it is at first, or
    /// with its own ([`ComparisonView::is_linked`](crate::view::ComparisonView::is_linked)).
    /// While linked it is rendered at Source 1:1 when the edit is. Takes effect with the next
    /// [`Self::follow_comparison_with_plugins`].
    pub fn link_candidate(&mut self, linked: bool) {
        self.candidate_unlinked = self.candidate.is_some() && !linked;
    }

    /// Render the unlinked candidate at Source 1:1, or fitted again. Takes effect with the next
    /// [`Self::follow_comparison_with_plugins`]; a linked candidate follows the edit instead.
    pub fn request_candidate_source_scale(&mut self, source_scale: bool) {
        if let Some(candidate) = self.candidate.as_mut() {
            candidate.preview.source_scale_requested = source_scale;
        }
    }

    /// What the comparison's view must know of `image`, a frame of the candidate that
    /// [`ComparisonEvent::Handled`](super::ComparisonEvent::Handled) brought; `None` for one of
    /// the before.
    pub fn candidate_frame(&self, image: &WorkerImage) -> Option<CandidateFrame> {
        self.candidate.as_ref()?;
        let preview = self.comparison.as_ref()?;
        let request = preview.request()?;
        let photo = OutputGeometry::of_photo(
            &request.frame.as_ref()?.info,
            request.options.render.raw_crop_policy,
            &request.recipe.geometry,
        )
        .ok()?;
        let (width, height) = photo.output_dimensions();
        Some(CandidateFrame {
            size: [image.width as f32, image.height as f32],
            source_long_edge: width.max(height) as f32,
            source_scale: preview
                .preview()
                .source
                .is_some_and(PreviewSource::is_source_scale),
        })
    }

    /// Where the candidate's source-scale frame is; `None` unless it is to be shown at Source 1:1.
    pub fn candidate_source_scale(&self) -> Option<SourceScaleFrame> {
        self.source_scale_like(&self.candidate.as_ref()?.preview)
    }

    /// Where the source-scale frame of the other side is when it is shown like `shown_like`;
    /// `None` unless that is at Source 1:1.
    pub(super) fn source_scale_like(
        &self,
        shown_like: &DocumentPreview,
    ) -> Option<SourceScaleFrame> {
        let comparison = self.comparison.as_ref()?;
        let shown = comparison.preview().source;
        shown_like.source_scale_requested.then(|| {
            if comparison.source_scale_refused() {
                SourceScaleFrame::Refused
            } else if shown.is_some_and(PreviewSource::is_source_scale) {
                SourceScaleFrame::Shown
            } else {
                SourceScaleFrame::Awaited
            }
        })
    }

    /// A render of the comparison failed. Returns whether it was a source-scale frame: that is
    /// only a warning, and the other side is shown fitted instead.
    pub(super) fn source_scale_failed(&mut self, revision: Option<u64>, reason: &str) -> bool {
        let refused = self
            .comparison
            .as_mut()
            .is_some_and(|comparison| comparison.refuse_source_scale(revision));
        if refused {
            self.warning = Some(format!(
                "The other side is shown softer at 1:1, from its fitted preview: {reason}"
            ));
        }
        refused
    }

    /// Render the candidate when what it shows changed, using the frontend's immutable plugin
    /// snapshot. Only the candidate decides that: the edit, its crop tool and its gestures never
    /// do. The edit's Source 1:1 does while linked.
    pub(super) fn follow_candidate_with_plugins(
        &mut self,
        coordinator: &RenderCoordinator,
        options: PreviewOptions,
        plugins: &PluginSet,
    ) -> bool {
        let (Some(candidate), Some(comparison)) =
            (self.candidate.as_mut(), self.comparison.as_mut())
        else {
            return false;
        };
        if !self.candidate_unlinked {
            candidate.preview.source_scale_requested = self.preview.source_scale_requested;
        }
        let Some(frame) = candidate.frame.clone() else {
            return false;
        };
        // Either may change the recipe that is rendered below.
        candidate.start_default_noise_estimate(coordinator, options.render);
        candidate.sync_camera_look(coordinator);
        comparison.update_with_plugins(
            &candidate.preview,
            Some(frame),
            candidate.edits.recipe().clone(),
            options,
            plugins.clone(),
        ) && self.queue_comparison(coordinator)
    }

    /// Consume an event about the candidate; hands back any other.
    pub(super) fn candidate_worker_event(&mut self, event: WorkerEvent) -> Option<WorkerEvent> {
        let Some(candidate) = self.candidate.as_mut() else {
            return Some(event);
        };
        let id = candidate.id;
        match event {
            WorkerEvent::MetadataReady { document_id, info } if document_id == id => {
                candidate.metadata_ready(*info);
            }
            WorkerEvent::RawReady { document_id, frame } if document_id == id => {
                candidate.raw_ready(frame);
            }
            WorkerEvent::NoiseProfileReady {
                document_id,
                result,
            } if document_id == id => {
                candidate.noise_profile_ready(result);
            }
            // The next follow brings the recipe in line with the fit.
            WorkerEvent::CameraLookReady {
                document_id,
                camera_profile,
                result,
            } if document_id == id => {
                candidate.record_camera_look(&camera_profile, result);
            }
            WorkerEvent::Progress {
                document_id,
                job,
                revision,
                preview_ticket,
                export_id,
                detail,
            } if document_id == id => {
                candidate.job_progress(job, revision, preview_ticket, export_id, detail);
            }
            WorkerEvent::Failed {
                document_id,
                job: JobKind::Open,
                message,
                ..
            } if document_id == id => self.candidate_failed(message),
            WorkerEvent::Warning {
                document_id,
                message,
            } if document_id == id => candidate.warning = Some(message),
            // Nothing shows these for a candidate. Its only jobs that can fail are its open.
            WorkerEvent::Failed { document_id, .. }
            | WorkerEvent::LensProfilesReady { document_id, .. }
            | WorkerEvent::PlaceholderReady { document_id, .. }
            | WorkerEvent::NeuralDemosaicReady { document_id }
                if document_id == id => {}
            other => return Some(other),
        }
        None
    }

    /// The candidate could not be opened. That is its error, and only a warning of the edit,
    /// which stays usable.
    fn candidate_failed(&mut self, message: String) {
        self.warn_about_comparison(&message);
        if let Some(candidate) = self.candidate.as_mut() {
            candidate.job_failed(JobKind::Open, None, None, message);
        }
    }
}
