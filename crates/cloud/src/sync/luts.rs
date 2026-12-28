//! The **Shared LUTs**, which are only downloaded.
//!
//! They are not part of the cache of smart previews: there are few, they are small, and without its
//! LUT a photo looks wrong even when its smart preview is here.

use rohditor_sidecar::write_transactionally;

use super::changes::Listed;
use super::{LatestChanges, Run, SyncError, local, remove_file};
use crate::file_kind::FileKind;
use crate::state::KnownLut;
use crate::storage::StorageError;

impl Run<'_> {
    /// Note which LUTs are in the cloud, and remove those here that no longer are.
    pub(super) fn apply_lut_changes(&mut self, changes: &LatestChanges) -> Result<(), SyncError> {
        let lut = |item: &Option<Listed>| {
            (item.clone()).filter(|item| FileKind::of_path(&item.path) == Some(FileKind::SharedLut))
        };
        // Deletions first, because a new file may have the path of a deleted one.
        for (id, _) in changes.iter().filter(|(_, item)| lut(item).is_none()) {
            if let Some(known) = self.state.luts.get(id) {
                remove_file(&self.path(&known.path))?;
                self.state.luts.remove(id);
            }
        }
        for item in changes.values().filter_map(lut) {
            // Under another path it is downloaded again; the file here goes as an unknown one.
            let known = (self.state.luts.get(&item.id)).filter(|known| known.path == item.path);
            let known = KnownLut {
                downloaded: known.and_then(|known| known.downloaded.clone()),
                path: item.path,
                folder: item.folder,
                version: item.version,
            };
            self.state.luts.insert(item.id, known);
        }
        Ok(())
    }

    /// Delete the LUTs here that are not in the cloud, which a lost state or a moved folder leaves
    /// behind.
    pub(super) fn remove_unknown_luts(&self) -> Result<(), SyncError> {
        for (path, entry) in local::files(self.target.folder)? {
            if FileKind::of_path(&path) == Some(FileKind::SharedLut)
                && !self.state.luts.values().any(|known| known.path == path)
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
                    || !folder.join(&known.path).exists()
            })
            .map(|(id, known)| (id.clone(), known.path.clone()))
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
