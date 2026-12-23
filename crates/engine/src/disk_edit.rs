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

    /// Read the sidecar and compare. Returns whether it holds another edit than the known one.
    /// A missing sidecar holds none: a cloud drive may be about to put the new one there, and
    /// the open edit should not vanish.
    fn look(&self, photo: &PhotoId) -> Result<bool, SidecarError> {
        let mut state = self.lock();
        let edit = load_edit(photo)?;
        let changed = match &edit.recipe {
            Some(_) => edit.recipe != state.known || edit.read_only != state.read_only,
            // A newer version's edit that makes no sense here: not to be loaded, but not to be
            // edited either.
            None => edit.read_only && !state.read_only,
        };
        state.found = changed.then_some(edit);
        Ok(changed)
    }

    /// The edit that somebody else saved, once. From then on it is the known one. Never waits:
    /// while the sidecar is being read or written there is none yet.
    pub(crate) fn take_found(&self) -> Option<SavedEdit> {
        let mut state = match self.0.try_lock() {
            Ok(state) => state,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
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

    /// Read the sidecar if the file changed since the last call. Returns whether it holds an edit
    /// for the document to take. A file that cannot be read, perhaps because it is only half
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
