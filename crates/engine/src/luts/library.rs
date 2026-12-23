//! The installed LUTs as an application's threads share them.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};

use rohditor_core::LutSet;
use rohditor_edit::{EditRecipe, LutLook};

use super::{InstalledLut, LutStore, LutWarning};

/// How many parsed tables are kept: enough for an edit, the photo next to it and thumbnails.
const PARSED: usize = 4;

/// One [`LutStore`] for the interface and every worker that renders; clones share it.
///
/// The store is opened when it is first needed, which reads every file. Only
/// [`Self::installed`] never waits, so it is what an interface thread asks.
#[derive(Clone, Default)]
pub struct LutLibrary(Arc<Shared>);

#[derive(Default)]
struct Shared {
    config_directory: Option<PathBuf>,
    /// Replaced as a whole by a change, so nobody waits for one.
    store: OnceLock<RwLock<Arc<LutStore>>>,
    /// Held during a change, so that none is lost.
    changing: Mutex<()>,
    /// The tables used last, by the hash of their file, the latest first.
    parsed: Mutex<VecDeque<(String, LutSet)>>,
}

impl LutLibrary {
    /// The LUTs in the `luts` folder of `config_directory`.
    #[must_use]
    pub fn new(config_directory: Option<&Path>) -> Self {
        Self(Arc::new(Shared {
            config_directory: config_directory.map(Path::to_path_buf),
            ..Shared::default()
        }))
    }

    /// The store, opening it first if needed.
    #[must_use]
    pub fn open(&self) -> Arc<LutStore> {
        let store = self.0.store.get_or_init(|| {
            let store = LutStore::open(self.0.config_directory.as_deref());
            RwLock::new(Arc::new(store))
        });
        Arc::clone(&store.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// The store if it is open already.
    #[must_use]
    pub fn installed(&self) -> Option<Arc<LutStore>> {
        self.0.store.get().map(|_| self.open())
    }

    /// Whether the LUT of `recipe` changes the picture and can be found here.
    #[must_use]
    pub fn applies_to(&self, recipe: &EditRecipe) -> bool {
        active(recipe).is_some_and(|look| self.open().find(&look.content_hash).is_some())
    }

    /// As [`LutStore::load_for`], without parsing a table again that was used lately.
    #[must_use]
    pub fn load_for(&self, recipe: &EditRecipe) -> (LutSet, Option<LutWarning>) {
        let Some(look) = active(recipe) else {
            return (LutSet::default(), None);
        };
        let store = self.open();
        if store.find(&look.content_hash).is_some()
            && let Some(luts) = self.parsed(&look.content_hash)
        {
            return (luts, None);
        }
        let (luts, warning) = store.load_for(recipe);
        if warning.is_none() {
            let mut parsed = lock(&self.0.parsed);
            parsed.push_front((look.content_hash.clone(), luts.clone()));
            parsed.truncate(PARSED);
        }
        (luts, warning)
    }

    /// Import files one after the other (see [`LutStore::import`]).
    pub fn import(&self, paths: &[PathBuf]) -> Vec<Result<InstalledLut, String>> {
        self.change(|store| paths.iter().map(|path| store.import(path)).collect())
    }

    /// See [`LutStore::remove`].
    ///
    /// # Errors
    ///
    /// Returns the reason, for the user, when the LUT cannot be deleted.
    pub fn remove(&self, content_hash: &str) -> Result<(), String> {
        self.change(|store| store.remove(content_hash))
    }

    fn change<T>(&self, change: impl FnOnce(&mut LutStore) -> T) -> T {
        let _changing = lock(&self.0.changing);
        let mut store = LutStore::clone(&self.open());
        let result = change(&mut store);
        if let Some(shared) = self.0.store.get() {
            *shared.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(store);
        }
        result
    }

    fn parsed(&self, content_hash: &str) -> Option<LutSet> {
        let mut parsed = lock(&self.0.parsed);
        let index = parsed.iter().position(|(hash, _)| hash == content_hash)?;
        let entry = parsed.remove(index)?;
        let luts = entry.1.clone();
        parsed.push_front(entry);
        Some(luts)
    }
}

fn active(recipe: &EditRecipe) -> Option<&LutLook> {
    recipe.lut.as_ref().filter(|look| look.is_active())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::fs;

    use super::*;

    #[test]
    fn clones_share_what_is_installed_and_removed() {
        let (config, downloads) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let library = LutLibrary::new(Some(config.path()));
        let worker = library.clone();
        assert!(library.installed().is_none(), "nothing asked for it yet");

        let good = downloads.path().join("Film.cube");
        fs::write(&good, format!("LUT_3D_SIZE 2\n{}", "1 0 0\n".repeat(8))).unwrap();
        let bad = downloads.path().join("bad.cube");
        fs::write(&bad, "nothing").unwrap();
        let results = library.import(&[bad, good]);
        assert!(results[0].as_ref().unwrap_err().contains("bad.cube"));
        let film = results[1].clone().unwrap();
        assert_eq!(
            worker.installed().unwrap().luts(),
            std::slice::from_ref(&film)
        );

        let recipe = EditRecipe {
            lut: Some(film.look()),
            ..EditRecipe::default()
        };
        assert!(worker.applies_to(&recipe));
        assert!(worker.load_for(&recipe).0.active(&recipe).is_some());
        // The table is kept, so this does not read the file again.
        fs::write(&film.path, "damaged").unwrap();
        assert!(worker.load_for(&recipe).0.active(&recipe).is_some());

        library.remove(&film.content_hash).unwrap();
        assert!(!worker.applies_to(&recipe));
        let (luts, warning) = worker.load_for(&recipe);
        assert!(luts.active(&recipe).is_none());
        assert!(matches!(warning, Some(LutWarning::Missing { .. })));
    }
}
