//! Where a RAW file stores the camera's own JPEG, so its bytes can be handed on as they are.
//!
//! `rawler` only returns that picture decoded. For each format here, the JPEG found is the one
//! its `full_image` decodes. A file with another kind of preview (such as the HEIF one of a CR3
//! in HDR PQ mode) or an unreadable structure gives `None`, and the caller lets `rawler` decode
//! it instead.

use rawler::decoders::FormatHint;
use rawler::decoders::rw2::PanasonicTag;
use rawler::formats::bmff::Bmff;
use rawler::formats::tiff::reader::{GenericTiffReader, TiffReader};
use rawler::rawsource::RawSource;
use rawler::tags::{ExifTag, TiffCommonTag};

/// What a JPEG stream starts with: the start-of-image marker and that of the next segment.
const JPEG_START: [u8; 3] = [0xff, 0xd8, 0xff];

/// The bytes of the embedded JPEG of `source`. Sony's ARW has its own function,
/// `preview::sony_embedded_jpeg`, which tells a missing preview from a damaged one.
pub(super) fn embedded_jpeg(source: &RawSource, format_hint: FormatHint) -> Option<&[u8]> {
    let (offset, length) = match format_hint {
        FormatHint::NEF => nikon_range(source),
        FormatHint::CR2 => cr2_range(source),
        FormatHint::CR3 => cr3_range(source),
        FormatHint::RAF => raf_range(source),
        FormatHint::RW2 => rw2_range(source),
        _ => None,
    }?;
    let bytes = source.buf().get(offset..offset.checked_add(length)?)?;
    bytes.starts_with(&JPEG_START).then_some(bytes)
}

/// The largest of the reduced-resolution JPEGs.
fn nikon_range(source: &RawSource) -> Option<(usize, usize)> {
    let tiff = tiff(source)?;
    let length = ExifTag::JPEGInterchangeFormatLength;
    let previews = tiff.find_ifds_with_filter(|ifd| {
        ifd.get_new_sub_file_type() == Some(1) && ifd.get_entry(length).is_some()
    });
    previews
        .into_iter()
        .filter_map(|ifd| {
            let offset = ifd.get_entry(ExifTag::JPEGInterchangeFormat)?;
            Some((offset.force_usize(0), ifd.get_entry(length)?.force_usize(0)))
        })
        .max_by_key(|(_, length)| *length)
}

/// The full-size picture in the single strip of the first IFD.
fn cr2_range(source: &RawSource) -> Option<(usize, usize)> {
    let tiff = tiff(source)?;
    let ifd = tiff.root_ifd();
    let offsets = ifd.get_entry(TiffCommonTag::StripOffsets)?;
    let lengths = ifd.get_entry(TiffCommonTag::StripByteCounts)?;
    (offsets.count() == 1 && lengths.count() == 1)
        .then(|| (offsets.force_usize(0), lengths.force_usize(0)))
}

/// The only sample of the first track.
fn cr3_range(source: &RawSource) -> Option<(usize, usize)> {
    let bmff = Bmff::new(source.reader()).ok()?;
    let samples = &bmff.filebox.moov.traks.first()?.mdia.minf.stbl;
    let offset = *samples.co64.as_ref()?.entries.first()?;
    let length = *samples.stsz.sample_sizes.first()?;
    Some((usize::try_from(offset).ok()?, usize::try_from(length).ok()?))
}

/// The header of a RAF states where the JPEG is, as two big-endian numbers.
fn raf_range(source: &RawSource) -> Option<(usize, usize)> {
    let number = |at: usize| {
        let bytes = source.buf().get(at..at + 4)?.try_into().ok()?;
        usize::try_from(u32::from_be_bytes(bytes)).ok()
    };
    Some((number(84)?, number(88)?))
}

/// The value of Panasonic's own tag.
fn rw2_range(source: &RawSource) -> Option<(usize, usize)> {
    let tiff = tiff(source)?;
    let jpeg = tiff.root_ifd().get_entry(PanasonicTag::JpegData)?;
    Some((jpeg.offset()?, jpeg.get_data().len()))
}

