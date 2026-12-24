//! Syncing one folder with the cloud.

mod luts;
mod previews;
mod sidecars;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rohditor_sidecar::{
    SidecarError, is_removed_when_cleared, parse_copy_sidecar_name, replace_sidecar,
    write_transactionally,
};
use thiserror::Error;

use crate::file_kind::FileKind;
use crate::state::{SyncState, SyncedSidecar};
use crate::storage::{Change, CloudStorage, Cursor, ItemId, RemoteItem, StorageError};

/// A hidden file that every sync leaves in the folder. If it is missing although the state knows
/// sidecars, the folder was lost as a whole (cleared app storage, say, or another folder), so its
/// missing sidecars do not mean that the user removed them.
const FOLDER_MARKER: &str = ".rohditor-sync";

/// How many new files a sync brings here before it has the state saved again. It holds the last content
/// of every sidecar, so saving it for each file would make the first sync of a big folder slow.
const FILES_PER_SAVE: usize = 20;

/// A folder on this device and the cloud folder it is kept the same as.
pub struct SyncFolder<'a> {
    pub storage: &'a dyn CloudStorage,
    /// Its smart previews are the cache: every sync deletes those that are not in the cloud.
    pub folder: &'a Path,
    /// This device's name, for the names of the conflict copies it makes.
    pub device: &'a str,
    /// How many bytes of smart previews to keep on this device.
    pub preview_cache_bytes: u64,
}

/// What a sync did, by file name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// Sidecars that were changed here because they were changed in the cloud, merged ones too.
    pub pulled: Vec<String>,
    /// Sidecars that were changed in the cloud because they were changed here.
    pub pushed: Vec<String>,
    /// The new conflict copies.
    pub conflict_copies: Vec<String>,
    /// Smart previews that were downloaded.
    pub previews: Vec<String>,
    /// Shared LUTs that were downloaded.
    pub luts: Vec<String>,
    pub skipped: Vec<Skipped>,
}

/// A sidecar that a sync left as it was on both sides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub name: String,
    pub reason: SkipReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The file in the cloud is not a sidecar, perhaps because it is still being uploaded.
    DamagedInCloud,
    /// The file on this device is not a sidecar.
    DamagedHere,
    /// Another device kept changing it. The next sync tries again.
    TooManyChanges,
}

#[derive(Debug, Error)]
pub enum SyncError {
    #[error(transparent)]
    Storage(#[from] StorageError),

    #[error(transparent)]
    Sidecar(#[from] SidecarError),

    #[error("could not access {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("the smart preview {0} is not in the cloud folder")]
    UnknownPreview(String),

    #[error("the sync was cancelled")]
    Cancelled,
}

impl SyncFolder<'_> {
    /// Bring the folder and the cloud up to date with each other: sidecars first, then the
    /// LUTs, then smart previews, as far as they fit into the cache.
    ///
    /// Save `state` afterwards, also when this fails or is cancelled: it then holds what was done
    /// until there, and the next sync does the rest. What was done is added to `report`, in the same
    /// way. The app may change sidecars meanwhile, through `rohditor-sidecar`.
    ///
    /// `save` is called with the state in between, for an app that may be stopped at any moment:
    /// after every change to the cloud and every new version of a known sidecar, and now and then
    /// while new files are brought here. If one of the first two were forgotten, the next edit of
    /// the same photo would conflict with it.
    ///
    /// `cancelled` is checked before every file.
    pub fn sync(
        &self,
        state: &mut SyncState,
        report: &mut SyncReport,
        save: &dyn Fn(&SyncState),
        cancelled: &AtomicBool,
    ) -> Result<(), SyncError> {
        let mut run = Run {
            target: self,
            state,
            save,
            unsaved_files: 0,
            cancelled,
            report,
        };
        run.restore_lost_folder()?;
        run.remove_partial_downloads()?;
        if !run.state.lists_luts {
            run.state.cursor = None;
            run.state.lists_luts = true;
        }
        let changes = run.remote_changes()?;
        run.apply_sidecar_changes(&changes.latest)?;
        // Before the downloads, which can take long.
        if run.unsaved_files > 0 {
            run.save_state();
        }
        run.apply_preview_changes(&changes.latest)?;
        run.sort_out_unknown_previews()?;
        run.apply_lut_changes(&changes.latest)?;
        run.remove_unknown_luts()?;
        // Everything the list says is done, or in the state to be done.
        run.state.cursor = Some(changes.cursor);
        run.push_sidecars()?;
        run.download_luts()?;
        run.fill_preview_cache()?;
        run.state.last_success = Some(unix_time());
        Ok(())
    }

    /// The names of the sidecars that were changed or removed on this device since they were last
    /// synced, sorted. They wait for the next sync, for example while the device is offline.
    pub fn pending(&self, state: &SyncState) -> Result<Vec<String>, SyncError> {
        let mut pending = BTreeSet::new();
        let local = local_sidecars(self.folder)?;
        for name in &local {
            let bytes = read_file(&self.folder.join(name))?;
            let synced = state.sidecar_named(name).map(|(_, synced)| &synced.base);
            if bytes.as_ref() != synced {
                pending.insert(name.clone());
            }
        }
        if self.path_of_marker().exists() {
            let removed = (state.sidecars.values())
                .filter(|synced| !local.contains(&synced.name) && is_removable(synced));
            pending.extend(removed.map(|synced| synced.name.clone()));
        }
        Ok(pending.into_iter().collect())
    }

    fn path_of_marker(&self) -> PathBuf {
        self.folder.join(FOLDER_MARKER)
    }
}

/// Whether a missing file was removed by the user: a virtual copy or conflict copy, or a sidecar
/// whose last content they cleared. An edit is never removed, so one that is missing comes back.
fn is_removable(synced: &SyncedSidecar) -> bool {
    FileKind::of(&synced.name) == Some(FileKind::ConflictCopy)
        || is_virtual_copy(&synced.name)
        || is_removed_when_cleared(&synced.base)
}

/// Whether a missing file means that the user cleared the last content of a photo's sidecar.
fn is_cleared(synced: &SyncedSidecar) -> bool {
    FileKind::of(&synced.name) == Some(FileKind::Sidecar)
        && !is_virtual_copy(&synced.name)
        && is_removed_when_cleared(&synced.base)
}

fn is_virtual_copy(name: &str) -> bool {
    parse_copy_sidecar_name(name.as_ref()).is_some()
}

/// One sync in progress.
struct Run<'a> {
    target: &'a SyncFolder<'a>,
    state: &'a mut SyncState,
    save: &'a dyn Fn(&SyncState),
    /// How many files were brought here since the state was last saved.
    unsaved_files: usize,
    cancelled: &'a AtomicBool,
    report: &'a mut SyncReport,
}

