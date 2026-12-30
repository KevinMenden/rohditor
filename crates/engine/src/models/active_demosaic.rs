//! The neural demosaic model that is active now.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rohditor_neural::{Backend, LazyDemosaicer, NeuralDemosaicer};
use tracing::{info, warn};

use super::{InstalledModel, ModelListing, ModelRegistry, ModelRole};
use crate::settings::AppSettings;

/// The active neural demosaic model, shared by everything that develops photos while the frontend
/// may choose, install or remove one. Clones share the choice.
///
/// Take [`Self::current`] once per photo and develop with that: it stays the same choice whatever is
/// chosen meanwhile. It is loaded when a photo first needs it, from the files installed then.
#[derive(Debug, Clone)]
pub struct ActiveDemosaicModel {
    backend: Backend,
    active: Arc<Mutex<Option<Active>>>,
}

#[derive(Debug)]
struct Active {
    /// What it was loaded from; `None` for a model that was handed over loaded.
    installed: Option<InstalledModel>,
    model: LazyDemosaicer,
}

impl ActiveDemosaicModel {
    /// No model until [`Self::choose`]. Inference runs on the GPU when ONNX Runtime's WebGPU
    /// provider works, otherwise (or with `cpu_only`) on the CPU.
    #[must_use]
    pub fn new(cpu_only: bool) -> Self {
        Self {
            backend: if cpu_only { Backend::Cpu } else { Backend::Gpu },
            active: Arc::default(),
        }
    }

    /// Use the model that is active among `listing` with `settings`. `files_changed` says that the
    /// files of a model may have been replaced, so it is loaded again even if it is the same
    /// choice. Loads nothing yet. Returns whether another model develops photos from now on.
    pub fn choose(
        &self,
        listing: &ModelListing,
        settings: &AppSettings,
        files_changed: bool,
    ) -> bool {
        let role = ModelRole::Demosaic;
        let chosen = listing.active(role, settings.active_model(role));
        let mut active = self.lock();
        let unchanged = match (active.as_ref(), chosen) {
            (None, None) => true,
            (Some(active), Some(chosen)) => {
                !files_changed && active.installed.as_ref() == Some(chosen)
            }
            _ => false,
        };
        if unchanged {
            return false;
        }
        *active = chosen.map(|installed| Active {
            installed: Some(installed.clone()),
            model: lazy(installed.clone(), self.backend),
        });
        true
    }

    /// The model to develop the next photo with, if one is installed.
    #[must_use]
    pub fn current(&self) -> Option<LazyDemosaicer> {
        self.lock().as_ref().map(|active| active.model.clone())
    }

    /// Why the neural demosaic cannot be used, for a settings UI; `None` while nothing speaks
    /// against it. Never loads the model, so a broken one is known only once a photo needed it.
    #[must_use]
    pub fn unavailable(&self) -> Option<String> {
        match self.current() {
            None => Some("no model is installed".to_owned()),
            Some(model) => (model.loaded()?).err().map(str::to_owned),
        }
    }

    /// Use `model` as if it was just chosen.
    #[cfg(test)]
    pub(crate) fn set(&self, model: Option<LazyDemosaicer>) {
        *self.lock() = model.map(|model| Active {
            installed: None,
            model,
        });
    }

    fn lock(&self) -> MutexGuard<'_, Option<Active>> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A model that is loaded already, or none.
impl From<Option<Arc<NeuralDemosaicer>>> for ActiveDemosaicModel {
    fn from(model: Option<Arc<NeuralDemosaicer>>) -> Self {
        let active = model.map(|model| Active {
            installed: None,
            model: model.into(),
        });
        Self {
            active: Arc::new(Mutex::new(active)),
            ..Self::new(false)
        }
    }
}

fn lazy(model: InstalledModel, backend: Backend) -> LazyDemosaicer {
    LazyDemosaicer::new(move || {
        let loaded = ModelRegistry::load_demosaicer(&model, backend);
        match &loaded {
            Ok(_) => info!(model = model.id, "neural demosaic model loaded"),
            Err(error) => warn!(%error, model = model.id, "neural model failed to load"),
        }
        loaded.map_err(|error| error.to_string())
    })
}
