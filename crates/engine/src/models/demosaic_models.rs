//! The neural demosaic models that photos can be developed with now.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use rohditor_core::NeuralModels;
use rohditor_edit::{DemosaicMethod, NeuralModel};
use rohditor_neural::{Backend, LazyDemosaicer, NeuralDemosaicer};
use tracing::{info, warn};

use super::{InstalledModel, ModelListing, ModelRegistry, ModelRole};
use crate::settings::AppSettings;

/// How many models stay loaded: one for each side of a comparison.
const MAX_LOADED: usize = 2;

/// The installed neural demosaic models and which one is active, shared by everything that
/// develops photos while the frontend may choose, install or remove one. Clones share them.
///
/// Take [`Self::current`] once per photo and develop with that: it stays the same whatever is
/// chosen meanwhile. A model is loaded when a photo first needs it, from the files installed then,
/// and only the two used last stay loaded.
#[derive(Debug, Clone)]
pub struct DemosaicModels {
    backend: Backend,
    current: Arc<Mutex<Arc<Installed>>>,
}

/// What is installed at one time.
#[derive(Debug, Default)]
pub(super) struct Installed {
    /// In the order of the listing.
    pub(super) models: Vec<Arc<Slot>>,
    /// The one of `models` for photos that name none.
    active: Option<Arc<Slot>>,
    /// The models that were asked for last, the newest at the end.
    recent: Arc<Mutex<VecDeque<Weak<Slot>>>>,
}

/// One model.
pub(super) struct Slot {
    /// What it is loaded from; `None` for a model that was handed over loaded.
    installed: Option<InstalledModel>,
    name: String,
    backend: Backend,
    identity: Identity,
    model: Mutex<LazyDemosaicer>,
}

/// The `content_hash` of a model once it was read; `None` when its files cannot be.
type Identity = Arc<OnceLock<Option<String>>>;

impl DemosaicModels {
    /// No model until [`Self::choose`]. Inference runs on the GPU when ONNX Runtime's WebGPU
    /// provider works, otherwise (or with `cpu_only`) on the CPU.
    #[must_use]
    pub fn new(cpu_only: bool) -> Self {
        Self {
            backend: if cpu_only { Backend::Cpu } else { Backend::Gpu },
            current: Arc::default(),
        }
    }

    /// Use the models of `listing`, and the one that is active among them with `settings` for
    /// photos that name none. `files_changed` says that the files of a model may have been
    /// replaced, so they are loaded again even under the same names. Loads nothing yet. Returns
    /// whether photos may be developed with another model from now on.
    pub fn choose(
        &self,
        listing: &ModelListing,
        settings: &AppSettings,
        files_changed: bool,
    ) -> bool {
        let role = ModelRole::Demosaic;
        let active = listing.active(role, settings.active_model(role));
        let mut current = lock(&self.current);
        let installed = |slot: &Arc<Slot>| slot.installed.clone();
        if !files_changed
            && (listing.for_role(role).cloned().map(Some)).eq(current.models.iter().map(installed))
            && active.cloned() == current.active.as_ref().and_then(installed)
        {
            return false;
        }
        let models: Vec<_> = listing
            .for_role(role)
            .map(|model| {
                let kept = (current.models.iter())
                    .find(|slot| !files_changed && slot.installed.as_ref() == Some(model));
                kept.map_or_else(|| Arc::new(Slot::new(model, self.backend)), Arc::clone)
            })
            .collect();
        let changed = !(models.is_empty() && current.models.is_empty());
        let active = active.and_then(|active| {
            (models.iter()).find(|slot| slot.installed.as_ref() == Some(active))
        });
        *current = Arc::new(Installed {
            active: active.cloned(),
            models,
            recent: Arc::clone(&current.recent),
        });
        changed
    }

    /// The models to develop the next photo with.
    #[must_use]
    pub fn current(&self) -> Arc<dyn NeuralModels> {
        self.installed()
    }

    /// Whether photos can be developed with the model `named`, or with the active one, as far as is
    /// known: one that was not loaded yet, or may be one of those not identified yet, counts. Never
    /// waits for a model.
    #[must_use]
    pub fn is_usable(&self, named: Option<&NeuralModel>) -> bool {
        let installed = self.installed();
        let Some(named) = named else {
            return (installed.active.as_ref()).is_some_and(|slot| slot.model().is_usable());
        };
        (installed.models.iter()).any(|slot| match slot.identity.get() {
            Some(identity) => {
                identity.as_ref() == Some(&named.content_hash) && slot.model().is_usable()
            }
            None => true,
        })
    }

    /// The installed models as an edit names them, without those that [`Self::identify`] has not
    /// read yet.
    #[must_use]
    pub fn named(&self) -> Vec<NeuralModel> {
        let installed = self.installed();
        (installed.models.iter())
            .filter_map(|slot| slot.named())
            .collect()
    }

    /// The active model as an edit names it, once it was identified.
    #[must_use]
    pub fn active(&self) -> Option<NeuralModel> {
        self.installed().active.as_ref()?.named()
    }

    /// Whether both methods develop photos alike: they are the same, or one names the model that is
    /// active for the other.
    #[must_use]
    pub fn are_alike(&self, one: &DemosaicMethod, other: &DemosaicMethod) -> bool {
        let hash = |method: &DemosaicMethod| match method {
            DemosaicMethod::Neural => self.active().map(|model| model.content_hash),
            _ => method
                .neural_model()
                .map(|model| model.content_hash.clone()),
        };
        one == other || hash(one).is_some_and(|one| Some(one) == hash(other))
    }

    /// Read the files of the installed models to tell them apart. This takes a moment, so call it
    /// off the interface thread after every [`Self::choose`] that changed something.
    pub fn identify(&self) {
        for slot in &self.installed().models {
            slot.identity();
        }
    }