fn tiff(source: &RawSource) -> Option<GenericTiffReader> {
    GenericTiffReader::new_with_buffer(source.buf(), 0, 0, None).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEW_SUB_FILE_TYPE: u16 = 0x00fe;
    const STRIP_OFFSETS: u16 = 0x0111;
    const STRIP_BYTE_COUNTS: u16 = 0x0117;
    const SUB_IFDS: u16 = 0x014a;
    const JPEG_OFFSET: u16 = 0x0201;
    const JPEG_LENGTH: u16 = 0x0202;
    const PANASONIC_JPEG: u16 = 0x002e;
    const BYTES: u16 = 1;
    const LONG: u16 = 4;

    /// Where the tests put the JPEG that must be found, and one that must not be.
    const WANTED: usize = 600;
    const OTHER: usize = 400;

    /// Something that starts like a JPEG, `length` bytes long.
    fn jpeg(length: usize) -> Vec<u8> {
        let mut bytes = JPEG_START.to_vec();
        bytes.extend((bytes.len()..length).map(|index| index as u8));
        bytes
    }

    /// A file of zeros with `parts` written at their offsets.
    fn file(parts: &[(usize, Vec<u8>)]) -> RawSource {
        let mut bytes = vec![0; 1000];
        for (offset, part) in parts {
            bytes[*offset..offset + part.len()].copy_from_slice(part);
        }
        RawSource::new_from_slice(&bytes)
    }

    /// The header of a little-endian TIFF whose first IFD is at byte 8.
    fn tiff_header() -> Vec<u8> {
        vec![b'I', b'I', 42, 0, 8, 0, 0, 0]
    }

    /// An IFD with entries of tag, type, count and value (or its offset).
    fn ifd(entries: &[(u16, u16, u32, u32)]) -> Vec<u8> {
        let mut bytes = (entries.len() as u16).to_le_bytes().to_vec();
        for (tag, kind, count, value) in entries {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(kind.to_le_bytes());
            bytes.extend(count.to_le_bytes());
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend([0; 4]);
        bytes
    }

    fn assert_found(source: &RawSource, format_hint: FormatHint, expected: &[u8]) {
        assert_eq!(embedded_jpeg(source, format_hint), Some(expected));
    }

    #[test]
    fn a_nef_gives_its_largest_reduced_jpeg() {
        let sub_ifd = |kind, offset: usize, length| {
            ifd(&[
                (NEW_SUB_FILE_TYPE, LONG, 1, kind),
                (JPEG_OFFSET, LONG, 1, offset as u32),
                (JPEG_LENGTH, LONG, 1, length),
            ])
        };
        let source = file(&[
            (0, tiff_header()),
            (8, ifd(&[(SUB_IFDS, LONG, 3, 100)])),
            (100, [200_u32, 250, 300].map(u32::to_le_bytes).concat()),
            (200, sub_ifd(1, WANTED, 90)),
            (250, sub_ifd(1, OTHER, 40)),
            // Larger, but not a reduced picture.
            (300, sub_ifd(0, OTHER, 150)),
            (OTHER, jpeg(150)),
            (WANTED, jpeg(90)),
        ]);
        assert_found(&source, FormatHint::NEF, &jpeg(90));
    }

    #[test]
    fn a_cr2_gives_the_strip_of_its_first_ifd() {
        let strip = |length| {
            file(&[
                (0, tiff_header()),
                (
                    8,
                    ifd(&[
                        (STRIP_OFFSETS, LONG, 1, WANTED as u32),
                        (STRIP_BYTE_COUNTS, LONG, 1, length),
                    ]),
                ),
                (WANTED, jpeg(90)),
            ])
        };
        assert_found(&strip(90), FormatHint::CR2, &jpeg(90));
        // A strip that runs past the end of the file.
        assert_eq!(embedded_jpeg(&strip(500), FormatHint::CR2), None);
    }

    #[test]
    fn an_rw2_gives_the_value_of_its_jpeg_tag() {
        let entry = (PANASONIC_JPEG, BYTES, 90, WANTED as u32);
        let source = file(&[(0, tiff_header()), (8, ifd(&[entry])), (WANTED, jpeg(90))]);
        assert_found(&source, FormatHint::RW2, &jpeg(90));
    }

    #[test]
    fn a_raf_gives_what_its_header_points_at() {
        let range = [WANTED as u32, 90].map(u32::to_be_bytes).concat();
        let source = file(&[(84, range), (WANTED, jpeg(90))]);
        assert_found(&source, FormatHint::RAF, &jpeg(90));
    }

    /// A box of an ISO media file.
    fn media_box(kind: &str, content: &[u8]) -> Vec<u8> {
        let size = (content.len() + 8) as u32;
        [&size.to_be_bytes()[..], kind.as_bytes(), content].concat()
    }

    fn cr3(media: Vec<u8>) -> RawSource {
        let zeros = |kind, length| media_box(kind, &vec![0; length]);
        let track = |offset: usize, length: u32| {
            let offsets = [
                &[0, 0, 0, 0, 0, 0, 0, 1][..],
                &(offset as u64).to_be_bytes(),
            ];
            let sizes = [
                &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1][..],
                &length.to_be_bytes(),
            ];
            let samples = [
                zeros("stsd", 8),
                zeros("stts", 8),
                zeros("stsc", 8),
                media_box("stsz", &sizes.concat()),
                media_box("co64", &offsets.concat()),
            ];
            let information = [zeros("dinf", 0), media_box("stbl", &samples.concat())];
            let media = [
                zeros("mdhd", 24),
                zeros("hdlr", 4),
                media_box("minf", &information.concat()),
            ];
            let track = [zeros("tkhd", 4), media_box("mdia", &media.concat())];
            media_box("trak", &track.concat())
        };
        // The second track is the smaller picture.
        let movie = [zeros("mvhd", 100), track(WANTED, 90), track(OTHER, 40)];
        let boxes = [
            media_box("ftyp", b"crx \0\0\0\x01crx "),
            media_box("moov", &movie.concat()),
        ]
        .concat();
        let rest = media_box("mdat", &vec![0; 2000 - boxes.len() - 8]);
        let mut bytes = [boxes, rest].concat();
        let (offset, end) = (WANTED, WANTED + media.len());
        bytes[offset..end].copy_from_slice(&media);
        RawSource::new_from_slice(&bytes)
    }

    #[test]
    fn a_cr3_gives_the_first_track_if_that_is_a_jpeg() {
        assert_found(&cr3(jpeg(90)), FormatHint::CR3, &jpeg(90));
        // The preview of HDR PQ files is a HEIF picture.
        assert_eq!(embedded_jpeg(&cr3(vec![7; 90]), FormatHint::CR3), None);
    }

    #[test]
    fn other_formats_and_unreadable_files_are_left_to_the_decoder() {
        let source = file(&[]);
        for format_hint in [
            FormatHint::NEF,
            FormatHint::CR2,
            FormatHint::CR3,
            FormatHint::RAF,
            FormatHint::RW2,
            FormatHint::DNG,
        ] {
            assert_eq!(embedded_jpeg(&source, format_hint), None);
        }
    }
}
