//! The installed LUTs as an application's threads share them.

use std::collections::{HashMap, VecDeque};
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
/// [`Self::installed`] never waits, so it is what an interface thread asks. The exception is the
/// resident GPU preview, which loads the table of a newly chosen LUT there: 30 ms at most.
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
    /// The installed LUTs that could not be read when they were last needed, by hash.
    unreadable: Mutex<HashMap<String, LutWarning>>,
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

    /// Whether the LUT of `recipe` changes the picture and can be used, as far as is known
    /// without reading its file.
    #[must_use]
    pub fn applies_to(&self, recipe: &EditRecipe) -> bool {
        let _opened = self.open();
        active(recipe).is_some_and(|look| self.problem(look).is_none())
    }

    /// Why `look` is not applied. A file that cannot be read is only known once a render needed
    /// it. Never waits: while the store is not open yet, nothing is wrong.
    #[must_use]
    pub fn problem(&self, look: &LutLook) -> Option<LutWarning> {
        if self.installed()?.find(&look.content_hash).is_none() {
            let name = look.name.clone();
            return Some(LutWarning::Missing { name });
        }
        lock(&self.0.unreadable).get(&look.content_hash).cloned()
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
        let hash = look.content_hash.clone();
        match &warning {
            None => {
                lock(&self.0.unreadable).remove(&hash);
                let mut parsed = lock(&self.0.parsed);
                parsed.push_front((hash, luts.clone()));
                parsed.truncate(PARSED);
            }
            Some(unreadable @ LutWarning::Unreadable { .. }) => {
                lock(&self.0.unreadable).insert(hash, unreadable.clone());
            }
            Some(LutWarning::Missing { .. }) => {}
        }
        (luts, warning)
    }

    /// Import files one after the other (see [`LutStore::import`]).
    pub fn import(&self, paths: &[PathBuf]) -> Vec<Result<InstalledLut, String>> {
        let results: Vec<_> =
            self.change(|store| paths.iter().map(|path| store.import(path)).collect());
        // Importing a file again repairs it.
        let mut unreadable = lock(&self.0.unreadable);
        for lut in results.iter().flatten() {
            unreadable.remove(&lut.content_hash);
        }
        drop(unreadable);
        results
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
        assert_eq!(worker.problem(&film.look()), warning);
    }

    #[test]
    fn a_damaged_file_is_reported_and_importing_it_again_repairs_it() {
        let (config, downloads) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let original = downloads.path().join("Film.cube");
        let cube = format!("LUT_3D_SIZE 2\n{}", "1 0 0\n".repeat(8));
        fs::write(&original, cube).unwrap();
        let library = LutLibrary::new(Some(config.path()));
        let film = library.import(std::slice::from_ref(&original))[0]
            .clone()
            .unwrap();
        fs::write(&film.path, "damaged").unwrap();
        let recipe = EditRecipe {
            lut: Some(film.look()),
            ..EditRecipe::default()
        };
        let (_, warning) = library.load_for(&recipe);
        assert!(matches!(warning, Some(LutWarning::Unreadable { .. })));
        assert_eq!(library.problem(&film.look()), warning);
        assert!(!library.applies_to(&recipe));

        // A refused file repairs nothing.
        library.import(std::slice::from_ref(&film.path))[0]
            .as_ref()
            .unwrap_err();
        assert_eq!(library.problem(&film.look()), warning);

        library.import(&[original])[0].as_ref().unwrap();
        assert_eq!(library.problem(&film.look()), None);
        assert!(library.load_for(&recipe).0.active(&recipe).is_some());
    }
}
