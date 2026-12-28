//! The synced folder on this device. Files are named by their paths in it, with `/` between the
//! names.

use std::fs::{self, DirEntry};
use std::io;
use std::path::Path;

use super::SyncError;

/// The path of the folder that holds `path`, empty for the synced folder.
pub(super) fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

pub(super) fn name_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// The path of `name` in the folder at `folder`.
pub(super) fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

/// All files in `folder`, which need not exist yet, and in its subfolders, with their paths. Hidden
/// folders and symbolic links to folders are not entered.
pub(super) fn files(folder: &Path) -> Result<Vec<(String, DirEntry)>, SyncError> {
    let mut files = Vec::new();
    let mut waiting = vec![String::new()];
    while let Some(path) = waiting.pop() {
        for entry in entries(&folder.join(&path))? {
            // Every name that came from the cloud is valid Unicode.
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let kind = entry.file_type().map_err(failed(&entry.path()))?;
            if !kind.is_dir() {
                files.push((join(&path, &name), entry));
            } else if !name.starts_with('.') {
                waiting.push(join(&path, &name));
            }
        }
    }
    Ok(files)
}

/// Remove the subfolders that hold nothing, as moved and deleted files leave them.
pub(super) fn remove_empty_folders(folder: &Path) -> Result<(), SyncError> {
    for entry in entries(folder)? {
        let path = entry.path();
        let kind = entry.file_type().map_err(failed(&path))?;
        if kind.is_dir() && !entry.file_name().to_string_lossy().starts_with('.') {
            remove_empty_folders(&path)?;
            // Fails when something is left in it, which may just have been written.
            let _ = fs::remove_dir(&path);
        }
    }
    Ok(())
}

fn entries(folder: &Path) -> Result<Vec<DirEntry>, SyncError> {
    let entries = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.map_err(failed(folder))?,
    };
    entries.collect::<io::Result<_>>().map_err(failed(folder))
}

fn failed(path: &Path) -> impl FnOnce(io::Error) -> SyncError {
    let path = path.to_owned();
    move |source| SyncError::Io { path, source }
}
