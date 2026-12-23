//! Writing `.rohsmart` files.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::{
    FORMAT_VERSION, HEADER_BYTES, MAGIC, MAX_METADATA_BYTES, StoredMetadata, damaged_metadata,
    io_error,
};
use crate::{SmartPreview, SmartPreviewError, pixels};

/// The bytes of a smart preview file. The pixels are compressed with loss.
///
/// # Errors
///
/// When the pixels cannot be compressed or the metadata is too long.
pub fn encode_smart_preview(preview: &SmartPreview) -> Result<Vec<u8>, SmartPreviewError> {
    let metadata = serde_json::to_vec(&StoredMetadata {
        width: preview.image().width(),
        height: preview.image().height(),
        metadata: preview.metadata(),
    })
    .map_err(|error| damaged_metadata(&error))?;
    if metadata.len() > MAX_METADATA_BYTES {
        return Err(SmartPreviewError::Invalid {
            reason: "the metadata is too long",
        });
    }
    let pixels = pixels::compress(preview.image(), &preview.metadata().camera)?;

    let mut bytes = Vec::with_capacity(HEADER_BYTES + metadata.len() + pixels.len());
    bytes.extend(MAGIC);
    bytes.extend(FORMAT_VERSION.to_le_bytes());
    // At most 1 MiB, checked above.
    bytes.extend((metadata.len() as u32).to_le_bytes());
    bytes.extend((pixels.len() as u64).to_le_bytes());
    bytes.extend(crc32fast::hash(&pixels).to_le_bytes());
    bytes.extend(metadata);
    bytes.extend(pixels);
    Ok(bytes)
}

/// Write a smart preview file, replacing an older one. The complete file is written beside the
/// destination and then renamed over it, so readers and sync clients never see half of one.
///
/// # Errors
///
/// As [`encode_smart_preview`], and when the file cannot be written. An older file then stays.
pub fn write_smart_preview(path: &Path, preview: &SmartPreview) -> Result<(), SmartPreviewError> {
    write_smart_preview_bytes(path, &encode_smart_preview(preview)?)
}

/// As [`write_smart_preview`], with the bytes from [`encode_smart_preview`]. Encoding takes
/// seconds, so a caller that must not be interrupted while writing can do it beforehand.
///
/// # Errors
///
/// When the file cannot be written. An older file then stays.
pub fn write_smart_preview_bytes(path: &Path, bytes: &[u8]) -> Result<(), SmartPreviewError> {
    let temporary = temporary_path(path);
    let result = write_new_file(&temporary, bytes).and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(|source| io_error("write", path, source))
}

/// A hidden sibling of `path` that no other write uses, in this process or another.
fn temporary_path(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = OsString::from(".");
    name.push(path.file_name().unwrap_or_default());
    name.push(format!(
        ".{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    path.with_file_name(name)
}

fn write_new_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}
