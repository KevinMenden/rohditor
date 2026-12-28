//! Which demosaic develops a photo: the method its **Recipe** names, or else the app's default.
//!
//! Every path decides it here, once, before it develops: the stages below take
//! [`RenderOptions::demosaic`] as decided. (They cannot ask the recipe themselves, because a
//! preview runs with a classic stand-in while the neural pass is still under way.)

use std::fmt;

use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{DemosaicMethod, EditRecipe};
use rohditor_raw::{PhotometricInterpretation, RawFrame};

use crate::{CpuPipeline, NEURAL_FALLBACK_DEMOSAIC, RenderOptions};

/// Why a photo is not developed with the demosaic it asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemosaicWarning {
    /// It asks for the neural demosaic, but no model is loaded.
    NeuralUnavailable,
}

impl fmt::Display for DemosaicWarning {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::NeuralUnavailable = self;
        write!(
            formatter,
            "The neural demosaic has no model loaded, so {} is used instead",
            demosaic_method(NEURAL_FALLBACK_DEMOSAIC).map_or("another method", |m| m.label())
        )
    }
}

/// The demosaic that develops a photo, see [`resolve_demosaic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedDemosaic {
    pub algorithm: DemosaicAlgorithm,
    /// Set when it is not the one that was asked for.
    pub warning: Option<DemosaicWarning>,
}

/// The demosaic to develop `recipe` with: its own method, or `default` when it names none.
/// Without a loaded model, [`NEURAL_FALLBACK_DEMOSAIC`] takes the place of the neural one.
///
/// Resolving again with the result as `default` changes nothing, except that the warning is gone
/// for a recipe that names no method.
#[must_use]
pub fn resolve_demosaic(
    recipe: &EditRecipe,
    default: DemosaicAlgorithm,
    neural_loaded: bool,
) -> ResolvedDemosaic {
    let wanted = recipe.demosaic.map_or(default, demosaic_algorithm);
    if wanted == DemosaicAlgorithm::Neural && !neural_loaded {
        return ResolvedDemosaic {
            algorithm: NEURAL_FALLBACK_DEMOSAIC,
            warning: Some(DemosaicWarning::NeuralUnavailable),
        };
    }
    ResolvedDemosaic {
        algorithm: wanted,
        warning: None,
    }
}

/// The algorithm of a recipe's method.
#[must_use]
pub const fn demosaic_algorithm(method: DemosaicMethod) -> DemosaicAlgorithm {
    match method {
        DemosaicMethod::MalvarHeCutler => DemosaicAlgorithm::MalvarHeCutler,
        DemosaicMethod::Rcd => DemosaicAlgorithm::Rcd,
        DemosaicMethod::Amaze => DemosaicAlgorithm::Amaze,
        DemosaicMethod::Neural => DemosaicAlgorithm::Neural,
    }
}

/// The method a recipe names `algorithm` by; `None` for bilinear, which an edit cannot choose.
#[must_use]
pub const fn demosaic_method(algorithm: DemosaicAlgorithm) -> Option<DemosaicMethod> {
    match algorithm {
        DemosaicAlgorithm::Bilinear => None,
        DemosaicAlgorithm::MalvarHeCutler => Some(DemosaicMethod::MalvarHeCutler),
        DemosaicAlgorithm::Rcd => Some(DemosaicMethod::Rcd),
        DemosaicAlgorithm::Amaze => Some(DemosaicMethod::Amaze),
        DemosaicAlgorithm::Neural => Some(DemosaicMethod::Neural),
    }
}

impl RenderOptions {
    /// These options with the demosaic that develops `recipe`, see [`resolve_demosaic`].
    #[must_use]
    pub fn for_recipe(self, recipe: &EditRecipe, neural_loaded: bool) -> Self {
        Self {
            demosaic: resolve_demosaic(recipe, self.demosaic, neural_loaded).algorithm,
            ..self
        }
    }
}

impl CpuPipeline {
    /// `options`, which hold the app's default demosaic, with the one that develops `recipe` with
    /// the model this pipeline has.
    #[must_use]
    pub fn options_for(&self, recipe: &EditRecipe, options: RenderOptions) -> RenderOptions {
        options.for_recipe(recipe, self.neural().is_some())
    }

    /// Why `frame` is not developed with the demosaic that `recipe` or `options` ask for. A photo
    /// that is already demosaiced misses nothing.
    #[must_use]
    pub fn demosaic_warning(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
    ) -> Option<DemosaicWarning> {
        if frame.info.photometric_interpretation == PhotometricInterpretation::LinearRaw {
            return None;
        }
        resolve_demosaic(recipe, options.demosaic, self.neural().is_some()).warning
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipe(demosaic: Option<DemosaicMethod>) -> EditRecipe {
        EditRecipe {
            demosaic,
            ..EditRecipe::default()
        }
    }

    #[test]
    fn a_recipe_without_a_method_follows_the_default() {
        for default in [DemosaicAlgorithm::Rcd, DemosaicAlgorithm::Neural] {
            let resolved = resolve_demosaic(&recipe(None), default, true);
            assert_eq!(resolved.algorithm, default);
            assert_eq!(resolved.warning, None);
        }
    }

    #[test]
    fn a_method_wins_over_the_default() {
        for method in DemosaicMethod::ALL {
            let resolved = resolve_demosaic(&recipe(Some(method)), DemosaicAlgorithm::Rcd, true);
            assert_eq!(resolved.algorithm, demosaic_algorithm(method));
            assert_eq!(resolved.warning, None);
            assert_eq!(demosaic_method(resolved.algorithm), Some(method));
        }
    }

    #[test]
    fn neural_without_a_model_falls_back_with_a_warning() {
        let neural = recipe(Some(DemosaicMethod::Neural));
        for (recipe, default) in [
            (&neural, DemosaicAlgorithm::Rcd),
            (&recipe(None), DemosaicAlgorithm::Neural),
        ] {
            let resolved = resolve_demosaic(recipe, default, false);
            assert_eq!(resolved.algorithm, NEURAL_FALLBACK_DEMOSAIC);
            assert_eq!(resolved.warning, Some(DemosaicWarning::NeuralUnavailable));
        }
        // Another method does not need the model, whatever the default is.
        let rcd = recipe(Some(DemosaicMethod::Rcd));
        let resolved = resolve_demosaic(&rcd, DemosaicAlgorithm::Neural, false);
        assert_eq!(resolved.algorithm, DemosaicAlgorithm::Rcd);
        assert_eq!(resolved.warning, None);
    }

    #[test]
    fn a_method_and_its_algorithm_share_their_stable_name() {
        for method in DemosaicMethod::ALL {
            let name = serde_json::to_string(&method).expect("serialize");
            assert_eq!(
                name,
                format!("\"{}\"", demosaic_algorithm(method).stable_name())
            );
        }
    }
}
