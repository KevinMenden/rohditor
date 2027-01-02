//! Where the pipeline gets the neural demosaic model of a photo from.

use std::fmt;
use std::sync::Arc;

use rohditor_edit::{DemosaicMethod, EditRecipe, NeuralModel};
use rohditor_neural::{LazyDemosaicer, ModelId, NeuralDemosaicer};

use crate::CpuPipeline;

/// The neural demosaic models that photos can be developed with.
///
/// The answers must stay the same for as long as a pipeline holds them, because one photo asks
/// several times.
pub trait NeuralModels: fmt::Debug + Send + Sync {
    /// The model `named`, or the one for photos that name none; `None` when it is not there. Ask
    /// only for a photo that is to be developed with it: the app runtime keeps just the models
    /// that were asked for last.
    fn model(&self, named: Option<&NeuralModel>) -> Option<LazyDemosaicer>;
}

/// This one model for every photo, whichever its edit names.
impl NeuralModels for LazyDemosaicer {
    fn model(&self, _: Option<&NeuralModel>) -> Option<LazyDemosaicer> {
        Some(self.clone())
    }
}

impl CpuPipeline {
    /// Develop every photo that asks for the neural demosaic with this loaded model, also one
    /// whose edit names another.
    #[must_use]
    pub fn with_neural(self, neural: Arc<NeuralDemosaicer>) -> Self {
        self.with_neural_models(Arc::new(LazyDemosaicer::from(neural)))
    }

    /// Use `models` for the neural demosaic. Each is loaded when a photo first needs it.
    #[must_use]
    pub fn with_neural_models(mut self, models: Arc<dyn NeuralModels>) -> Self {
        self.neural = Some(models);
        self
    }

    /// The model for `recipe`, loaded or not, when it is developed with the neural demosaic.
    #[must_use]
    pub fn neural_model(&self, recipe: &EditRecipe) -> Option<LazyDemosaicer> {
        let named = recipe
            .demosaic
            .as_ref()
            .and_then(DemosaicMethod::neural_model);
        self.neural.as_ref()?.model(named)
    }

    /// The model for `recipe`, if there is one that loads. The first call loads it, so ask only
    /// for a photo that needs it.
    #[must_use]
    pub fn neural(&self, recipe: &EditRecipe) -> Option<Arc<NeuralDemosaicer>> {
        self.neural_model(recipe)?.get().ok().cloned()
    }

    /// Identity of the model for `recipe`, for cache keys over its results. Loads it like
    /// [`Self::neural`].
    #[must_use]
    pub fn neural_model_id(&self, recipe: &EditRecipe) -> Option<ModelId> {
        self.neural(recipe).map(|model| model.model_id())
    }
}
