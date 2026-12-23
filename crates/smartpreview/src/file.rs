//! Reading `.rohsmart` files, and what [`write`] shares with it. The crate documentation describes the layout.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::pixels;
use crate::preview::check_dimensions;
use crate::{MAX_LONG_EDGE, SmartPreview, SmartPreviewError, SmartPreviewMetadata};

#[cfg(feature = "encode")]
mod write;

#[cfg(feature = "encode")]
pub use write::{encode_smart_preview, write_smart_preview, write_smart_preview_bytes};

/// The version this crate writes, and the only one it reads.
pub const FORMAT_VERSION: u32 = 2;

/// Added to the whole RAW file name: `DSC01.ARW` has the smart preview `DSC01.ARW.rohsmart`.
pub const SMART_PREVIEW_SUFFIX: &str = ".rohsmart";

const MAGIC: [u8; 8] = *b"ROHSMART";
const HEADER_BYTES: usize = 28;
const MAX_METADATA_BYTES: usize = 1 << 20;
/// No valid file is larger: 16 bits for every sample, many times what the encoder needs, and one
/// more MiB for the header.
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
    if crc32fast::hash(pixels) != header.pixel_checksum {
        return Err(SmartPreviewError::Damaged {
            reason: "the pixel data does not match its checksum".to_owned(),
        });
    }

    let stored = parse_metadata(metadata)?;
    let camera = &stored.metadata.camera;
    let image = pixels::decompress(pixels, stored.width, stored.height, camera)?;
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

/// The checked fixed-size start of the file, after which come the metadata and the pixels.
struct Header {
    metadata_bytes: usize,
    pixel_bytes: u64,
    pixel_checksum: u32,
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
            pixel_checksum: u32::from_le_bytes(take(&mut rest)?),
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

#[cfg(all(test, feature = "encode"))]
mod tests;
