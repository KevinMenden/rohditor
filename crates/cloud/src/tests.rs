//! Tests of the sync against a cloud folder in memory.

mod conflicts;
mod folders;
mod killed;
mod luts;
mod previews;
mod sidecars;

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use rohditor_edit::EditRecipe;
use rohditor_sidecar::marks::MarksChange;
use rohditor_sidecar::{PhotoId, load_marks, load_recipe, save_recipe, update_marks};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::{MemoryStorage, SyncError, SyncFolder, SyncReport, SyncState};

const SIDECAR: &str = "a.ARW.rohdit";
const CONFLICT_COPY: &str = "a.ARW.conflict-phone.rohdit";

/// A phone with a synced folder. The other device is played by [`MemoryStorage`]'s own methods.
struct Phone {
    folder: TempDir,
    state: SyncState,
    /// The state as it was last saved during a sync.
    saved: RefCell<SyncState>,
    preview_cache_bytes: u64,
    open_folder: Mutex<Option<String>>,
}

impl Phone {
    fn new() -> Self {
        Self {
            folder: tempfile::tempdir().unwrap(),
            state: SyncState::default(),
            saved: RefCell::default(),
            preview_cache_bytes: 1000,
            open_folder: Mutex::default(),
        }
    }

    /// A phone and a cloud that both have a photo with the sidecar `contents`.
    fn synced(contents: &[u8]) -> (Self, MemoryStorage) {
        let (mut phone, cloud) = (Self::new(), MemoryStorage::default());
        cloud.put(SIDECAR, contents);
        phone.sync(&cloud);
        assert_eq!(phone.read(SIDECAR).unwrap(), contents);
        (phone, cloud)
    }

    fn try_sync(&mut self, cloud: &MemoryStorage) -> Result<SyncReport, SyncError> {
        self.sync_unless(cloud, false)
    }

    fn sync_unless(
        &mut self,
        cloud: &MemoryStorage,
        cancelled: bool,
    ) -> Result<SyncReport, SyncError> {
        let target = SyncFolder {
            storage: cloud,
            folder: self.folder.path(),
            device: "phone",
            preview_cache_bytes: self.preview_cache_bytes,
            open_folder: &self.open_folder,
        };
        let mut report = SyncReport::default();
        let result = target.sync(
            &mut self.state,
            &mut report,
            &|state| *self.saved.borrow_mut() = state.clone(),
            &AtomicBool::new(cancelled),
        );
        // The state is stored between any two syncs.
        let path = self.folder.path().join("state.json");
        self.state.save(&path).unwrap();
        let stored = SyncState::load(&path).unwrap();
        assert_eq!(stored, self.state);
        fs::remove_file(path).unwrap();
        result.map(|()| report)
    }

    /// Sync, and check that everything is settled: another sync has nothing to do.
    fn sync(&mut self, cloud: &MemoryStorage) -> SyncReport {
        let report = self.try_sync(cloud).unwrap();
        if report.skipped.is_empty() {
            assert!(self.pending(cloud).is_empty());
        }
        let reads = cloud.reads();
        let again = self.try_sync(cloud).unwrap();
        assert_eq!(again.pulled.len() + again.pushed.len(), 0, "{again:?}");
        assert_eq!(cloud.reads(), reads, "nothing is read twice");
        report
    }

    fn pending(&self, cloud: &MemoryStorage) -> Vec<String> {
        let target = SyncFolder {
            storage: cloud,
            folder: self.folder.path(),
            device: "phone",
            preview_cache_bytes: self.preview_cache_bytes,
            open_folder: &self.open_folder,
        };
        target.pending(&self.state).unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn read(&self, name: &str) -> Option<Vec<u8>> {
        fs::read(self.path(name)).ok()
    }

    fn write(&self, path: &str, contents: &[u8]) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    /// The paths of all files and empty folders but the hidden ones, sorted.
    fn names(&self) -> Vec<String> {
        fn collect(folder: &Path, prefix: &str, names: &mut Vec<String>) {
            for entry in fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                if name.starts_with('.') {
                    continue;
                }
                let path = format!("{prefix}{name}");
                let is_folder = entry.file_type().unwrap().is_dir();
                if is_folder && fs::read_dir(entry.path()).unwrap().next().is_some() {
                    collect(&entry.path(), &format!("{path}/"), names);
                } else {
                    names.push(path);
                }
            }
        }
        let mut names = Vec::new();
        collect(self.folder.path(), "", &mut names);
        names.sort();
        names
    }

    fn photo(&self) -> PhotoId {
        PhotoId::original(self.path("a.ARW"))
    }

    fn edit(&self, change: impl FnOnce(&mut EditRecipe)) {
        let mut recipe = load_recipe(&self.photo()).unwrap().unwrap_or_default();
        change(&mut recipe);
        save_recipe(&self.photo(), &recipe).unwrap();
    }

    fn rate(&self, rating: u8) {
        update_marks(&self.photo(), |marks| {
            marks.with(MarksChange::Rating(rating))
        })
        .unwrap();
    }

    fn rating(&self) -> u8 {
        load_marks(&self.photo()).unwrap().rating
    }

    /// The exposure and saturation of the photo.
    fn look(&self) -> (f32, f32) {
        look(&self.read(SIDECAR).unwrap())
    }
}

/// A sidecar with an exposure and a saturation, written at `modified`.
fn sidecar(modified: u64, exposure_ev: f32, saturation: f32) -> Vec<u8> {
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = exposure_ev;
    recipe.color.saturation = saturation;
    json!({"format_version": 1, "modified": modified, "recipe": recipe})
        .to_string()
        .into_bytes()
}

fn rated(modified: u64, rating: u8) -> Vec<u8> {
    json!({"format_version": 1, "modified": modified, "marks": {"rating": rating}})
        .to_string()
        .into_bytes()
}

fn look(sidecar: &[u8]) -> (f32, f32) {
    let sidecar: Value = serde_json::from_slice(sidecar).unwrap();
    let recipe: EditRecipe = serde_json::from_value(sidecar["recipe"].clone()).unwrap();
    (recipe.light.exposure_ev, recipe.color.saturation)
}

/// Later than anything the phone writes in a test.
const FUTURE: u64 = 1 << 40;
