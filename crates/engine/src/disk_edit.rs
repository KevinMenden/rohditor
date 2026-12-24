//! The saved edit of an open photo as this app last knew it, to notice when somebody else (a cloud
//! drive, another program) changed the sidecar.
//!
//! What counts is the recipe, not the file: the app writes ratings, metadata and snapshots into
//! the same sidecar without touching the edit.

use std::fs;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::SystemTime;

use rohditor_edit::EditRecipe;
use rohditor_sidecar::{
    PhotoId, SavedEdit, SavedRecipe, SidecarError, load_edit, save_recipe_over, sidecar_path,
};

/// Shared by a document, its pending saves and the [`SidecarWatcher`](crate::sidecar_watcher).
/// It is locked while the sidecar is read or written, so that the watcher never mistakes a save
/// of this app for somebody else's.
#[derive(Debug, Clone, Default)]
pub struct DiskEdit(Arc<Mutex<State>>);

#[derive(Debug, Default)]
struct State {
    /// The recipe last read from or written to the sidecar; `None` before there is one.
    known: Option<EditRecipe>,
    /// A newer version wrote the sidecar, so there is more to it than `known`.
    read_only: bool,
    /// Another edit that the watcher found there and the document did not take yet.
    found: Option<SavedEdit>,
}

impl DiskEdit {
    /// `edit` was just read from the sidecar.
    pub fn new(edit: &SavedEdit) -> Self {
        Self(Arc::new(Mutex::new(State {
            known: edit.recipe.clone(),
            read_only: edit.read_only,
            found: None,
        })))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Every state is a usable one, also after a panic.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Save `recipe`. An edit on disk that this app does not know is kept as a snapshot.
    pub(crate) fn save(
        &self,
        photo: &PhotoId,
        recipe: &EditRecipe,
    ) -> Result<SavedRecipe, SidecarError> {
        let mut state = self.lock();
        let saved = save_recipe_over(photo, recipe, state.known.as_ref())?;
        state.known = Some(recipe.clone());
        state.read_only = false;
        state.found = None;
        Ok(saved)
    }

    /// Read the sidecar and compare. Returns whether the document has something to do: there is
    /// another edit than the known one, or the one it did not take yet is gone. A missing sidecar holds no edit: a cloud drive may be about to put the new one there, and the
    /// open edit should not vanish.
    fn look(&self, photo: &PhotoId) -> Result<bool, SidecarError> {
        let mut state = self.lock();
        let edit = load_edit(photo)?;
        let changed = match &edit.recipe {
            Some(_) => edit.recipe != state.known || edit.read_only != state.read_only,
            // A newer version's edit that makes no sense here: not to be loaded, but not to be
            // edited either.
            None => edit.read_only && !state.read_only,
        };
        let before = std::mem::replace(&mut state.found, changed.then_some(edit));
        Ok(changed || before.is_some())
    }

    /// The state without waiting, or `None` while the sidecar is being read or written.
    fn try_lock(&self) -> Option<MutexGuard<'_, State>> {
        match self.0.try_lock() {
            Ok(state) => Some(state),
            Err(TryLockError::Poisoned(error)) => Some(error.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Whether a newer version wrote the sidecar, also when the document did not take its edit
    /// yet. Never waits: `None` while the sidecar is being read or written.
    pub(crate) fn read_only(&self) -> Option<bool> {
        let state = self.try_lock()?;
        Some(
            state
                .found
                .as_ref()
                .map_or(state.read_only, |edit| edit.read_only),
        )
    }

    /// The recipe last read from or written to the sidecar. Never waits: `None` also while the
    /// sidecar is being read or written.
    pub(crate) fn known(&self) -> Option<EditRecipe> {
        self.try_lock()?.known.clone()
    }

    /// The edit that somebody else saved, once. From then on it is the known one. Never waits:
    /// while the sidecar is being read or written there is none yet.
    pub(crate) fn take_found(&self) -> Option<SavedEdit> {
        let mut state = self.try_lock()?;
        let edit = state.found.take()?;
        if edit.recipe.is_some() {
            state.known.clone_from(&edit.recipe);
        }
        state.read_only = edit.read_only;
        Some(edit)
    }
}

/// What tells two versions of a file apart without reading it.
type Stamp = (SystemTime, u64);

/// The sidecar of an open photo, looked at from time to time.
#[derive(Debug)]
pub(crate) struct WatchedSidecar {
    photo: PhotoId,
    disk: DiskEdit,
    /// Of the version that was last read; `None` before the first and while there is no file.
    seen: Option<Stamp>,
}

impl WatchedSidecar {
    pub(crate) fn new(photo: PhotoId, disk: DiskEdit) -> Self {
        Self {
            photo,
            disk,
            seen: None,
        }
    }

    /// Read the sidecar if the file changed since the last call. Returns whether the document
    /// has something to do about it. A file that cannot be read, perhaps because it is only half
    /// there, is tried again at the next call.
    pub(crate) fn check(&mut self) -> bool {
        let Ok(stamp) = self.stamp() else {
            return false;
        };
        if stamp == self.seen {
            return false;
        }
        // Stamped before reading: a change in between is read again.
        match self.disk.look(&self.photo) {
            Ok(changed) => {
                self.seen = stamp;
                changed
            }
            Err(error) => {
                tracing::debug!(%error, "the changed sidecar cannot be read yet");
                false
            }
        }
    }

    fn stamp(&self) -> io::Result<Option<Stamp>> {
        let path = sidecar_path(&self.photo).map_err(io::Error::other)?;
        match fs::metadata(path) {
            Ok(file) => Ok(Some((file.modified()?, file.len()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}
