//! The sidecars and conflict copies, which go both ways.
//!
//! A sidecar counts as changed on this device when it differs from the base in the state, and as
//! changed in the cloud when its version does. A pull brings the cloud's version here, merged with
//! a change made here, and makes it the new base; what then still differs is pushed.

use rohditor_sidecar::{
    EMPTY_SIDECAR, MergedSidecar, conflict_copy_path, is_sidecar, merge_sidecars,
    parse_conflict_copy_name, replace_sidecar,
};

use super::changes::Listed;
use super::fetch::{PARALLEL_READS, read_all};
use super::local::{folder_of, join, name_of};
use super::{
    LatestChanges, Run, SkipReason, Skipped, SyncError, is_cleared, is_removable, local_sidecars,
    read_file,
};
use crate::file_kind::FileKind;
use crate::state::SyncedSidecar;
use crate::storage::{ItemId, RemoteFile, StorageError, VersionTag};

/// How often to push one sidecar while other devices keep changing it.
const MAX_ATTEMPTS: usize = 5;

/// How many sidecars are read before they are applied: whole rounds of parallel reads, and few
/// enough that a sync that is stopped early has done some.
const BATCH: usize = 3 * PARALLEL_READS;

/// How pulling one sidecar ended.
enum Pulled {
    Done,
    /// The file in the cloud is not a sidecar, so nothing was changed.
    Damaged,
}

