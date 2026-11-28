//! The before/after comparison of an open document.
//!
//! The reference is the photo's default development with the edit's framing and
//! RAW-stage settings ([`comparison_reference`]). It follows the edit: every
//! time the frontend queues the edit's preview it also calls
//! [`OpenDocument::update_comparison`], which is a cheap no-op unless the
//! reference itself changed.

use rohditor_core::{PreviewOptions, comparison_reference};

use super::OpenDocument;
use crate::coordinator::RenderCoordinator;
use crate::document::PreviewLane;
use crate::preview::ComparisonPreview;

impl OpenDocument {
    pub const fn is_comparing(&self) -> bool {
        self.comparison.is_some()
    }

    /// Start comparing the edit with its reference. The caller then queues it
    /// with [`Self::update_comparison`].
    pub fn start_comparison(&mut self) {
        if self.comparison.is_none() {
            self.comparison = Some(ComparisonPreview::new(self.id));
        }
    }

    /// Stop comparing: the reference frame and its pending work go away.
    pub fn stop_comparison(&mut self, coordinator: &RenderCoordinator) {
        if self.comparison.take().is_some() {
            coordinator.cancel_preview(self.id, PreviewLane::Reference);
        }
    }

    /// Bring the reference in line with the current edit. Returns whether it
    /// must be rendered (with `PreviewRuntime::queue_comparison`).
    pub fn update_comparison(&mut self, options: PreviewOptions) -> bool {
        if self.comparison.is_none() {
            return false;
        }
        let reference = comparison_reference(self.edits.recipe(), self.default_recipe());
        let frame = self.frame.clone();
        self.comparison
            .as_mut()
            .is_some_and(|comparison| comparison.update(&self.preview, frame, reference, options))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use rohditor_core::default_recipe;

    use super::*;
    use crate::coordinator::tests_support::fake_frame;

    #[test]
    fn edits_of_the_development_leave_the_reference_alone() {
        let mut document =
            OpenDocument::opening(1, PathBuf::from("fixture.arw"), default_recipe(None), None);
        let options = PreviewOptions::default();
        assert!(!document.update_comparison(options), "not comparing");
        document.start_comparison();
        assert!(
            !document.update_comparison(options),
            "nothing to render yet"
        );

        document.raw_ready(Arc::new(fake_frame()));
        assert!(document.update_comparison(options));
        assert!(!document.update_comparison(options));

        let mut brighter = document.edits.recipe().clone();
        brighter.light.exposure_ev = 1.0;
        assert!(document.edits.set_discrete(brighter));
        assert!(
            !document.update_comparison(options),
            "the reference is unchanged"
        );

        let mut cropped = document.edits.recipe().clone();
        cropped.geometry.crop = Some(rohditor_edit::NormalizedCropRect {
            left: 0.1,
            top: 0.1,
            right: 0.9,
            bottom: 0.9,
        });
        assert!(document.edits.set_discrete(cropped));
        assert!(
            document.update_comparison(options),
            "the reference follows the crop"
        );
        let reference = document
            .comparison
            .as_ref()
            .and_then(|comparison| comparison.request())
            .map(|request| &request.recipe)
            .expect("requested");
        assert_eq!(reference.geometry, document.edits.recipe().geometry);
        assert_eq!(reference.light.exposure_ev, 0.0);
    }
}
