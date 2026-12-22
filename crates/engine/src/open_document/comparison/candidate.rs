//! A candidate: another photo shown as the other side of a comparison, instead of the before.
//!
//! A candidate is an [`OpenDocument`] of its own, held by the open document, so it gets the same
//! default recipe, noise estimate and camera look as when it is opened. Its renders go through the
//! comparison lane of the open document; its decode, noise and look jobs carry its own id. Nothing
//! about the edit changes it.

use rohditor_core::PreviewOptions;

use super::OpenDocument;
use crate::coordinator::{JobKind, RenderCoordinator, WorkerEvent};
use crate::preview::ComparisonPreview;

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
    /// candidate again. Render it with [`Self::follow_comparison`], and call that again after
    /// every [`ComparisonEvent::Handled`](super::ComparisonEvent::Handled). Call
    /// [`Self::stop_comparison`] before closing the document.
    pub fn set_candidate(&mut self, coordinator: &RenderCoordinator, candidate: OpenDocument) {
        // Free the before or an earlier candidate before another photo is decoded.
        self.stop_comparison(coordinator);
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
            self.start_comparison(self.before_baseline);
        }
    }

    /// Render the candidate when what it shows changed. Only the candidate decides that: the
    /// edit, its crop tool and its gestures never do.
    pub(super) fn follow_candidate(
        &mut self,
        coordinator: &RenderCoordinator,
        options: PreviewOptions,
    ) -> bool {
        let (Some(candidate), Some(comparison)) =
            (self.candidate.as_mut(), self.comparison.as_mut())
        else {
            return false;
        };
        let Some(frame) = candidate.frame.clone() else {
            return false;
        };
        // Either may change the recipe that is rendered below.
        candidate.start_default_noise_estimate(coordinator, options.render);
        candidate.sync_camera_look(coordinator);
        comparison.update(
            &candidate.preview,
            Some(frame),
            candidate.edits.recipe().clone(),
            options,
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
