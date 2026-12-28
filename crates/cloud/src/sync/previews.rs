//! The smart previews, which are only downloaded, into a cache with a size limit.
//!
//! The state knows every smart preview in the cloud. A sync downloads new ones while they fit, and
//! only drops one for another when an update of one that is here needs the room. Opening a photo whose smart preview is not here downloads it in
//! place of the ones that were not used for longest.

use std::fs;
use std::path::PathBuf;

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
        state.preview_uses += 1;
        let last_use = state.preview_uses;
        if let Some(downloaded) = (state.previews.get_mut(&id)).and_then(|p| p.downloaded.as_mut())
        {
            downloaded.last_use = last_use;
        }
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
        let mut downloaded: Vec<_> = (state.previews.iter_mut())
            .filter(|(id, known)| *id != keep && known.downloaded.is_some())
            .map(|(_, known)| known)
            .collect();
        downloaded.sort_by_key(|known| known.downloaded.as_ref().map(|d| d.last_use));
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
}

impl KnownPreview {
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

    /// Update the downloaded smart previews, then download others while they fit.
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
            .map(|(id, known)| (known.downloaded.is_none(), known.path.clone(), id.clone()))
            .collect();
        wanted.sort();
        for (_, name, id) in wanted {
            self.check_cancelled()?;
            let used: u64 = (self.state.previews.iter())
                .filter(|(other, _)| **other != id)
                .map(|(_, known)| known.local_size())
                .sum();
            let Some(known) = self.state.previews.get(&id) else {
                continue;
            };
            let (is_here, size) = (known.downloaded.is_some(), known.size);
            // An update always comes, or the photo would stay out of date.
            if (is_here || used.saturating_add(size) <= limit)
                && self.target.download(self.state, &id)?
            {
                let room = limit.saturating_sub(size);
                self.target.shrink_cache(self.state, room, &id)?;
                self.report.previews.push(name);
                self.file_came();
            }
        }
        Ok(())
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
