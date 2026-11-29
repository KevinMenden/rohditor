//! TIFF encoding of quantized display images.
//!
//! The `tiff` crate writes strips of about one megabyte, compressing each
//! strip on its own, so a large 16-bit image is never copied or compressed as
//! a whole. Metadata goes into the main directory (ICC profile, make, model,
//! software) and an Exif sub-directory, the structure Lightroom and
//! darktable read.

use std::io::{Seek, Write};

use tiff::encoder::compression::DeflateLevel;
use tiff::encoder::{Compression, DirectoryEncoder, TiffEncoder, TiffKind, colortype};
use tiff::tags::{Predictor, Tag, Type};
use tiff::{Directory, TiffResult};

use super::exif::{SafeMetadata, TiffField};
use super::{ExportImage, TiffCompression};

/// Encode `image` as a single-image TIFF with the ICC profile embedded and,
/// when `metadata` is present, the safe capture fields.
pub(super) fn encode_tiff<W: Write + Seek>(
    writer: W,
    image: &ExportImage,
    compression: TiffCompression,
    icc_profile: &[u8],
    metadata: Option<&SafeMetadata>,
) -> TiffResult<()> {
    let (width, height) = (image.width() as u32, image.height() as u32);
    let mut encoder = TiffEncoder::new(writer)?;
    match compression {
        TiffCompression::None => {}
        TiffCompression::Lzw => {
            encoder = encoder
                .with_compression(Compression::Lzw)
                .with_predictor(Predictor::Horizontal);
        }
        TiffCompression::Deflate => {
            encoder = encoder
                .with_compression(Compression::Deflate(DeflateLevel::Balanced))
                .with_predictor(Predictor::Horizontal);
        }
    }

    // The Exif directory is not part of the image sequence; it is written
    // first so the image directory can point at it.
    let exif_offset = match metadata {
        Some(metadata) => {
            let mut directory = encoder.extra_directory()?;
            add_fields(&mut directory, &metadata.exif)?;
            Some(directory.finish_with_offsets()?.offset)
        }
        None => None,
    };

    // Both bit depths share everything but the sample type.
    macro_rules! write_image {
        ($color:ty, $data:expr) => {{
            let mut tiff_image = encoder.new_image::<$color>(width, height)?;
            let directory = tiff_image.encoder();
            directory.write_tag(Tag::IccProfile, icc_profile)?;
            if let Some(metadata) = metadata {
                add_fields(directory, &metadata.ifd0)?;
            }
            if let Some(offset) = exif_offset {
                directory.write_tag(Tag::ExifDirectory, offset)?;
            }
            tiff_image.write_data($data)
        }};
    }
    match image {
        ExportImage::Rgb8(image) => write_image!(colortype::RGB8, image.data()),
        ExportImage::Rgb16(image) => write_image!(colortype::RGB16, image.data()),
    }
}

/// Add pre-built entries (ASCII, SHORT, RATIONAL, ...) to a directory.
fn add_fields<W: Write + Seek, K: TiffKind>(
    directory: &mut DirectoryEncoder<'_, W, K>,
    fields: &[TiffField],
) -> TiffResult<()> {
    let mut entries = Directory::empty();
    for field in fields {
        let field_type = Type::from_u16(field.field_type)
            .expect("metadata fields only use standard TIFF field types");
        let entry = directory.write_entry_bytes(field_type, &field.bytes)?;
        entries.extend([(Tag::from_u16_exhaustive(field.tag), entry)]);
    }
    directory.extend_from(&entries);
    Ok(())
}