/// What changed in the cloud since the last sync.
struct RemoteChanges {
    latest: LatestChanges,
    cursor: Cursor,
}

/// The last change of each file; `None` for one that is gone.
type LatestChanges = BTreeMap<ItemId, Option<RemoteItem>>;

impl Run<'_> {
    /// Bring back the sidecars of a folder that was lost as a whole, before a missing one can be
    /// taken for one that the user removed.
    fn restore_lost_folder(&mut self) -> Result<(), SyncError> {
        let marker = self.target.path_of_marker();
        if marker.exists() {
            return Ok(());
        }
        for synced in self.state.sidecars.values() {
            if replace_sidecar(&self.path(&synced.name), None, Some(&synced.base))? {
                self.report.pulled.push(synced.name.clone());
            }
        }
        // Last, so that an interrupted restore starts again.
        write_transactionally(&marker, b"").map_err(|source| SyncError::Io {
            path: marker,
            source,
        })
    }

    fn remote_changes(&self) -> Result<RemoteChanges, SyncError> {
        self.check_cancelled()?;
        let storage = self.target.storage;
        let (list, full) = match self.state.cursor.as_ref() {
            None => (storage.changes(None)?, true),
            Some(cursor) => match storage.changes(Some(cursor)) {
                Err(StorageError::CursorRejected) => (storage.changes(None)?, true),
                list => (list?, false),
            },
        };
        let mut latest = LatestChanges::new();
        if full {
            // What the whole list does not name is gone.
            let known = (self.state.sidecars.keys())
                .chain(self.state.previews.keys())
                .chain(self.state.luts.keys());
            latest.extend(known.map(|id| (id.clone(), None)));
        }
        for change in list.changes {
            let id = change.id().clone();
            let item = match change {
                // A file that is no longer one of ours is as good as gone.
                Change::Present(item) => Some(item).filter(|i| FileKind::of(&i.name).is_some()),
                Change::Deleted(_) => None,
            };
            latest.insert(id, item);
        }
        Ok(RemoteChanges {
            latest,
            cursor: list.cursor,
        })
    }

    fn check_cancelled(&self) -> Result<(), SyncError> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(SyncError::Cancelled);
        }
        Ok(())
    }

    fn save_state(&mut self) {
        (self.save)(self.state);
        self.unsaved_files = 0;
    }

    /// Note that a file was brought here, and that the state knows it.
    fn file_came(&mut self) {
        self.unsaved_files += 1;
        if self.unsaved_files >= FILES_PER_SAVE {
            self.save_state();
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.target.folder.join(name)
    }
}

/// Now, in seconds since the Unix epoch.
fn unix_time() -> u64 {
    // A clock before 1970 is not worth failing for.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// The names of the sidecars and conflict copies in a folder, which need not exist yet.
fn local_sidecars(folder: &Path) -> Result<BTreeSet<String>, SyncError> {
    let failed = |source| SyncError::Io {
        path: folder.to_owned(),
        source,
    };
    let entries = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        entries => entries.map_err(failed)?,
    };
    let mut names = BTreeSet::new();
    for entry in entries {
        let name = entry.map_err(failed)?.file_name();
        // Every name that came from the cloud is valid Unicode.
        if let Some(name) = name.to_str()
            && FileKind::of(name).is_some_and(FileKind::is_two_way)
        {
            names.insert(name.to_owned());
        }
    }
    Ok(names)
}

/// Delete a file that may be gone already.
fn remove_file(path: &Path) -> Result<(), SyncError> {
    match fs::remove_file(path) {
        Err(source) if source.kind() != io::ErrorKind::NotFound => Err(SyncError::Io {
            path: path.to_owned(),
            source,
        }),
        _ => Ok(()),
    }
}

/// The contents of a file; `None` if it does not exist.
fn read_file(path: &Path) -> Result<Option<Vec<u8>>, SyncError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(SyncError::Io {
            path: path.to_owned(),
            source,
        }),
    }
}
