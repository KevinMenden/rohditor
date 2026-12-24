//! What is read from the RAW file itself rather than from `rawler`'s decoded metadata: its
//! identity on disk, the source encoding of Sony ARW files, and lens tags `rawler` skips.

use std::path::Path;
use std::time::UNIX_EPOCH;

use rawler::decoders::{Decoder, FormatHint, WellKnownIFD};
use rawler::formats::tiff::reader::{GenericTiffReader, TiffReader};
use rawler::rawsource::RawSource;
use rawler::tags::{DngTag, ExifTag, TiffCommonTag};

use crate::{EmbeddedLensCorrection, lens_correction};
use crate::{RawError, SourceIdentity};

pub(super) fn open_source(path: &Path) -> Result<RawSource, RawError> {
    RawSource::new(path).map_err(|source| RawError::Io {
        path: path.to_path_buf(),
        source,
    })
}

pub(super) fn source_metadata(path: &Path) -> Result<std::fs::Metadata, RawError> {
    std::fs::metadata(path).map_err(|source| RawError::Io {
        path: path.to_path_buf(),
        source,
    })
}

pub(super) fn map_source_identity(metadata: &std::fs::Metadata) -> SourceIdentity {
    let modified_unix_nanos = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos());
    let (filesystem_device, filesystem_inode) = filesystem_identity(metadata);
    SourceIdentity {
        size_bytes: metadata.len(),
        modified_unix_nanos,
        filesystem_device,
        filesystem_inode,
    }
}

#[cfg(unix)]
pub(super) fn filesystem_identity(metadata: &std::fs::Metadata) -> (Option<u64>, Option<u64>) {
    use std::os::unix::fs::MetadataExt as _;

    (Some(metadata.dev()), Some(metadata.ino()))
}

#[cfg(not(unix))]
pub(super) const fn filesystem_identity(
    _metadata: &std::fs::Metadata,
) -> (Option<u64>, Option<u64>) {
    (None, None)
}

#[derive(Debug, Clone, Default)]
pub(super) struct SourceEncoding {
    pub(super) bits_per_sample: Option<usize>,
    pub(super) compression: Option<String>,
}

pub(super) fn source_encoding(
    source: &RawSource,
    format_hint: FormatHint,
    path: &Path,
) -> Result<SourceEncoding, RawError> {
    if format_hint != FormatHint::ARW {
        return Ok(SourceEncoding::default());
    }

    // `rawler::RawImage::bps` describes its expanded u16 output for Sony ARW,
    // not the 12- or 14-bit precision declared in the RAW IFD. Read these two
    // source-encoding tags through rawler's TIFF parser while keeping every
    // rawler type private to this adapter.
    let tiff = GenericTiffReader::new_with_buffer(source.buf(), 0, 0, None).map_err(|error| {
        RawError::Corrupt {
            path: path.to_path_buf(),
            reason: format!("could not inspect source TIFF encoding: {error}"),
        }
    })?;
    let raw_ifd = tiff
        .find_ifds_with_tag(TiffCommonTag::StripOffsets)
        .into_iter()
        .next();
    let Some(raw_ifd) = raw_ifd else {
        return Ok(SourceEncoding::default());
    };

    let bits_per_sample = raw_ifd
        .get_entry(TiffCommonTag::BitsPerSample)
        .map(|entry| entry.force_usize(0));
    let compression = raw_ifd
        .get_entry(TiffCommonTag::Compression)
        .map(|entry| describe_compression(entry.force_u32(0)));

    Ok(SourceEncoding {
        bits_per_sample,
        compression,
    })
}

pub(super) fn describe_compression(value: u32) -> String {
    match value {
        1 => "uncompressed (1)".to_owned(),
        7 => "lossless JPEG (7)".to_owned(),
        32_767 => "Sony compressed ARW (32767)".to_owned(),
        other => format!("unknown ({other})"),
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct SourceLensMetadata {
    pub(super) lens_make: Option<String>,
    pub(super) lens_model: Option<String>,
}

/// Recover standard TIFF lens tags when Rawler could not resolve its internal
/// lens database entry. Rawler's EXIF mapper currently ignores these tags,
/// even though they are present in some Sony ARW files.
pub(super) fn source_lens_metadata(source: &RawSource) -> Option<SourceLensMetadata> {
    if !(source.buf().starts_with(b"II") || source.buf().starts_with(b"MM")) {
        return None;
    }
    let tiff = GenericTiffReader::new_with_buffer(source.buf(), 0, 0, None).ok()?;
    let lens_make = tiff_ascii_tag(&tiff, ExifTag::LensMake);
    let lens_model = tiff_ascii_tag(&tiff, ExifTag::LensModel);
    (lens_make.is_some() || lens_model.is_some()).then_some(SourceLensMetadata {
        lens_make,
        lens_model,
    })
}

/// The lens corrections in a TIFF-based RAW file. Unreadable tags only cost
/// the correction, never the photo.
pub(super) fn embedded_lens_correction(source: &RawSource) -> Option<EmbeddedLensCorrection> {
    if !(source.buf().starts_with(b"II") || source.buf().starts_with(b"MM")) {
        return None;
    }
    let tiff = GenericTiffReader::new_with_buffer(source.buf(), 0, 0, None).ok()?;
    lens_correction::read(&tiff)
}

/// No camera is this many stops off; a file that says so is wrong.
const MAX_BASELINE_EXPOSURE: f32 = 16.0;

/// The `BaselineExposure` of a DNG.
pub(super) fn baseline_exposure(decoder: &dyn Decoder) -> Option<f32> {
    let root = decoder.ifd(WellKnownIFD::Root).ok()??;
    let stops = root.get_entry(DngTag::BaselineExposure)?.value.get_f32(0);
    stops
        .ok()?
        .filter(|stops| stops.abs() <= MAX_BASELINE_EXPOSURE)
}

pub(super) fn tiff_ascii_tag(tiff: &GenericTiffReader, tag: ExifTag) -> Option<String> {
    tiff.find_ifds_with_tag(tag)
        .into_iter()
        .filter_map(|ifd| ifd.get_entry(tag))
        .find_map(|entry| {
            entry
                .value
                .as_string()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        })
}
