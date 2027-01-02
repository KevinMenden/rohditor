//! A demosaic model that is loaded when a photo first needs it.

use std::any::Any;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, OnceLock};

use crate::{ModelId, NeuralDemosaicer};

type Loaded = Result<Arc<NeuralDemosaicer>, String>;

/// One demosaic model, loaded on first use. Clones share the loaded model, and a model that
/// failed to load is not tried again.
#[derive(Clone)]
pub struct LazyDemosaicer(Arc<Inner>);

struct Inner {
    load: Arc<dyn Fn() -> Loaded + Send + Sync>,
    loaded: OnceLock<Loaded>,
    /// Its identity if it was loaded before, see [`LazyDemosaicer::unloaded`].
    known: Option<ModelId>,
}

impl LazyDemosaicer {
    /// `load` runs once, on the thread that first asks for the model.
    #[must_use]
    pub fn new(load: impl Fn() -> Loaded + Send + Sync + 'static) -> Self {
        Self(Arc::new(Inner {
            load: Arc::new(load),
            loaded: OnceLock::new(),
            known: None,
        }))
    }

    /// The same model, which is loaded again when it is next needed. It keeps its [`Self::id`].
    #[must_use]
    pub fn unloaded(&self) -> Self {
        Self(Arc::new(Inner {
            load: Arc::clone(&self.0.load),
            loaded: OnceLock::new(),
            known: self.id(),
        }))
    }

    /// Its identity once it was loaded, for cache keys over its results. Never loads it.
    #[must_use]
    pub fn id(&self) -> Option<ModelId> {
        match self.loaded() {
            Some(loaded) => loaded.ok().map(|model| model.model_id()),
            None => self.0.known,
        }
    }

    /// The model, or why it cannot be used. Loads it on first use, which can take seconds, so
    /// never call this on an interface thread.
    pub fn get(&self) -> Result<&Arc<NeuralDemosaicer>, &str> {
        view(self.0.loaded.get_or_init(|| {
            // Models come from users, and a panic of the runtime must not end the thread that
            // develops the photos.
            catch_unwind(AssertUnwindSafe(|| (self.0.load)()))
                .unwrap_or_else(|payload| Err(panic_reason(payload.as_ref())))
        }))
    }

    /// Like [`Self::get`], but `None` instead of loading the model or waiting for it.
    #[must_use]
    pub fn loaded(&self) -> Option<Result<&Arc<NeuralDemosaicer>, &str>> {
        self.0.loaded.get().map(view)
    }

    /// Whether photos can be developed with it, as far as is known: only a load that failed says
    /// no.
    #[must_use]
    pub fn is_usable(&self) -> bool {
        !matches!(self.loaded(), Some(Err(_)))
    }
}

fn panic_reason(payload: &(dyn Any + Send)) -> String {
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown reason");
    format!("loading it panicked: {message}")
}

fn view(loaded: &Loaded) -> Result<&Arc<NeuralDemosaicer>, &str> {
    loaded.as_ref().map_err(String::as_str)
}

/// A model that is loaded already.
impl From<Arc<NeuralDemosaicer>> for LazyDemosaicer {
    fn from(model: Arc<NeuralDemosaicer>) -> Self {
        let loaded = Ok(model);
        Self(Arc::new(Inner {
            loaded: OnceLock::from(loaded.clone()),
            load: Arc::new(move || loaded.clone()),
            known: None,
        }))
    }
}

/// Whether both are clones of one model.
impl PartialEq for LazyDemosaicer {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for LazyDemosaicer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("LazyDemosaicer")
            .field(&self.0.loaded.get())
            .finish()
    }
}
