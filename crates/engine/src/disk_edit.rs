//! The saved edit of an open photo as this app last knew it, to notice when somebody else (a cloud
//! drive, another program) changed the sidecar.
//!
//! What counts is the recipe, not the file: the app writes ratings, metadata and snapshots into
//! the same sidecar without touching the edit.
//!
//! It also counts the **Conflict copies** beside the sidecar, the other versions of the edit.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, SystemTime};

use rohditor_edit::EditRecipe;
use rohditor_sidecar::{
    PhotoId, SavedEdit, SavedRecipe, SidecarError, delete_conflict_copies, list_conflict_copies,
    load_edit, save_recipe_over, sidecar_path, use_conflict_copy,
};

/// Shared by a document, its pending saves and the [`SidecarWatcher`](crate::sidecar_watcher).
/// It is locked while the sidecar is read or written, so that the watcher never mistakes a save
/// of this app for somebody else's.
#[derive(Debug, Clone, Default)]
pub struct DiskEdit {
    state: Arc<Mutex<State>>,
    /// How many conflict copies there were when somebody last looked. Not in the state, so that a
    /// frontend can always read it.
    conflict_copies: Arc<AtomicUsize>,
}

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
        Self {
            state: Arc::new(Mutex::new(State {
                known: edit.recipe.clone(),
                read_only: edit.read_only,
                found: None,
            })),
            conflict_copies: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Every state is a usable one, also after a panic.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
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

    /// How many conflict copies were beside the sidecar at the last look.
    pub(crate) fn conflict_copies(&self) -> usize {
        self.conflict_copies.load(Ordering::Relaxed)
    }

    /// Count the conflict copies. Returns whether the number changed.
    fn count_conflict_copies(&self, photo: &PhotoId) -> Result<bool, SidecarError> {
        let count = list_conflict_copies(photo)?.len();
        Ok(self.conflict_copies.swap(count, Ordering::Relaxed) != count)
    }

    /// Let the sidecar and its oldest conflict copy trade places. Returns the edit that is in the
    /// sidecar now, or `None` if there was no conflict copy any more.
    pub(crate) fn use_conflict_copy(
        &self,
        photo: &PhotoId,
        device: &str,
    ) -> Result<Option<SavedEdit>, SidecarError> {
        let mut state = self.lock();
        let used = if use_conflict_copy(photo, device)? {
            let edit = load_edit(photo)?;
            state.known.clone_from(&edit.recipe);
            state.read_only = edit.read_only;
            state.found = None;
            Some(edit)
        } else {
            None
        };
        self.count_conflict_copies(photo)?;
        Ok(used)
    }

    /// Delete the conflict copies. Returns false, and deletes nothing, if there are not as many as
    /// at the last look or the sidecar no longer holds the known edit.
    pub(crate) fn delete_conflict_copies(&self, photo: &PhotoId) -> Result<bool, SidecarError> {
        let state = self.lock();
        let deleted = delete_conflict_copies(photo, self.conflict_copies(), |recipe| {
            recipe == state.known.as_ref()
        })?;
        self.count_conflict_copies(photo)?;
        Ok(deleted)
    }

    /// The state without waiting, or `None` while the sidecar is being read or written.
    fn try_lock(&self) -> Option<MutexGuard<'_, State>> {
        match self.state.try_lock() {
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

/// The coarsest step of file times, which is that of FAT.
const FOLDER_TIME_STEP: Duration = Duration::from_secs(2);

/// What tells two versions of a file apart without reading it.
type Stamp = (SystemTime, u64);

/// The sidecar of an open photo and its conflict copies, looked at from time to time.
#[derive(Debug)]
pub(crate) struct WatchedSidecar {
    photo: PhotoId,
    disk: DiskEdit,
    /// Of the version that was last read; `None` before the first and while there is no file.
    seen: Option<Stamp>,
    /// When the folder had last changed as its conflict copies were counted. Listing a big folder
    /// takes long on a network drive, and this only changes when files come, go or are renamed.
    folder_seen: Option<SystemTime>,
}

impl WatchedSidecar {
    pub(crate) fn new(photo: PhotoId, disk: DiskEdit) -> Self {
        Self {
            photo,
            disk,
            seen: None,
            folder_seen: None,
        }
    }

    /// Look at what changed since the last call. Returns whether the document or the frontend has
    /// something to do about it.
    pub(crate) fn check(&mut self) -> bool {
        let edit_changed = self.check_edit();
        self.check_conflict_copies() || edit_changed
    }

    /// Read the sidecar if the file changed. One that cannot be read, perhaps because it is only
    /// half there, is tried again at the next call.
    fn check_edit(&mut self) -> bool {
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

    /// Count the conflict copies if the folder changed.
    fn check_conflict_copies(&mut self) -> bool {
        let folder = self.photo.path().parent().unwrap_or(Path::new("."));
        let Ok(modified) = fs::metadata(folder).and_then(|folder| folder.modified()) else {
            return false;
        };
        if self.folder_seen == Some(modified) {
            return false;
        }
        match self.disk.count_conflict_copies(&self.photo) {
            Ok(changed) => {
                // A file that comes right after the count may leave the same time on the folder,
                // so a recent one is not trusted yet.
                let settled = modified.elapsed().is_ok_and(|age| age >= FOLDER_TIME_STEP);
                self.folder_seen = settled.then_some(modified);
                changed
            }
            Err(error) => {
                tracing::debug!(%error, "the conflict copies cannot be listed");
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
