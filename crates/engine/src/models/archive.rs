//! Unpacking a `.dtmodel` archive: a ZIP with a single top-level `<id>/` folder holding
//! `config.json` and the ONNX files directly inside it.
//!
//! The shared staging module checks every entry before anything is written: no absolute paths,
//! `..`, backslashes or drive letters, links, special files, duplicates, nested folders or multiple
//! roots. Entry count, declared size and actual inflated bytes are all capped. Manifest and ONNX
//! validation remain in the model registry.

use std::fs::{self, File};
use std::io::BufReader;
use std::path::Path;

use zip::ZipArchive;

use crate::staging::{self, BundleLayout};

pub(super) use crate::staging::Limits;

/// Unpack `archive` into `destination` (an existing, empty directory) and return the name of its
/// top-level folder, which is then `destination/<name>`.
pub(super) fn extract(
    archive: &Path,
    destination: &Path,
    limits: Limits,
) -> Result<String, String> {
    let metadata = fs::symlink_metadata(archive)
        .map_err(|error| format!("could not inspect {}: {error}", archive.display()))?;
    if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
        return Err(format!(
            "{} is not a regular file; links and special files are not allowed",
            archive.display()
        ));
    }
    let mut file = File::open(archive)
        .map_err(|error| format!("could not open {}: {error}", archive.display()))?;
    staging::preflight_zip(&mut file, limits)
        .map_err(|error| format!("{} is not a .dtmodel archive: {error}", archive.display()))?;
    let mut zip = ZipArchive::new(BufReader::new(file))
        .map_err(|error| format!("{} is not a .dtmodel archive: {error}", archive.display()))?;
    staging::extract_zip(&mut zip, destination, BundleLayout::FlatSingleRoot, limits)
}
