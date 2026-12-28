//! Taking along what is only on this device when a photo is renamed or moved in the cloud.

use std::path::PathBuf;

use rohditor_sidecar::{
    SIDECAR_SUFFIX, parse_conflict_copy_name, parse_copy_sidecar_name, replace_sidecar,
};

use super::local::{self, folder_of, join, name_of};
use super::{LatestChanges, Run, SyncError, read_file};
use crate::file_kind::{FileKind, SMART_PREVIEW_SUFFIX};

impl Run<'_> {
    /// Move the sidecars that the cloud never had along with their photo, such as the first edit
    /// of a photo, made offline. Without this, it would be pushed to where the photo was. The
    /// smart preview tells where a photo went: the phone only edits photos that have one.
    ///
    /// The sidecars that the cloud has move by themselves, before this.
    pub(super) fn carry_new_sidecars(&mut self, changes: &LatestChanges) -> Result<(), SyncError> {
        let moved: Vec<(String, String)> = (changes.iter())
            .filter_map(|(id, item)| {
                let old = &self.state.previews.get(id)?.path;
                let new = &item.as_ref()?.path;
                (old != new).then(|| (old.clone(), new.clone()))
            })
            .collect();
        if moved.is_empty() {
            return Ok(());
        }
        let sidecars: Vec<String> = (local::files(self.target.folder)?.into_iter())
            .map(|(path, _)| path)
            .filter(|path| FileKind::of_path(path).is_some_and(FileKind::is_two_way))
            .filter(|path| self.state.sidecar_at(path).is_none())
            .collect();
        for (old, new) in &moved {
            let (old_photo, new_photo) = (photo_of_preview(old), photo_of_preview(new));
            for path in &sidecars {
                if folder_of(path) != folder_of(old) || photo_of(name_of(path)) != old_photo {
                    continue;
                }
                // What follows the RAW's name, such as `.copy-2.rohdit`.
                let rest = &name_of(path)[old_photo.len()..];
                let target = join(folder_of(new), &format!("{new_photo}{rest}"));
                self.move_sidecar(&self.path(path), &target)?;
            }
        }
        Ok(())
    }

    fn move_sidecar(&mut self, from: &std::path::Path, to: &str) -> Result<(), SyncError> {
        let Some(contents) = read_file(from)? else {
            return Ok(());
        };
        let target: PathBuf = self.path(to);
        if !replace_sidecar(&target, None, Some(&contents))?
            && read_file(&target)?.as_ref() != Some(&contents)
        {
            self.keep_conflict_copy(to, &contents)?;
        }
        // If the app has just changed it, it stays and is pushed from where it is.
        replace_sidecar(from, Some(&contents), None)?;
        Ok(())
    }
}

/// The name of the RAW file of the smart preview at `path`.
fn photo_of_preview(path: &str) -> &str {
    let name = name_of(path);
    name.strip_suffix(SMART_PREVIEW_SUFFIX).unwrap_or(name)
}

/// The name of the RAW file that the sidecar or conflict copy called `name` belongs to.
fn photo_of(name: &str) -> String {
    let sidecar = parse_conflict_copy_name(name).unwrap_or_else(|| name.to_owned());
    match parse_copy_sidecar_name(sidecar.as_ref()) {
        Some((photo, _)) => photo,
        None => sidecar
            .strip_suffix(SIDECAR_SUFFIX)
            .unwrap_or(&sidecar)
            .to_owned(),
    }
}
