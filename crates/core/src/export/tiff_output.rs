//! TIFF encoding of quantized display images.
//!
//! The `tiff` crate writes strips of about one megabyte, compressing each
//! strip on its own, so a large 16-bit image is never copied or compressed as
//! a whole. Metadata goes into the main directory (ICC profile, make, model,
//! software, copyright, XMP) and an Exif sub-directory, the structure Lightroom
//! and darktable read.

use std::io::{Seek, Write};

use tiff::encoder::compression::DeflateLevel;
use tiff::encoder::{Compression, DirectoryEncoder, TiffEncoder, TiffKind, colortype};
use tiff::tags::{Predictor, Tag, Type};
use tiff::{Directory, TiffError, TiffFormatError, TiffResult};

use super::exif::{EmbeddedMetadata, TiffField};
use super::{ExportImage, TiffCompression};

/// The tag of an XMP packet, which the `tiff` crate has no name for.
const XMP_TAG: u16 = 700;

/// Encode `image` as a single-image TIFF with the ICC profile embedded and,
/// when `metadata` is present, its EXIF fields and its XMP packet.
pub(super) fn encode_tiff<W: Write + Seek>(
    writer: W,
    image: &ExportImage,
    width: u32,
    height: u32,
    compression: TiffCompression,
    icc_profile: &[u8],
    metadata: Option<&EmbeddedMetadata<'_>>,
) -> TiffResult<()> {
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
                if let Some(descriptive) = metadata.descriptive {
                    let packet = descriptive.xmp_packet();
                    directory.write_tag(Tag::from_u16_exhaustive(XMP_TAG), packet.as_bytes())?;
                }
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
        let tag = Tag::from_u16_exhaustive(field.tag);
        let field_type = Type::from_u16(field.field_type).ok_or(TiffError::FormatError(
            TiffFormatError::InvalidTagValueType(tag),
        ))?;
        let entry = directory.write_entry_bytes(field_type, &field.bytes)?;
        entries.extend([(tag, entry)]);
    }
    directory.extend_from(&entries);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{self, SeekFrom};
    use std::path::PathBuf;

    use rohditor_image::{DisplayColorSpace, DisplayRgbImage};

    use super::*;
    use crate::export::ExportError;
    use crate::output::write_transactionally;

    /// A seekable writer whose underlying device "fills up" after `remaining`
    /// bytes, like a full disk in the middle of a strip.
    struct FailingWriter<W> {
        inner: W,
        remaining: usize,
    }

    impl<W: Write> Write for FailingWriter<W> {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            if buffer.len() > self.remaining {
                return Err(io::Error::other("device full"));
            }
            self.remaining -= buffer.len();
            self.inner.write(buffer)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }

    impl<W: Seek> Seek for FailingWriter<W> {
        fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
            self.inner.seek(position)
        }
    }

    #[test]
    fn failed_tiff_write_leaves_no_partial_file() {
        let (width, height) = (400_usize, 300_usize);
        let image = ExportImage::Rgb8(
            DisplayRgbImage::new(
                width,
                height,
                width * 3,
                DisplayColorSpace::SRGB,
                vec![0x5a; width * height * 3],
            )
            .expect("valid test image"),
        );
        let directory: PathBuf =
            std::env::temp_dir().join(format!("rohditor-tiff-failure-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("create test directory");
        let destination = directory.join("failed.tif");

        let result = write_transactionally(&destination, false, |writer| {
            // Fail well inside the pixel data, after the header was written.
            let failing = FailingWriter {
                inner: writer,
                remaining: 4096,
            };
            encode_tiff(
                failing,
                &image,
                width as u32,
                height as u32,
                TiffCompression::None,
                b"icc",
                None,
            )
            .map_err(|source| ExportError::TiffEncoding {
                path: destination.clone(),
                source,
            })
        });

        let leftovers: Vec<_> = std::fs::read_dir(&directory)
            .expect("read test directory")
            .collect::<Result<_, _>>()
            .expect("list test directory");
        std::fs::remove_dir_all(&directory).expect("remove test directory");

        assert!(matches!(result, Err(ExportError::TiffEncoding { .. })));
        assert!(leftovers.is_empty(), "left behind: {leftovers:?}");
    }
}
