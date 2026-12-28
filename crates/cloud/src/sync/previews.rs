//! The smart previews, which are only downloaded, into a cache with a size limit.
//!
//! The state knows every smart preview in the cloud. A sync downloads new ones while they fit, those
//! of the folder that the user looks at first. It only drops one for another when that folder or an
//! update of one that is here needs the room. Opening a photo whose smart preview is not here
//! downloads it. What makes room is what was not used for longest.

use std::cmp::Reverse;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;

use rohditor_sidecar::write_transactionally;

use super::changes::Listed;
use super::{LatestChanges, Run, SyncError, SyncFolder, local, remove_file};
use crate::file_kind::{FileKind, is_partial_download};
use crate::state::{DownloadedPreview, KnownPreview, SyncState};
use crate::storage::{ItemId, StorageError, VersionTag};

impl SyncFolder<'_> {
    /// Where the smart preview at the path `name` in the folder is on this device. It is downloaded
    /// if it is not there. Call it whenever the photo is opened, so that the cache keeps what is
    /// used.
    ///
    /// A downloaded one is returned as it is, also offline and when the cloud has a newer one,
    /// which the next sync brings.
    pub fn fetch_preview(&self, state: &mut SyncState, name: &str) -> Result<PathBuf, SyncError> {
        let path = self.folder.join(name);
        let known = state.previews.iter().find(|(_, known)| known.path == name);
        let (id, known) = known.ok_or_else(|| SyncError::UnknownPreview(name.to_owned()))?;
        let (id, size) = (id.clone(), known.size);
        let is_here = known.downloaded.is_some() && path.exists();
        if !is_here {
            if !self.download(state, &id)? {
                return Err(SyncError::UnknownPreview(name.to_owned()));
            }
            // Only now, so that a failed download costs nothing.
            self.shrink_cache(state, self.preview_cache_bytes.saturating_sub(size), &id)?;
        }
        state.note_use(&id);
        Ok(path)
    }

    /// Download a smart preview over the one that may be here. Returns whether it still exists.
    fn download(&self, state: &mut SyncState, id: &ItemId) -> Result<bool, SyncError> {
        let Some(known) = state.previews.get_mut(id) else {
            return Ok(false);
        };
        let file = match self.storage.read(id) {
            // The next list of changes says so too, and then the file here goes.
            Err(StorageError::NotFound) => return Ok(false),
            file => file?,
        };
        let path = self.folder.join(&known.path);
        write_transactionally(&path, &file.contents)
            .map_err(|source| SyncError::Io { path, source })?;
        known.downloaded = Some(DownloadedPreview {
            version: file.version,
            size: file.contents.len() as u64,
            last_use: (known.downloaded.as_ref()).map_or(0, |downloaded| downloaded.last_use),
        });
        Ok(true)
    }

    /// Delete the smart previews that were not used for longest until the others have at most
    /// `limit` bytes. `keep` is neither counted nor deleted.
    fn shrink_cache(
        &self,
        state: &mut SyncState,
        limit: u64,
        keep: &ItemId,
    ) -> Result<(), SyncError> {
        let open_folder = self.open_folder();
        let mut downloaded: Vec<_> = (state.previews.iter_mut())
            .filter(|(id, known)| *id != keep && known.downloaded.is_some())
            .map(|(_, known)| known)
            .collect();
        downloaded.sort_by_key(|known| {
            let last_use = known.downloaded.as_ref().map(|d| d.last_use);
            // Those on the screen go last.
            (known.is_in(open_folder.as_deref()), last_use)
        });
        let mut total: u64 = downloaded.iter().map(|known| known.local_size()).sum();
        for known in downloaded {
            if total <= limit {
                break;
            }
            total -= known.local_size();
            remove_file(&self.folder.join(&known.path))?;
            known.downloaded = None;
        }
        Ok(())
    }

    fn open_folder(&self) -> Option<String> {
        let open_folder = self.open_folder.lock();
        open_folder.unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl KnownPreview {
    /// Whether it is directly in `folder`.
    fn is_in(&self, folder: Option<&str>) -> bool {
        folder == Some(local::folder_of(&self.path))
    }

    /// Whether it is in a folder below `folder`.
    fn is_below(&self, folder: Option<&str>) -> bool {
        folder.is_some_and(|folder| folder.is_empty() || Path::new(&self.path).starts_with(folder))
    }

    fn local_size(&self) -> u64 {
        self.downloaded.as_ref().map_or(0, |d| d.size)
    }
}

impl Run<'_> {
    /// Delete what downloads left behind when the app was stopped in the middle of them. Only a sync
    /// or [`SyncFolder::fetch_preview`] writes such files, and both hold the state, so none is in use.
    pub(super) fn remove_partial_downloads(&self) -> Result<(), SyncError> {
        for (_, entry) in local::files(self.target.folder)? {
            if entry.file_name().to_str().is_some_and(is_partial_download) {
                remove_file(&entry.path())?;
            }
        }
        Ok(())
    }

    /// Note which smart previews are in the cloud, move those here that were moved there, and
    /// remove those that no longer are.
    pub(super) fn apply_preview_changes(
        &mut self,
        changes: &LatestChanges,
    ) -> Result<(), SyncError> {
        let preview = |item: &Option<Listed>| {
            (item.clone())
                .filter(|item| FileKind::of_path(&item.path) == Some(FileKind::SmartPreview))
        };
        // Deletions first, because a new file may have the path of a deleted one.
        for (id, _) in changes.iter().filter(|(_, item)| preview(item).is_none()) {
            if let Some(known) = self.state.previews.get(id) {
                remove_file(&self.path(&known.path))?;
                self.state.previews.remove(id);
            }
        }
        for item in changes.values().filter_map(preview) {
            let known = self.state.previews.get(&item.id).cloned();
            let mut downloaded = known.as_ref().and_then(|known| known.downloaded.clone());
            if let Some(known) = known.filter(|known| known.path != item.path)
                && !self.move_preview(&known.path, &item.path)?
            {
                // The download can be repeated.
                remove_file(&self.path(&known.path))?;
                downloaded = None;
            }
            let known = KnownPreview {
                path: item.path,
                folder: item.folder,
                version: item.version,
                size: item.size,
                downloaded,
            };
            self.state.previews.insert(item.id, known);
        }
        Ok(())
    }

    /// Move a downloaded smart preview, so that a renamed folder is not downloaded again. Returns
    /// whether it is at its new path: not when it is gone or another file is there.
    fn move_preview(&self, from: &str, to: &str) -> Result<bool, SyncError> {
        let (from, to) = (self.path(from), self.path(to));
        if to.exists() || !from.exists() {
            return Ok(false);
        }
        let folder = to.parent().unwrap_or(self.target.folder);
        fs::create_dir_all(folder)
            .and_then(|()| fs::rename(&from, &to))
            .map_err(|source| SyncError::Io { path: to, source })?;
        Ok(true)
    }

    /// Download the new smart previews of the open folder, then those below it, then the others, each
    /// time after the updates of those that are here. New ones only come while they fit, but in the
    /// open folder also in place of those of other folders.
    pub(super) fn fill_preview_cache(&mut self) -> Result<(), SyncError> {
        let limit = self.target.preview_cache_bytes;
        for known in self.state.previews.values_mut() {
            if !self.target.folder.join(&known.path).exists() {
                known.downloaded = None;
            }
        }
        // The limit may have been lowered since.
        self.target
            .shrink_cache(self.state, limit, &ItemId(String::new()))?;

        let mut wanted: Vec<_> = (self.state.previews.iter())
            .filter(|(_, known)| {
                (known.downloaded.as_ref()).is_none_or(|d| d.version != known.version)
            })
            .map(|(id, _)| id.clone())
            .collect();
        let mut open_folder = self.target.open_folder();
        self.sort_wanted(&mut wanted, open_folder.as_deref());
        while let Some(id) = wanted.pop() {
            self.check_cancelled()?;
            let Some(known) = self.state.previews.get(&id) else {
                continue;
            };
            let (is_here, size) = (known.downloaded.is_some(), known.size);
            let is_open = known.is_in(open_folder.as_deref());
            let name = known.path.clone();
            // In the open folder, only its other smart previews keep their room.
            let used: u64 = (self.state.previews.iter())
                .filter(|(other, _)| **other != id)
                .filter(|(_, known)| !is_open || known.is_in(open_folder.as_deref()))
                .map(|(_, known)| known.local_size())
                .sum();
            // An update always comes, or the photo would stay out of date.
            if (is_here || used.saturating_add(size) <= limit)
                && self.target.download(self.state, &id)?
            {
                if is_open {
                    self.state.note_use(&id);
                }
                let room = limit.saturating_sub(size);
                self.target.shrink_cache(self.state, room, &id)?;
                self.report.previews.push(name);
                self.file_came();
            }
            // The user can go to another folder meanwhile.
            let now_open = self.target.open_folder();
            if now_open != open_folder {
                open_folder = now_open;
                self.sort_wanted(&mut wanted, open_folder.as_deref());
            }
        }
        Ok(())
    }

    /// Sort smart previews so that the one to download first is the last.
    fn sort_wanted(&self, wanted: &mut [ItemId], open_folder: Option<&str>) {
        wanted.sort_by_cached_key(|id| {
            let order = self.state.previews.get(id).map(|known| {
                (
                    !known.is_in(open_folder),
                    !known.is_below(open_folder),
                    known.downloaded.is_none(),
                    known.path.clone(),
                )
            });
            Reverse(order)
        });
    }

    /// Take account of the smart previews here that the state does not know as downloaded. They are
    /// left when it was lost, or when the app was stopped before it saved the state. One that is
    /// still in the cloud can be opened until its update has come; the others are deleted.
    pub(super) fn sort_out_unknown_previews(&mut self) -> Result<(), SyncError> {
        for (path, entry) in local::files(self.target.folder)? {
            if FileKind::of_path(&path) != Some(FileKind::SmartPreview) {
                continue;
            }
            let mut previews = self.state.previews.values_mut();
            match previews.find(|known| known.path == path) {
                None => remove_file(&entry.path())?,
                Some(known) if known.downloaded.is_none() => {
                    let metadata = entry.metadata().map_err(|source| SyncError::Io {
                        path: entry.path(),
                        source,
                    })?;
                    known.downloaded = Some(DownloadedPreview {
                        // No version in the cloud, so the file counts as out of date.
                        version: VersionTag(String::new()),
                        size: metadata.len(),
                        last_use: 0,
                    });
                }
                Some(_) => {}
            }
        }
        Ok(())
    }
}
