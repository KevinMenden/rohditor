//! Pure decisions about which backend and base can serve a preview request.

use rohditor_core::NEURAL_FALLBACK_DEMOSAIC;
use rohditor_core::{coverage_plane_components, local_detail_variants};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{EditRecipe, GeometryAdjustments, OpticsAdjustments, RetouchAdjustments};

use crate::coordinator::PreviewResolution;
use crate::document::PreviewIntent;

/// Whether the GPU pipeline implements every stage of `recipe`.
pub fn gpu_supports_recipe(recipe: &EditRecipe) -> bool {
    rohditor_gpu::GpuPreviewProcessor::supports_recipe(recipe)
}

/// A request the GPU could not take although it works, because the photo and the recipe did not
/// fit its memory budget. It holds what decides that, so that the CPU renders the following
/// slider changes without another attempt, and the GPU gets the next recipe that may fit.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct GpuRefusal {
    source_scale: bool,
    /// Decides the size of the display texture.
    geometry: GeometryAdjustments,
    detail: bool,
    defringe: bool,
    optics: OpticsAdjustments,
    retouch: RetouchAdjustments,
    /// Each is as large as the photo.
    local_detail_copies: usize,
    /// Each holds a plane as large as the frame.
    coverage_planes: usize,
    /// Texture and clarity each hold a plane too, and dehaze a small grid.
    presence: [bool; 3],
    /// Content hash of the LUT, whose table is on the GPU.
    lut: Option<String>,
}

impl GpuRefusal {
    pub(super) fn new(recipe: &EditRecipe, source_scale: bool) -> Self {
        Self {
            source_scale,
            geometry: recipe.geometry.clone(),
            detail: recipe.capture_sharpening.is_active() || recipe.noise_reduction.is_active(),
            defringe: recipe.defringe.is_active(),
            optics: recipe.optics.clone(),
            retouch: recipe.retouch.clone(),
            local_detail_copies: local_detail_variants(recipe).len(),
            coverage_planes: coverage_plane_components(recipe),
            presence: recipe.presence_sliders_set(),
            lut: recipe.lut.as_ref().map(|look| look.content_hash.clone()),
        }
    }
}

/// How a resident GPU base was demosaiced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaseDemosaic {
    /// What ran.
    pub algorithm: DemosaicAlgorithm,
    /// What the photo asked for. It differs while the base stands in for the neural pass.
    pub requested: DemosaicAlgorithm,
}

impl BaseDemosaic {
    /// Another neural model develops the photo from now on: this base no longer answers a neural
    /// request, neither as the result nor as the stand-in.
    pub fn neural_model_changed(&mut self) {
        if self.requested == DemosaicAlgorithm::Neural {
            self.requested = NEURAL_FALLBACK_DEMOSAIC;
        }
    }
}

/// Whether a resident GPU base can serve `requested`. While the background
/// neural pass runs, its classic stand-in base keeps serving neural requests;
/// once it is ready, the next request goes to the worker for the neural source.
///
/// A base that was asked for by its own name does not stand in: the worker has to see the first
/// neural request, because that starts the pass.
pub fn gpu_base_algorithm_matches(
    base: BaseDemosaic,
    requested: DemosaicAlgorithm,
    neural_ready: bool,
) -> bool {
    if requested == DemosaicAlgorithm::Neural {
        return base.requested == DemosaicAlgorithm::Neural
            && (base.algorithm == DemosaicAlgorithm::Neural || !neural_ready);
    }
    base.algorithm == requested
}

/// Whether a result at `resolution` answers the viewport's current `intent`.
pub const fn preview_intent_matches_resolution(
    intent: PreviewIntent,
    resolution: PreviewResolution,
) -> bool {
    matches!(
        (intent, resolution),
        (PreviewIntent::CommittedFit, PreviewResolution::Fit)
            | (PreviewIntent::SourceScale, PreviewResolution::SourceScale)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resident_gpu_bases_are_algorithm_specific() {
        use DemosaicAlgorithm::{Amaze, Neural, Rcd};
        let base = |algorithm, requested| BaseDemosaic {
            algorithm,
            requested,
        };
        assert!(gpu_base_algorithm_matches(base(Rcd, Rcd), Rcd, false));
        assert!(!gpu_base_algorithm_matches(base(Rcd, Rcd), Amaze, false));
        // The stand-in serves neural requests only until the neural pass is ready.
        assert!(gpu_base_algorithm_matches(
            base(Amaze, Neural),
            Neural,
            false
        ));
        assert!(!gpu_base_algorithm_matches(
            base(Amaze, Neural),
            Neural,
            true
        ));
        // It is as good as a base that was asked for by its name.
        assert!(gpu_base_algorithm_matches(
            base(Amaze, Neural),
            Amaze,
            false
        ));
        // But that base does not stand in: no neural pass was started for it.
        assert!(!gpu_base_algorithm_matches(
            base(Amaze, Amaze),
            Neural,
            false
        ));
    }

    #[test]
    fn a_base_of_another_neural_model_answers_no_neural_request() {
        use DemosaicAlgorithm::{Amaze, Neural};
        for algorithm in [Neural, Amaze] {
            let mut base = BaseDemosaic {
                algorithm,
                requested: Neural,
            };
            assert!(gpu_base_algorithm_matches(base, Neural, false));
            base.neural_model_changed();
            assert!(!gpu_base_algorithm_matches(base, Neural, false));
            // Without a model the stand-in stays good for what is asked for then.
            let shown = gpu_base_algorithm_matches(base, Amaze, false);
            assert_eq!(shown, algorithm == Amaze);
        }
    }

    #[test]
    fn fit_results_never_answer_a_source_scale_intent() {
        assert!(preview_intent_matches_resolution(
            PreviewIntent::CommittedFit,
            PreviewResolution::Fit
        ));
        assert!(!preview_intent_matches_resolution(
            PreviewIntent::CommittedFit,
            PreviewResolution::SourceScale
        ));
    }
}
