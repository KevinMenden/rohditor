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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DemosaicWarning {
    /// It asks for the neural demosaic, but no model is loaded.
    NeuralUnavailable,
    /// Its edit names a neural model that is not installed, or does not load. Another model never
    /// takes its place, because the result would look like the chosen one's.
    ModelUnavailable {
        /// What the model was called when it was chosen.
        name: String,
    },
}

impl fmt::Display for DemosaicWarning {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fallback = demosaic_method(NEURAL_FALLBACK_DEMOSAIC);
        let fallback = fallback.as_ref().map_or("another method", |m| m.label());
        match self {
            Self::NeuralUnavailable => write!(
                formatter,
                "The neural demosaic has no model loaded, so {fallback} is used instead"
            ),
            Self::ModelUnavailable { name } => write!(
                formatter,
                "The neural model “{name}” is not installed in the version this edit uses, or \
                 does not load, so {fallback} is used instead"
            ),
        }
    }
}

/// The demosaic that develops a photo, see [`resolve_demosaic`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDemosaic {
    pub algorithm: DemosaicAlgorithm,
    /// Set when it is not the one that was asked for.
    pub warning: Option<DemosaicWarning>,
}

/// The demosaic to develop `recipe` with: its own method, or `default` when it names none.
/// `neural_usable` says whether the neural model that the recipe asks for, by name or as the active
/// one, is there; otherwise [`NEURAL_FALLBACK_DEMOSAIC`] takes its place.
///
/// Resolving again with the result as `default` changes nothing, except that the warning is gone
/// for a recipe that names no method.
#[must_use]
pub fn resolve_demosaic(
    recipe: &EditRecipe,
    default: DemosaicAlgorithm,
    neural_usable: bool,
) -> ResolvedDemosaic {
    let wanted = (recipe.demosaic.as_ref()).map_or(default, demosaic_algorithm);
    if wanted == DemosaicAlgorithm::Neural && !neural_usable {
        return ResolvedDemosaic {
            algorithm: NEURAL_FALLBACK_DEMOSAIC,
            warning: Some(unavailable(recipe)),
        };
    }
    ResolvedDemosaic {
        algorithm: wanted,
        warning: None,
    }
}

fn unavailable(recipe: &EditRecipe) -> DemosaicWarning {
    let named = (recipe.demosaic.as_ref()).and_then(DemosaicMethod::neural_model);
    named.map_or(DemosaicWarning::NeuralUnavailable, |model| {
        DemosaicWarning::ModelUnavailable {
            name: model.name.clone(),
        }
    })
}

/// The algorithm of a recipe's method.
#[must_use]
pub const fn demosaic_algorithm(method: &DemosaicMethod) -> DemosaicAlgorithm {
    match method {
        DemosaicMethod::MalvarHeCutler => DemosaicAlgorithm::MalvarHeCutler,
        DemosaicMethod::Rcd => DemosaicAlgorithm::Rcd,
        DemosaicMethod::Amaze => DemosaicAlgorithm::Amaze,
        DemosaicMethod::Neural | DemosaicMethod::NeuralModel(_) => DemosaicAlgorithm::Neural,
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

impl CpuPipeline {
    /// `options`, which hold the app's default demosaic, with the one that develops `recipe` with
    /// the models this pipeline has.
    #[must_use]
    pub fn options_for(&self, recipe: &EditRecipe, options: RenderOptions) -> RenderOptions {
        RenderOptions {
            demosaic: self.resolve_demosaic(recipe, options.demosaic).algorithm,
            ..options
        }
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
        self.resolve_demosaic(recipe, options.demosaic).warning
    }

    /// [`resolve_demosaic`] with the models of this pipeline; one is loaded only for a photo that
    /// asks for it.
    fn resolve_demosaic(
        &self,
        recipe: &EditRecipe,
        default: DemosaicAlgorithm,
    ) -> ResolvedDemosaic {
        let resolved = resolve_demosaic(recipe, default, true);
        if resolved.algorithm == DemosaicAlgorithm::Neural && self.neural(recipe).is_none() {
            return resolve_demosaic(recipe, default, false);
        }
        resolved
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rohditor_edit::NeuralModel;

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
            let resolved =
                resolve_demosaic(&recipe(Some(method.clone())), DemosaicAlgorithm::Rcd, true);
            assert_eq!(resolved.algorithm, demosaic_algorithm(&method));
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
    fn a_named_model_that_is_missing_is_named_in_the_warning() {
        let named = recipe(Some(DemosaicMethod::NeuralModel(NeuralModel {
            name: "Model A".to_owned(),
            content_hash: "a".repeat(64),
        })));
        let resolved = resolve_demosaic(&named, DemosaicAlgorithm::Rcd, true);
        assert_eq!(resolved.algorithm, DemosaicAlgorithm::Neural);
        let resolved = resolve_demosaic(&named, DemosaicAlgorithm::Rcd, false);
        assert_eq!(resolved.algorithm, NEURAL_FALLBACK_DEMOSAIC);
        assert!(
            resolved
                .warning
                .expect("a warning")
                .to_string()
                .contains("Model A")
        );
    }

    #[test]
    fn a_pipeline_loads_its_model_only_for_a_photo_that_asks_for_it() {
        let model = rohditor_neural::LazyDemosaicer::new(|| Err("the file is gone".to_owned()));
        let pipeline = CpuPipeline::default().with_neural_models(Arc::new(model.clone()));
        let rcd = recipe(Some(DemosaicMethod::Rcd));
        let options = pipeline.options_for(&rcd, RenderOptions::default());
        assert_eq!(options.demosaic, DemosaicAlgorithm::Rcd);
        assert!(model.loaded().is_none());

        // One that cannot be loaded is as good as none.
        let neural = recipe(Some(DemosaicMethod::Neural));
        let options = pipeline.options_for(&neural, options);
        assert_eq!(options.demosaic, NEURAL_FALLBACK_DEMOSAIC);
        assert!(!model.is_usable());
    }

    #[test]
    fn a_method_and_its_algorithm_share_their_stable_name() {
        for method in DemosaicMethod::ALL {
            let name = serde_json::to_string(&method).expect("serialize");
            assert_eq!(
                name,
                format!("\"{}\"", demosaic_algorithm(&method).stable_name())
            );
        }
    }
}
