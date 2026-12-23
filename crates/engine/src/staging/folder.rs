//! Local-folder bundle staging.

#[cfg(unix)]
mod unix;

use std::path::Path;

use super::{BundleLayout, Limits, StagedBundle};
#[cfg(not(unix))]
use super::{
    EntryKind, add_declared, add_entry, copy_bounded, create_scratch, io_error, lexical_path,
};
#[cfg(not(unix))]
use std::fs::{self, File, OpenOptions};

/// Stage a local folder by copying its contents below `directory`.
///
/// The source itself is the single bundle root and is never renamed. `FlatSingleRoot` accepts
/// only files directly below that root; `NestedSingleRoot` also accepts subdirectories.
pub(crate) fn stage_folder(
    source: &Path,
    directory: &Path,
    layout: BundleLayout,
    limits: Limits,
) -> Result<StagedBundle, String> {
    #[cfg(unix)]
    {
        unix::stage_folder(source, directory, layout, limits)
    }
    #[cfg(not(unix))]
    {
        stage_folder_path(source, directory, layout, limits)
    }
}

#[cfg(not(unix))]
fn stage_folder_path(
    source: &Path,
    directory: &Path,
    layout: BundleLayout,
    limits: Limits,
) -> Result<StagedBundle, String> {
    let metadata = fs::symlink_metadata(source)
        .map_err(|error| format!("could not inspect {}: {error}", source.display()))?;
    if metadata.file_type().is_symlink() {
        return Err(format!("{} is a symbolic link", source.display()));
    }
    if !metadata.file_type().is_dir() {
        return Err(format!("{} is not a folder", source.display()));
    }
    let canonical_source = fs::canonicalize(source)
        .map_err(|error| format!("could not resolve {}: {error}", source.display()))?;
    let scratch = create_scratch(directory, "install")?;
    let canonical_scratch = fs::canonicalize(scratch.path())
        .map_err(|error| format!("could not resolve {}: {error}", scratch.path().display()))?;
    if canonical_source.starts_with(&canonical_scratch)
        || canonical_scratch.starts_with(&canonical_source)
    {
        return Err("the source folder and staging directory must not overlap".to_owned());
    }

    let staged = StagedBundle::new(scratch, "bundle");
    fs::create_dir(staged.root()).map_err(io_error)?;
    let mut copy = FolderCopy {
        layout,
        limits,
        entries: 0,
        declared: 0,
        remaining: limits.bytes,
    };
    copy.copy_contents(source, staged.root(), "")?;
    Ok(staged)
}

struct FolderCopy {
    layout: BundleLayout,
    limits: Limits,
    entries: usize,
    declared: u64,
    remaining: u64,
}

#[cfg(not(unix))]
impl FolderCopy {
    fn copy_contents(
        &mut self,
        source: &Path,
        destination: &Path,
        relative: &str,
    ) -> Result<(), String> {
        for entry in fs::read_dir(source)
            .map_err(|error| format!("could not read {}: {error}", source.display()))?
        {
            let entry =
                entry.map_err(|error| format!("could not read {}: {error}", source.display()))?;
            let name = entry.file_name();
            let name = name.to_str().ok_or_else(|| {
                format!(
                    "the folder entry in {} has a non-UTF-8 name",
                    source.display()
                )
            })?;
            let child_relative = if relative.is_empty() {
                name.to_owned()
            } else {
                format!("{relative}/{name}")
            };
            let lexical = lexical_path(&child_relative)?;
            let source_path = entry.path();
            let metadata = fs::symlink_metadata(&source_path)
                .map_err(|error| format!("could not inspect {}: {error}", source_path.display()))?;
            let file_type = metadata.file_type();
            let kind = if file_type.is_symlink() {
                return Err(format!("'{}' is a symbolic link", source_path.display()));
            } else if file_type.is_dir() {
                EntryKind::Directory
            } else if file_type.is_file() {
                EntryKind::File
            } else {
                return Err(format!(
                    "'{}' is not a regular file or directory",
                    source_path.display()
                ));
            };
            if self.layout == BundleLayout::FlatSingleRoot
                && (kind == EntryKind::Directory || lexical.components.len() != 1)
            {
                return Err(format!(
                    "the folder entry '{child_relative}' is in a nested folder, which packages do not use"
                ));
            }
            add_entry(&mut self.entries, self.limits, "folder")?;
            let destination_path = destination.join(name);
            match kind {
                EntryKind::Directory => {
                    fs::create_dir(&destination_path).map_err(io_error)?;
                    self.copy_contents(&source_path, &destination_path, &child_relative)?;
                }
                EntryKind::File => {
                    add_declared(&mut self.declared, metadata.len(), self.limits)?;
                    let mut input = File::open(&source_path).map_err(|error| {
                        format!("could not read {}: {error}", source_path.display())
                    })?;
                    let mut output = OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&destination_path)
                        .map_err(|error| {
                            format!("could not write {}: {error}", destination_path.display())
                        })?;
                    copy_bounded(
                        &mut input,
                        &mut output,
                        &mut self.remaining,
                        self.limits,
                        &child_relative,
                    )?;
                    output.sync_all().map_err(io_error)?;
                }
            }
        }
        Ok(())
    }
}
