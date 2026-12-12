//! Unpacking a `.dtmodel` archive: a zip with a single top-level `<id>/` folder holding
//! `config.json` and the ONNX files.
//!
//! The archive is untrusted. Before anything is written, every entry name is checked: no
//! absolute paths, no `..`, no backslashes or drive letters, no symbolic links and no nested
//! folders, all inside one top-level folder. The number of entries and the uncompressed size
//! are capped, and the size is enforced on the bytes actually inflated, not only on what the
//! archive declares.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read as _};
use std::path::Path;

use zip::ZipArchive;

/// Caps on what an archive may unpack to.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    pub(super) entries: usize,
    pub(super) bytes: u64,
}

impl Limits {
    /// Far above the largest darktable packages (a few hundred MB, a handful of files).
    pub(super) const DEFAULT: Self = Self {
        entries: 64,
        bytes: 4 << 30,
    };
}

/// An entry of the archive: the top-level folder itself, or a file directly inside it.
enum Entry<'a> {
    Folder { top: &'a str },
    File { top: &'a str, name: &'a str },
}

/// Unpack `archive` into `destination` (an existing, empty directory) and return the name of its
/// top-level folder, which is then `destination/<name>`.
pub(super) fn extract(
    archive: &Path,
    destination: &Path,
    limits: Limits,
) -> Result<String, String> {
    let file = File::open(archive)
        .map_err(|error| format!("could not open {}: {error}", archive.display()))?;
    let mut zip = ZipArchive::new(BufReader::new(file))
        .map_err(|error| format!("{} is not a .dtmodel archive: {error}", archive.display()))?;
    if zip.len() > limits.entries {
        return Err(format!(
            "the archive has {} entries, more than the {} allowed",
            zip.len(),
            limits.entries
        ));
    }
    let top = check_entries(&mut zip, limits)?;
    fs::create_dir(destination.join(&top)).map_err(io_error)?;
    let mut remaining = limits.bytes;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(zip_error)?;
        let name = entry.name().map_err(zip_error)?.into_owned();
        let Entry::File { name: file, .. } = parse_name(&name)? else {
            continue;
        };
        let path = destination.join(&top).join(file);
        // `create_new`: a name that appears twice is refused rather than overwritten.
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| format!("could not unpack '{name}': {error}"))?;
        let written = io::copy(&mut (&mut entry).take(remaining + 1), &mut output)
            .map_err(|error| format!("could not unpack '{name}': {error}"))?;
        if written > remaining {
            return Err(oversized(limits));
        }
        remaining -= written;
        output.sync_all().map_err(io_error)?;
    }
    Ok(top)
}

/// Check every entry's name and type and the declared total size, without inflating anything.
/// Returns the top-level folder's name.
fn check_entries(zip: &mut ZipArchive<BufReader<File>>, limits: Limits) -> Result<String, String> {
    let mut top: Option<String> = None;
    let mut declared: u64 = 0;
    let mut has_file = false;
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index).map_err(zip_error)?;
        let name = entry.name().map_err(zip_error)?;
        if entry.is_symlink() {
            return Err(format!("the archive entry '{name}' is a symbolic link"));
        }
        let entry_top = match parse_name(&name)? {
            Entry::Folder { top } => top,
            Entry::File { top, .. } => {
                has_file = true;
                top
            }
        };
        match &top {
            None => top = Some(entry_top.to_owned()),
            Some(first) if first != entry_top => {
                return Err(format!(
                    "the archive has more than one top-level folder ('{first}' and '{entry_top}')"
                ));
            }
            Some(_) => {}
        }
        declared = declared.saturating_add(entry.size());
        if declared > limits.bytes {
            return Err(oversized(limits));
        }
    }
    match top {
        Some(top) if has_file => Ok(top),
        _ => Err("the archive is empty".to_owned()),
    }
}

/// Split an entry name into the top-level folder and the file name inside it, refusing
/// anything else.
fn parse_name(name: &str) -> Result<Entry<'_>, String> {
    let unsafe_name = || format!("the archive entry '{name}' has an unsafe path");
    if name.starts_with('/') || name.contains('\\') || name.contains('\0') {
        return Err(unsafe_name());
    }
    let parts: Vec<&str> = name.split('/').collect();
    let normal =
        |part: &str| !part.is_empty() && part != "." && part != ".." && !part.contains(':');
    match parts[..] {
        [top, ""] if normal(top) => Ok(Entry::Folder { top }),
        [top, file] if normal(top) && normal(file) => Ok(Entry::File { top, name: file }),
        [_] if normal(name) => Err(format!(
            "the archive entry '{name}' is not inside the package's top-level folder"
        )),
        _ if parts.iter().all(|part| normal(part) || part.is_empty()) && parts.len() > 2 => Err(
            format!("the archive entry '{name}' is in a nested folder, which packages do not use"),
        ),
        _ => Err(unsafe_name()),
    }
}

fn oversized(limits: Limits) -> String {
    format!(
        "the archive unpacks to more than {} MB",
        limits.bytes / (1024 * 1024)
    )
}

fn zip_error(error: zip::result::ZipError) -> String {
    format!("the archive is corrupt: {error}")
}

fn io_error(error: io::Error) -> String {
    format!("could not unpack the archive: {error}")
}
