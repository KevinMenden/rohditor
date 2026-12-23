//! Reading and writing `.rohsmart` files. The crate documentation describes the layout.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::pixels;
use crate::preview::check_dimensions;
use crate::{MAX_LONG_EDGE, SmartPreview, SmartPreviewError, SmartPreviewMetadata};

/// The version this crate writes, and the only one it reads.
pub const FORMAT_VERSION: u32 = 1;

/// Added to the whole RAW file name: `DSC01.ARW` has the smart preview `DSC01.ARW.rohsmart`.
pub const SMART_PREVIEW_SUFFIX: &str = ".rohsmart";

const MAGIC: [u8; 8] = *b"ROHSMART";
const HEADER_BYTES: usize = 24;
const MAX_METADATA_BYTES: usize = 1 << 20;
/// No valid file is larger: pixels that do not compress at all, and one more MiB for the header
/// and what zlib adds to such data.
const MAX_FILE_BYTES: u64 =
    (MAX_LONG_EDGE * MAX_LONG_EDGE * 6 + MAX_METADATA_BYTES + (1 << 20)) as u64;

/// The JSON part of the file.
#[derive(Serialize, Deserialize)]
struct StoredMetadata<M> {
    width: usize,
    height: usize,
    #[serde(flatten)]
    metadata: M,
}

/// The smart preview file beside `raw_file`, or `None` when the path has no file name.
#[must_use]
pub fn smart_preview_path(raw_file: &Path) -> Option<PathBuf> {
    let mut name = OsString::from(raw_file.file_name()?);
    name.push(SMART_PREVIEW_SUFFIX);
    Some(raw_file.with_file_name(name))
}

/// The bytes of a smart preview file. Samples are rounded to half floats.
///
/// # Errors
///
/// When a buffer cannot be allocated or the metadata is too long.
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
    let pixels = pixels::compress(preview.image())?;

    let mut bytes = Vec::with_capacity(HEADER_BYTES + metadata.len() + pixels.len());
    bytes.extend(MAGIC);
    bytes.extend(FORMAT_VERSION.to_le_bytes());
    // At most 1 MiB, checked above.
    bytes.extend((metadata.len() as u32).to_le_bytes());
    bytes.extend((pixels.len() as u64).to_le_bytes());
    bytes.extend(metadata);
    bytes.extend(pixels);
    Ok(bytes)
}

/// Read a smart preview from the bytes of its file.
///
/// # Errors
///
/// When the bytes are not a smart preview, have an unknown version, exceed the size limits, or are
/// truncated or damaged.
pub fn decode_smart_preview(bytes: &[u8]) -> Result<SmartPreview, SmartPreviewError> {
    let mut rest = bytes;
    let header = Header::read(take(&mut rest)?)?;
    let pixel_bytes = header.pixel_bytes;
    let (metadata, pixels) = rest
        .split_at_checked(header.metadata_bytes)
        .ok_or(SmartPreviewError::Truncated)?;
    if (pixels.len() as u64) < pixel_bytes {
        return Err(SmartPreviewError::Truncated);
    }
    if pixels.len() as u64 > pixel_bytes {
        return Err(SmartPreviewError::Damaged {
            reason: "data after the end of the pixels".to_owned(),
        });
    }

    let stored = parse_metadata(metadata)?;
    let image = pixels::decompress(pixels, stored.width, stored.height)?;
    SmartPreview::new(image, stored.metadata)
}

/// Read a smart preview file.
///
/// # Errors
///
/// As [`decode_smart_preview`], and when the file cannot be read.
pub fn read_smart_preview(path: &Path) -> Result<SmartPreview, SmartPreviewError> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|source| io_error("read", path, source))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(SmartPreviewError::FileTooLarge {
            maximum: MAX_FILE_BYTES,
        });
    }
    decode_smart_preview(&bytes)
}

/// Read only what a smart preview file says about itself, not its pixels: enough to tell whether it
/// is out of date.
///
/// # Errors
///
/// When the file cannot be read, is not a smart preview, or its start is damaged. Damaged pixels
/// go unnoticed.
pub fn read_smart_preview_metadata(path: &Path) -> Result<SmartPreviewMetadata, SmartPreviewError> {
    let failed = |source: io::Error| {
        if source.kind() == io::ErrorKind::UnexpectedEof {
            SmartPreviewError::Truncated
        } else {
            io_error("read", path, source)
        }
    };
    let mut file = File::open(path).map_err(failed)?;
    let mut header = [0; HEADER_BYTES];
    file.read_exact(&mut header).map_err(failed)?;
    let mut metadata = vec![0; Header::read(header)?.metadata_bytes];
    file.read_exact(&mut metadata).map_err(failed)?;
    Ok(parse_metadata(&metadata)?.metadata)
}

/// Write a smart preview file, replacing an older one. The complete file is written beside the
/// destination and then renamed over it, so readers and sync clients never see half of one.
///
/// # Errors
///
/// As [`encode_smart_preview`], and when the file cannot be written. An older file then stays.
pub fn write_smart_preview(path: &Path, preview: &SmartPreview) -> Result<(), SmartPreviewError> {
    let bytes = encode_smart_preview(preview)?;
    let temporary = temporary_path(path);
    let result = write_new_file(&temporary, &bytes).and_then(|()| fs::rename(&temporary, path));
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

/// The checked fixed-size start of the file, after which come the metadata and the pixels.
struct Header {
    metadata_bytes: usize,
    pixel_bytes: u64,
}

impl Header {
    fn read(bytes: [u8; HEADER_BYTES]) -> Result<Self, SmartPreviewError> {
        let mut rest = bytes.as_slice();
        if take(&mut rest)? != MAGIC {
            return Err(SmartPreviewError::WrongMagic);
        }
        let version = u32::from_le_bytes(take(&mut rest)?);
        if version != FORMAT_VERSION {
            return Err(SmartPreviewError::UnsupportedVersion { found: version });
        }
        let metadata_bytes = u32::from_le_bytes(take(&mut rest)?) as usize;
        if metadata_bytes > MAX_METADATA_BYTES {
            return Err(SmartPreviewError::Damaged {
                reason: "the metadata is too long".to_owned(),
            });
        }
        Ok(Self {
            metadata_bytes,
            pixel_bytes: u64::from_le_bytes(take(&mut rest)?),
        })
    }
}

fn parse_metadata(json: &[u8]) -> Result<StoredMetadata<SmartPreviewMetadata>, SmartPreviewError> {
    let stored: StoredMetadata<SmartPreviewMetadata> =
        serde_json::from_slice(json).map_err(|error| damaged_metadata(&error))?;
    check_dimensions(stored.width, stored.height)?;
    Ok(stored)
}

/// Take the next `N` bytes off the front of `bytes`.
fn take<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N], SmartPreviewError> {
    let (head, tail) = bytes
        .split_first_chunk::<N>()
        .ok_or(SmartPreviewError::Truncated)?;
    *bytes = tail;
    Ok(*head)
}

fn damaged_metadata(error: &serde_json::Error) -> SmartPreviewError {
    SmartPreviewError::Damaged {
        reason: format!("metadata: {error}"),
    }
}

fn io_error(operation: &'static str, path: &Path, source: io::Error) -> SmartPreviewError {
    SmartPreviewError::Io {
        operation,
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests;
