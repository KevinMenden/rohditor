//! Recursive directory walker for indexing library root folders.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use tracing::warn;

use crate::scanner::{
    CatalogEntry, ScanError, display_order, is_hidden, is_supported_file, read_folder,
    source_identity,
};

/// Result of [`walk_supported_files`].
#[derive(Debug, Default)]
pub struct Walk {
    /// Supported RAW files found, in display order.
    pub entries: Vec<CatalogEntry>,
    /// Subfolders that could not be read. Files below them may still exist, so
    /// callers must not treat their absence from `entries` as deletion.
    pub unreadable_dirs: Vec<PathBuf>,
}

/// Recursively discover every supported RAW file below `root`.
///
/// Follows the same visibility rules as [`crate::scan_folder`]: hidden files,
/// hidden directories, and symbolic links are skipped. Subfolders that cannot
/// be read are logged and skipped so one unreadable directory does not abort
/// a library scan (and are reported in [`Walk::unreadable_dirs`]); `root` itself
/// must exist and be a readable directory.
///
/// `cancel` is checked once per directory. When it is set the walk stops and
/// returns the partial listing gathered so far, so callers must check the flag
/// themselves before using the result.
pub fn walk_supported_files(root: &Path, cancel: &AtomicBool) -> Result<Walk, ScanError> {
    let first = read_folder(root)?;
    let mut entries = Vec::new();
    let mut unreadable_dirs = Vec::new();
    let mut pending_dirs = Vec::new();
    collect_dir(first, &mut entries, &mut pending_dirs);

    while let Some(dir) = pending_dirs.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match fs::read_dir(&dir) {
            Ok(read_dir) => collect_dir(read_dir, &mut entries, &mut pending_dirs),
            Err(error) => {
                warn!(%error, path = %dir.display(), "skipping unreadable subfolder during index scan");
                unreadable_dirs.push(dir);
            }
        }
    }

    entries.sort_by(|left, right| {
        display_order(
            (left.file_name(), left.path()),
            (right.file_name(), right.path()),
        )
    });
    Ok(Walk {
        entries,
        unreadable_dirs,
    })
}

fn collect_dir(
    read_dir: fs::ReadDir,
    entries: &mut Vec<CatalogEntry>,
    pending_dirs: &mut Vec<PathBuf>,
) {
    for directory_entry in read_dir {
        let Ok(directory_entry) = directory_entry else {
            continue;
        };
        let file_name = directory_entry.file_name();
        if is_hidden(&file_name) {
            continue;
        }
        let Ok(file_type) = directory_entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            pending_dirs.push(directory_entry.path());
            continue;
        }
        if !is_supported_file(&directory_entry) {
            continue;
        }
        let Ok(metadata) = directory_entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        entries.push(CatalogEntry::new(
            directory_entry.path(),
            file_name.to_string_lossy().into_owned(),
            source_identity(&metadata),
        ));
    }
}