    /// The active model if it was loaded.
    #[must_use]
    pub fn loaded(&self) -> Option<Arc<NeuralDemosaicer>> {
        let model = self.installed().active.as_ref()?.model();
        model.loaded()?.ok().cloned()
    }

    /// Why the active model cannot be used, for a settings UI; `None` while nothing speaks against
    /// it. Never loads it, so a broken one is known only once a photo needed it.
    #[must_use]
    pub fn unavailable(&self) -> Option<String> {
        match &self.installed().active {
            None => Some("no model is installed".to_owned()),
            Some(slot) => (slot.model().loaded()?).err().map(str::to_owned),
        }
    }

    /// Use `model` as if it was just chosen, or none.
    #[cfg(test)]
    pub(crate) fn set(&self, model: Option<LazyDemosaicer>) {
        self.set_all(Vec::from_iter(model));
    }

    /// Use these models as if they were just installed, the first as the active one.
    #[cfg(test)]
    pub(crate) fn set_all(&self, models: Vec<LazyDemosaicer>) {
        let slots = (models.into_iter().enumerate())
            .map(|(index, model)| Slot::handed_over(&format!("Model {index}"), model))
            .collect();
        *lock(&self.current) = Installed::of(slots);
    }

    pub(super) fn installed(&self) -> Arc<Installed> {
        Arc::clone(&lock(&self.current))
    }
}

/// A model that is loaded already, or none.
impl From<Option<Arc<NeuralDemosaicer>>> for DemosaicModels {
    fn from(model: Option<Arc<NeuralDemosaicer>>) -> Self {
        let slots = (model.into_iter())
            .map(|model| Slot::handed_over("Neural model", model.into()))
            .collect();
        Self {
            current: Arc::new(Mutex::new(Installed::of(slots))),
            ..Self::new(false)
        }
    }
}

impl Installed {
    fn of(models: Vec<Slot>) -> Arc<Self> {
        let models: Vec<_> = models.into_iter().map(Arc::new).collect();
        Arc::new(Self {
            active: models.first().cloned(),
            models,
            recent: Arc::default(),
        })
    }

    /// Remember that `slot` was asked for last, and unload what was asked for before the last two.
    fn touch(&self, slot: &Arc<Slot>) {
        let mut recent = lock(&self.recent);
        recent.retain(|one| (one.upgrade()).is_some_and(|one| !Arc::ptr_eq(&one, slot)));
        recent.push_back(Arc::downgrade(slot));
        while recent.len() > MAX_LOADED {
            if let Some(oldest) = recent.pop_front().and_then(|oldest| oldest.upgrade()) {
                oldest.unload();
            }
        }
    }
}

impl NeuralModels for Installed {
    /// Waits for the files of models that were not identified yet.
    fn model(&self, named: Option<&NeuralModel>) -> Option<LazyDemosaicer> {
        let slot = match named {
            None => self.active.as_ref(),
            Some(named) => (self.models.iter())
                .find(|slot| slot.identity().as_ref() == Some(&named.content_hash)),
        }?;
        self.touch(slot);
        Some(slot.model())
    }
}

impl Slot {
    fn new(installed: &InstalledModel, backend: Backend) -> Self {
        let identity = Identity::default();
        Self {
            name: installed.name().to_owned(),
            backend,
            model: Mutex::new(lazy(installed.clone(), backend, Arc::clone(&identity))),
            identity,
            installed: Some(installed.clone()),
        }
    }

    fn handed_over(name: &str, model: LazyDemosaicer) -> Self {
        let loaded = model.loaded().and_then(Result::ok);
        Self {
            installed: None,
            name: name.to_owned(),
            backend: Backend::Cpu,
            identity: Arc::new(OnceLock::from(
                loaded.map(|model| model.model_id().sha256_hex()),
            )),
            model: Mutex::new(model),
        }
    }

    pub(super) fn model(&self) -> LazyDemosaicer {
        lock(&self.model).clone()
    }

    /// Load it again when it is next needed. One that failed to load keeps its reason.
    fn unload(&self) {
        let mut model = lock(&self.model);
        if let Some(installed) = self.installed.as_ref().filter(|_| model.is_usable()) {
            *model = lazy(installed.clone(), self.backend, Arc::clone(&self.identity));
        }
    }

    pub(super) fn named(&self) -> Option<NeuralModel> {
        Some(NeuralModel {
            name: self.name.clone(),
            content_hash: self.identity.get()?.clone()?,
        })
    }

    fn identity(&self) -> &Option<String> {
        self.identity.get_or_init(|| {
            let installed = self.installed.as_ref()?;
            match ModelRegistry::demosaicer_id(installed) {
                Ok(id) => Some(id.sha256_hex()),
                Err(error) => {
                    warn!(%error, model = installed.id, "neural model cannot be read");
                    None
                }
            }
        })
    }
}

impl fmt::Debug for Slot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Slot")
            .field("name", &self.name)
            .field("identity", &self.identity.get())
            .field("model", &self.model())
            .finish()
    }
}

fn lazy(model: InstalledModel, backend: Backend, identity: Identity) -> LazyDemosaicer {
    LazyDemosaicer::new(move || {
        let loaded = ModelRegistry::load_demosaicer(&model, backend).map_err(|error| {
            warn!(%error, model = model.id, "neural model failed to load");
            error.to_string()
        })?;
        // An edit must not get other files than the ones it names.
        let hash = loaded.model_id().sha256_hex();
        if *identity.get_or_init(|| Some(hash.clone())) != Some(hash) {
            return Err("its files changed since it was found".to_owned());
        }
        info!(model = model.id, "neural demosaic model loaded");
        Ok(loaded)
    })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
