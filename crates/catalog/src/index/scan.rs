//! Recursive directory walker for indexing library root folders.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use tracing::warn;

use crate::scanner::{
    CatalogEntry, ScanError, entry_order, expand_virtual_copies, is_hidden, is_supported_file,
    read_folder, record_copy_sidecar, source_identity,
};

/// Result of [`walk_supported_files`].
#[derive(Debug, Default)]
pub struct Walk {
    /// Supported RAW files and their **Virtual copies**, in display order.
    pub entries: Vec<CatalogEntry>,
    /// Subfolders that could not be read. Files below them may still exist, so
    /// callers must not treat their absence from `entries` as deletion.
    pub unreadable_dirs: Vec<PathBuf>,
}

/// Recursively discover every supported RAW file (and its **Virtual copies**)
/// below `root`.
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

    entries.sort_by(entry_order);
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
    let mut dir_entries = Vec::new();
    let mut copies: HashMap<String, Vec<u32>> = HashMap::new();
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
        if let Some((source_name, number)) = record_copy_sidecar(&directory_entry, &file_name) {
            copies.entry(source_name).or_default().push(number);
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
        dir_entries.push(CatalogEntry::new(
            directory_entry.path(),
            file_name.to_string_lossy().into_owned(),
            source_identity(&metadata),
        ));
    }
    expand_virtual_copies(&mut dir_entries, &copies);
    entries.extend(dir_entries);
}
