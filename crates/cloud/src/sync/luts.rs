//! The **Shared LUTs**, which are only downloaded.
//!
//! They are not part of the cache of smart previews: there are few, they are small, and without its
//! LUT a photo looks wrong even when its smart preview is here.

use std::fs;

use rohditor_sidecar::write_transactionally;

use super::{LatestChanges, Run, SyncError, remove_file};
use crate::file_kind::FileKind;
use crate::state::KnownLut;
use crate::storage::{RemoteItem, StorageError};

impl Run<'_> {
    /// Note which LUTs are in the cloud, and remove those here that no longer are.
    pub(super) fn apply_lut_changes(&mut self, changes: &LatestChanges) -> Result<(), SyncError> {
        let lut = |item: &Option<RemoteItem>| {
            (item.clone()).filter(|item| FileKind::of(&item.name) == Some(FileKind::SharedLut))
        };
        // Deletions first, because a new file may have the name of a deleted one.
        for (id, _) in changes.iter().filter(|(_, item)| lut(item).is_none()) {
            if let Some(known) = self.state.luts.get(id) {
                remove_file(&self.path(&known.name))?;
                self.state.luts.remove(id);
            }
        }
        for item in changes.values().filter_map(lut) {
            // Under another name it is another LUT; the file here goes as an unknown one.
            let known = (self.state.luts.get(&item.id)).filter(|known| known.name == item.name);
            let known = KnownLut {
                downloaded: known.and_then(|known| known.downloaded.clone()),
                name: item.name,
                version: item.version,
            };
            self.state.luts.insert(item.id, known);
        }
        Ok(())
    }

    /// Delete the LUTs here that are not in the cloud, which a lost state leaves behind.
    pub(super) fn remove_unknown_luts(&self) -> Result<(), SyncError> {
        let folder = self.target.folder;
        let failed = |source| SyncError::Io {
            path: folder.to_owned(),
            source,
        };
        for entry in fs::read_dir(folder).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if FileKind::of(name) == Some(FileKind::SharedLut)
                && !self.state.luts.values().any(|known| known.name == name)
            {
                remove_file(&entry.path())?;
            }
        }
        Ok(())
    }

    /// Download the LUTs that are new or changed, or were deleted here.
    pub(super) fn download_luts(&mut self) -> Result<(), SyncError> {
        let folder = self.target.folder;
        let wanted: Vec<_> = (self.state.luts.iter())
            .filter(|(_, known)| {
                known.downloaded.as_ref() != Some(&known.version)
                    || !folder.join(&known.name).exists()
            })
            .map(|(id, known)| (id.clone(), known.name.clone()))
            .collect();
        for (id, name) in wanted {
            self.check_cancelled()?;
            let file = match self.target.storage.read(&id) {
                // The next list of changes says so too.
                Err(StorageError::NotFound) => continue,
                file => file?,
            };
            let path = self.path(&name);
            write_transactionally(&path, &file.contents)
                .map_err(|source| SyncError::Io { path, source })?;
            if let Some(known) = self.state.luts.get_mut(&id) {
                known.downloaded = Some(file.version);
            }
            self.report.luts.push(name);
            self.file_came();
        }
        Ok(())
    }
}