impl Run<'_> {
    /// Apply what changed in the cloud to the folder and the state.
    pub(super) fn apply_sidecar_changes(
        &mut self,
        changes: &LatestChanges,
    ) -> Result<(), SyncError> {
        let two_way =
            |item: &Listed| FileKind::of_path(&item.path).is_some_and(FileKind::is_two_way);
        let present: Vec<&Listed> = (changes.values().flatten())
            .filter(|item| two_way(item))
            .collect();
        // Deletions come before renames, which may reuse a name that a deletion frees.
        self.adopt_replaced(changes, &present);
        let is_gone = |item: &Option<Listed>| !item.as_ref().is_some_and(two_way);
        for (id, _) in changes.iter().filter(|(_, item)| is_gone(item)) {
            self.check_cancelled()?;
            self.remove_deleted(id)?;
        }
        self.rename_sidecars(&present)?;
        self.carry_new_sidecars(changes)?;
        self.pull_all(&present)
    }

    /// Pull what is new or changed, a batch at a time, so that a sync that is stopped early has
    /// still done some.
    fn pull_all(&mut self, present: &[&Listed]) -> Result<(), SyncError> {
        let changed: Vec<&Listed> = (present.iter().copied())
            // The change may be our own push.
            .filter(|item| {
                let synced = self.state.sidecars.get(&item.id);
                synced.is_none_or(|synced| synced.version != item.version)
            })
            .collect();
        for batch in changed.chunks(BATCH) {
            self.check_cancelled()?;
            let ids: Vec<&ItemId> = batch.iter().map(|item| &item.id).collect();
            let files = read_all(self.target.storage, &ids, self.cancelled);
            let mut failure = None;
            for (item, file) in batch.iter().zip(files) {
                self.check_cancelled()?;
                match file {
                    // Those that came are kept, and then the sync fails.
                    Some(Err(error)) if !matches!(error, StorageError::NotFound) => {
                        failure.get_or_insert(error);
                    }
                    Some(file) => {
                        if let Pulled::Damaged = self.apply_pulled(&item.id, &item.path, file)? {
                            self.skip(&item.path, SkipReason::DamagedInCloud);
                        }
                    }
                    None => {}
                }
            }
            if let Some(error) = failure {
                return Err(error.into());
            }
        }
        Ok(())
    }

    /// Push what changed on this device.
    pub(super) fn push_sidecars(&mut self) -> Result<(), SyncError> {
        let mut names = local_sidecars(self.target.folder)?;
        names.extend(
            self.state
                .sidecars
                .values()
                .map(|synced| synced.path.clone()),
        );
        let first_new = self.report.conflict_copies.len();
        for name in &names {
            self.check_cancelled()?;
            self.push(name)?;
        }
        // Those that a lost race has just made.
        let new = self.report.conflict_copies[first_new..].to_vec();
        for name in &new {
            self.push(name)?;
        }
        Ok(())
    }

    /// Move the local files of the sidecars that were renamed or moved in the cloud.
    fn rename_sidecars(&mut self, present: &[&Listed]) -> Result<(), SyncError> {
        let mut unplaced = Vec::new();
        for item in present {
            let Some(synced) = self.state.sidecars.get_mut(&item.id) else {
                continue;
            };
            synced.folder.clone_from(&item.folder);
            if synced.path == item.path {
                continue;
            }
            let (old_path, base) = (synced.path.clone(), synced.base.clone());
            let old_path = self.path(&old_path);
            if let Some(local) = read_file(&old_path)? {
                if !replace_sidecar(&self.path(&item.path), None, Some(&local))? {
                    // The new path is taken, perhaps by a file that is about to be renamed too.
                    if local != base {
                        self.keep_conflict_copy(&item.path, &local)?;
                    }
                    unplaced.push((&item.path, base));
                }
                // If the app has just changed the old file, it stays and is pushed as a new one.
                replace_sidecar(&old_path, Some(&local), None)?;
            }
            if let Some(synced) = self.state.sidecars.get_mut(&item.id) {
                synced.path.clone_from(&item.path);
            }
        }
        for (name, contents) in unplaced {
            let path = self.path(name);
            loop {
                // What still has the name is a sidecar that the cloud does not know.
                let occupant = read_file(&path)?;
                if let Some(occupant) = &occupant {
                    self.keep_conflict_copy(name, occupant)?;
                }
                if replace_sidecar(&path, occupant.as_deref(), Some(&contents))? {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Some programs save a file by writing a new one in place of the old, which gives it a new id.
    /// It is still the same sidecar, with the same base.
    fn adopt_replaced(&mut self, changes: &LatestChanges, present: &[&Listed]) {
        for item in present {
            if self.state.sidecars.contains_key(&item.id) {
                continue;
            }
            let replaced = self.state.sidecar_at(&item.path).map(|(id, _)| id.clone());
            if let Some(old_id) = replaced
                && changes.get(&old_id).is_some_and(Option::is_none)
                && let Some(synced) = self.state.sidecars.remove(&old_id)
            {
                self.state.sidecars.insert(item.id.clone(), synced);
            }
        }
    }

    /// Remove a sidecar that was deleted in the cloud. One that was changed here stays, without what
    /// was cleared there, and is pushed as a new file.
    fn remove_deleted(&mut self, id: &ItemId) -> Result<(), SyncError> {
        let Some(synced) = self.state.sidecars.get(id) else {
            return Ok(());
        };
        let path = self.path(&synced.path);
        // Again if the app writes the file at the same moment.
        while let Some(local) = read_file(&path)? {
            let result = if local == synced.base {
                None
            } else if is_cleared(synced) && is_sidecar(&local) {
                Some(merge(&synced.path, Some(&synced.base), &local, EMPTY_SIDECAR).bytes)
            } else {
                Some(local.clone())
            };
            if result.as_ref() == Some(&local) {
                break;
            }
            if replace_sidecar(&path, Some(&local), result.as_deref())? {
                self.report.pulled.push(synced.path.clone());
                break;
            }
        }
        self.state.sidecars.remove(id);
        Ok(())
    }

    /// Bring the cloud's version of a sidecar here, merged with what changed here since the base.
    fn pull(&mut self, id: &ItemId, name: &str) -> Result<Pulled, SyncError> {
        let remote = self.target.storage.read(id);
        self.apply_pulled(id, name, remote)
    }

    /// Like [`Self::pull`], with the file as it was read.
    fn apply_pulled(
        &mut self,
        id: &ItemId,
        name: &str,
        remote: Result<RemoteFile, StorageError>,
    ) -> Result<Pulled, SyncError> {
        let remote = match remote {
            Err(StorageError::NotFound) => {
                self.remove_deleted(id)?;
                return Ok(Pulled::Done);
            }
            remote => remote?,
        };
        if !is_acceptable(name, &remote.contents) {
            return Ok(Pulled::Damaged);
        }
        if let Some(synced) = self.state.sidecars.get_mut(id)
            && synced.base == remote.contents
        {
            // Only the version is new, so what was changed here still stands, also a removal.
            synced.version = remote.version;
            synced.folder = remote.parent;
            return Ok(Pulled::Done);
        }
        let path = self.path(name);
        // Again if the app writes the file at the same moment.
        loop {
            let local = read_file(&path)?;
            let synced = self.state.sidecars.get(id);
            let base = synced.map(|synced| &synced.base);
            let result = match &local {
                // Clearing everything is a change like any other. What it lost to is no edit to
                // keep a conflict copy of.
                None if synced.is_some_and(is_cleared) => MergedSidecar {
                    losing: None,
                    ..merge(
                        name,
                        base.map(Vec::as_slice),
                        EMPTY_SIDECAR,
                        &remote.contents,
                    )
                },
                Some(local) if Some(local) != base => {
                    merge(name, base.map(Vec::as_slice), local, &remote.contents)
                }
                _ => MergedSidecar {
                    bytes: remote.contents.clone(),
                    losing: None,
                },
            };
            // First, so that the losing version is never only in memory.
            if let Some(losing) = &result.losing {
                self.keep_conflict_copy(name, losing)?;
            }
            if local.as_ref() == Some(&result.bytes) {
                break;
            }
            if replace_sidecar(&path, local.as_deref(), Some(&result.bytes))? {
                self.report.pulled.push(name.to_owned());
                break;
            }
        }
        let known = self.state.sidecars.insert(
            id.clone(),
            SyncedSidecar {
                path: name.to_owned(),
                folder: remote.parent,
                version: remote.version,
                base: remote.contents,
            },
        );
        if known.is_some() {
            self.save_state();
        } else {
            self.file_came();
        }
        Ok(Pulled::Done)
    }

    /// Write a sidecar to the cloud if it was changed here. When another device was faster, its
    /// version is pulled and merged first.
    fn push(&mut self, name: &str) -> Result<(), SyncError> {
        for _ in 0..MAX_ATTEMPTS {
            let Some(lost_to) = self.try_push(name)? else {
                return Ok(());
            };
            if let Pulled::Damaged = self.pull(&lost_to, name)? {
                self.skip(name, SkipReason::DamagedInCloud);
                return Ok(());
            }
        }
        self.skip(name, SkipReason::TooManyChanges);
        Ok(())
    }

    /// Push once. Returns the file in the cloud that has to be pulled first, if there is one.
    fn try_push(&mut self, name: &str) -> Result<Option<ItemId>, SyncError> {
        let storage = self.target.storage;
        let path = self.path(name);
        let known = self.state.sidecar_at(name);
        let known = known.map(|(id, synced)| (id.clone(), synced.clone()));
        let Some(local) = read_file(&path)? else {
            let Some((id, synced)) = known else {
                return Ok(None);
            };
            if !is_removable(&synced) {
                if replace_sidecar(&path, None, Some(&synced.base))? {
                    self.report.pulled.push(name.to_owned());
                }
                return Ok(None);
            }
            match storage.delete(&id, &synced.version) {
                Err(StorageError::PreconditionFailed) => return Ok(Some(id)),
                Ok(()) | Err(StorageError::NotFound) => {}
                Err(error) => return Err(error.into()),
            }
            self.state.sidecars.remove(&id);
            self.save_state();
            self.report.pushed.push(name.to_owned());
            return Ok(None);
        };
        if known
            .as_ref()
            .is_some_and(|(_, synced)| synced.base == local)
        {
            return Ok(None);
        }
        if !is_acceptable(name, &local) {
            self.skip(name, SkipReason::DamagedHere);
            return Ok(None);
        }

        if let Some((id, synced)) = known {
            match storage.replace(&id, &synced.version, &local) {
                Ok(version) => {
                    self.pushed(id, name, synced.folder, version, local);
                    return Ok(None);
                }
                Err(StorageError::PreconditionFailed) => return Ok(Some(id)),
                // Deleted there, but edited here: the edit stays, as a new file.
                Err(StorageError::NotFound) => {
                    self.remove_deleted(&id)?;
                    return self.try_push(name);
                }
                Err(error) => return Err(error.into()),
            }
        }
        match storage.create(name, &local) {
            Ok(item) => {
                self.pushed(item.id, name, item.parent, item.version, local);
                Ok(None)
            }
            Err(StorageError::NameTaken { id }) => Ok(Some(id)),
            Err(error) => Err(error.into()),
        }
    }

    fn pushed(
        &mut self,
        id: ItemId,
        path: &str,
        folder: Option<ItemId>,
        version: VersionTag,
        base: Vec<u8>,
    ) {
        self.report.pushed.push(path.to_owned());
        let synced = SyncedSidecar {
            path: path.to_owned(),
            folder,
            version,
            base,
        };
        self.state.sidecars.insert(id, synced);
        self.save_state();
    }

    /// Keep the losing version of the file at `path` beside it, before the winner is written there.
    /// The next push sends it to the cloud too.
    pub(super) fn keep_conflict_copy(
        &mut self,
        path: &str,
        losing: &[u8],
    ) -> Result<(), SyncError> {
        // A conflict copy that clashes with another device's is one more copy of the same photo.
        let name = name_of(path);
        let sidecar = parse_conflict_copy_name(name).unwrap_or_else(|| name.to_owned());
        let folder = folder_of(path);
        let (sidecar, replaced) = (self.path(folder).join(sidecar), self.path(path));
        let paths = (1..).map_while(|n| conflict_copy_path(&sidecar, self.target.device, n));
        for path in paths.filter(|path| *path != replaced) {
            // An interrupted sync may have kept it already.
            if read_file(&path)?.as_deref() == Some(losing) {
                break;
            }
            if replace_sidecar(&path, None, Some(losing))? {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.report.conflict_copies.push(join(folder, &name));
                break;
            }
        }
        Ok(())
    }

    fn skip(&mut self, name: &str, reason: SkipReason) {
        let name = name.to_owned();
        let skipped = Skipped { name, reason };
        if !self.report.skipped.contains(&skipped) {
            self.report.skipped.push(skipped);
        }
    }
}

/// Whether a file may go to the other side. A damaged sidecar may not, but a conflict copy may be
/// one: it is only kept, never merged.
fn is_acceptable(path: &str, contents: &[u8]) -> bool {
    FileKind::of_path(path) == Some(FileKind::ConflictCopy) || is_sidecar(contents)
}

fn merge(path: &str, base: Option<&[u8]>, local: &[u8], remote: &[u8]) -> MergedSidecar {
    if FileKind::of_path(path) == Some(FileKind::ConflictCopy) {
        // Two devices with the same name each made one.
        return MergedSidecar {
            bytes: remote.to_vec(),
            losing: (local != remote).then(|| local.to_vec()),
        };
    }
    merge_sidecars(base, local, remote)
}
