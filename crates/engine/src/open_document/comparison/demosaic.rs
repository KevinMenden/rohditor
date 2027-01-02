//! The edit compared with itself, developed with another demosaic method.
//!
//! The other side is the current edit with everything in it, so unlike the before it follows every
//! change of it. It has a development of its own, which the worker keeps apart from the edit's.

use rohditor_core::{RenderOptions, demosaic_method};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{DemosaicMethod, EditRecipe};
use rohditor_raw::PhotometricInterpretation;

use super::{BeforeBaseline, OpenDocument};
use crate::coordinator::RenderCoordinator;
use crate::view::SourceScaleFrame;

/// What the other side shows while the edit is compared with another demosaic method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComparedDemosaic {
    /// A frame of this method.
    Shown,
    /// The method is still developing the photo.
    Developing,
    /// The fitted frame stands in for the one at Source 1:1, which is still to come.
    AwaitsSourceScale,
    /// The same, but there will be none.
    SourceScaleRefused,
    /// It could not be rendered, for this reason.
    Failed(String),
}

impl OpenDocument {
    /// The method that develops the edit, given the app's `options`. `None` for a photo that is
    /// already demosaiced or whose size is not known yet, and for one that no edit can name.
    pub fn demosaic_method(
        &self,
        coordinator: &RenderCoordinator,
        options: RenderOptions,
    ) -> Option<DemosaicMethod> {
        self.has_mosaic().then_some(())?;
        let recipe = self.edits.recipe();
        let resolved = coordinator.resolve_demosaic(recipe, options);
        // The algorithm does not say which model runs.
        (recipe.demosaic.as_ref())
            .filter(|method| {
                method.neural_model().is_some() && resolved.algorithm == DemosaicAlgorithm::Neural
            })
            .cloned()
            .or_else(|| demosaic_method(resolved.algorithm))
    }

    /// Whether the photo can be developed with `method`: it is not demosaiced already, and a
    /// neural model is installed if `method` needs one.
    pub fn can_compare_demosaic(
        &self,
        coordinator: &RenderCoordinator,
        options: RenderOptions,
        method: &DemosaicMethod,
    ) -> bool {
        let recipe = EditRecipe {
            demosaic: Some(method.clone()),
            ..EditRecipe::default()
        };
        self.has_mosaic()
            && coordinator
                .resolve_demosaic(&recipe, options)
                .warning
                .is_none()
    }

    fn has_mosaic(&self) -> bool {
        let frame = self.frame.as_ref().map(|frame| &frame.info);
        frame.or(self.info.as_ref()).is_some_and(|info| {
            info.photometric_interpretation != PhotometricInterpretation::LinearRaw
        })
    }

    /// The method the edit is compared with, if it is compared with one.
    pub fn compared_demosaic(&self) -> Option<DemosaicMethod> {
        if !self.is_comparing() || self.candidate().is_some() {
            return None;
        }
        match &self.before_baseline {
            BeforeBaseline::Demosaic(method) => Some(method.clone()),
            BeforeBaseline::Default | BeforeBaseline::AtOpen => None,
        }
    }

    /// What the other side shows of [`Self::compared_demosaic`].
    pub fn compared_demosaic_state(&self) -> Option<ComparedDemosaic> {
        self.compared_demosaic()?;
        let comparison = self.comparison.as_ref()?;
        if let Some(reason) = comparison.failure() {
            return Some(ComparedDemosaic::Failed(reason.to_owned()));
        }
        if comparison.preview().source.is_none() || comparison.awaits_neural() {
            return Some(ComparedDemosaic::Developing);
        }
        Some(match self.source_scale_like(&self.preview) {
            Some(SourceScaleFrame::Awaited) => ComparedDemosaic::AwaitsSourceScale,
            Some(SourceScaleFrame::Refused) => ComparedDemosaic::SourceScaleRefused,
            Some(SourceScaleFrame::Shown) | None => ComparedDemosaic::Shown,
        })
    }

    /// The classic method that the edit is shown with while it asks for the neural one, whose
    /// background pass has not finished or failed.
    pub fn neural_stand_in(
        &self,
        coordinator: &RenderCoordinator,
        options: RenderOptions,
    ) -> Option<DemosaicMethod> {
        let wanted = self.demosaic_method(coordinator, options)?;
        let shown = self.preview.diagnostics.as_ref()?.worker.algorithm;
        (wanted.is_neural() && shown != DemosaicAlgorithm::Neural)
            .then(|| demosaic_method(shown))
            .flatten()
    }

    /// Compare with the default development instead when the photo cannot use the method.
    pub(super) fn drop_unusable_demosaic(
        &mut self,
        coordinator: &RenderCoordinator,
        options: RenderOptions,
    ) {
        if let Some(method) = self.compared_demosaic()
            && self.frame.is_some()
            && !self.can_compare_demosaic(coordinator, options, &method)
        {
            self.set_before_baseline(coordinator, BeforeBaseline::Default);
        }
    }
}
