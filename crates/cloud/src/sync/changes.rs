//! What changed in the cloud since the last sync, by the paths of the files.

use std::collections::BTreeMap;

use super::local::{join, name_of};
use super::{FolderTree, Run, SyncError};
use crate::file_kind::FileKind;
use crate::state::SyncState;
use crate::storage::{Change, ChangeList, Cursor, ItemId, StorageError, VersionTag};

/// A file in the cloud folder.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Listed {
    pub(super) id: ItemId,
    /// Its path in the folder.
    pub(super) path: String,
    pub(super) folder: Option<ItemId>,
    pub(super) version: VersionTag,
    /// In bytes. Only known for sure of smart previews.
    pub(super) size: u64,
}

/// The last change of each file; `None` for one that is gone.
pub(super) type LatestChanges = BTreeMap<ItemId, Option<Listed>>;

pub(super) struct RemoteChanges {
    pub(super) latest: LatestChanges,
    /// The subfolders after these changes.
    pub(super) folders: FolderTree,
    pub(super) cursor: Cursor,
}

impl Run<'_> {
    pub(super) fn remote_changes(&self) -> Result<RemoteChanges, SyncError> {
        self.check_cancelled()?;
        let storage = self.target.storage;
        let (mut list, mut full) = match self.state.cursor.as_ref() {
            None => (storage.changes(None)?, true),
            Some(cursor) => match storage.changes(Some(cursor)) {
                Err(StorageError::CursorRejected) => (storage.changes(None)?, true),
                list => (list?, false),
            },
        };
        if !full && names_unknown_folder(&self.state.folders, &list) {
            (list, full) = (storage.changes(None)?, true);
        }
        Ok(resolve(self.state, list, full))
    }
}

/// Whether a list of changes names a folder that the state does not know. It may be new, or it may
/// have been moved here or away with files that the list leaves out, so only the whole list tells.
fn names_unknown_folder(folders: &FolderTree, list: &ChangeList) -> bool {
    list.changes.iter().any(|change| match change {
        Change::Folder(folder) => {
            !folders.knows(Some(&folder.id)) || !folders.knows(folder.parent.as_ref())
        }
        Change::File(item) => {
            FileKind::of(&item.name).is_some() && !folders.knows(item.parent.as_ref())
        }
        Change::Deleted(_) => false,
    })
}

/// Turn a list of changes into changes of files by their paths. `full` says that it is the whole
/// folder and not what changed since the cursor of `state`.
fn resolve(state: &SyncState, list: ChangeList, full: bool) -> RemoteChanges {
    let mut folders = if full {
        FolderTree::default()
    } else {
        state.folders.clone()
    };
    for change in &list.changes {
        match change {
            Change::Folder(folder) => folders.insert(folder.clone()),
            Change::Deleted(id) => folders.remove(id),
            Change::File(_) => {}
        }
    }

    let mut latest = LatestChanges::new();
    for known in known_files(state) {
        if full {
            // What the whole list does not name is gone.
            latest.insert(known.id, None);
            continue;
        }
        // A file that is not listed still moves with its folder. This compares with where it is
        // now, so that an interrupted sync can be repeated.
        match folders.path(known.folder.as_ref()) {
            Some(folder) => {
                let path = join(&folder, name_of(&known.path));
                if path != known.path {
                    latest.insert(known.id.clone(), Some(Listed { path, ..known }));
                }
            }
            None if state.folders.path(known.folder.as_ref()).is_some() => {
                latest.insert(known.id, None);
            }
            // In a folder that this device has just created, which the list does not know yet.
            None => {}
        }
    }

    for change in list.changes {
        let (id, listed) = match change {
            // A file that is no longer one of ours is as good as gone.
            Change::File(item) => {
                let folder = folders
                    .path(item.parent.as_ref())
                    .filter(|_| FileKind::of(&item.name).is_some());
                let listed = folder.map(|folder| Listed {
                    id: item.id.clone(),
                    path: join(&folder, &item.name),
                    folder: item.parent,
                    version: item.version,
                    size: item.size,
                });
                (item.id, listed)
            }
            Change::Deleted(id) => (id, None),
            Change::Folder(_) => continue,
        };
        latest.insert(id, listed);
    }
    RemoteChanges {
        latest,
        folders,
        cursor: list.cursor,
    }
}

/// The files that the state knows to be in the cloud, as it knows them.
fn known_files(state: &SyncState) -> impl Iterator<Item = Listed> + '_ {
    let listed =
        |id: &ItemId, path: &str, folder: &Option<ItemId>, version: &VersionTag, size| Listed {
            id: id.clone(),
            path: path.to_owned(),
            folder: folder.clone(),
            version: version.clone(),
            size,
        };
    let sidecars = (state.sidecars.iter())
        .map(move |(id, known)| listed(id, &known.path, &known.folder, &known.version, 0));
    let previews = (state.previews.iter())
        .map(move |(id, known)| listed(id, &known.path, &known.folder, &known.version, known.size));
    let luts = (state.luts.iter())
        .map(move |(id, known)| listed(id, &known.path, &known.folder, &known.version, 0));
    sidecars.chain(previews).chain(luts)
}
