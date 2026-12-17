//! The lens name in the EXIF maker notes of an RW2 file's embedded JPEG.

use std::io::Cursor;

use rawler::formats::tiff::IFD;
use rawler::formats::tiff::reader::{GenericTiffReader, TiffReader as _};
use rawler::tags::ExifTag;

const EXIF_HEADER: &[u8] = b"Exif\0\0";
/// The header of Panasonic's maker notes, in front of their IFD.
const MAKER_NOTE_HEADER: &[u8] = b"Panasonic\0\0\0";
const LENS_TYPE: u16 = 0x0051;
/// What the cameras write instead of a name without (electronic) lens.
const NO_LENS: [&str; 2] = ["NO-LENS", "N/A"];

pub(super) fn lens_model(jpeg: &[u8]) -> Option<String> {
    let start = jpeg
        .windows(EXIF_HEADER.len())
        .position(|window| window == EXIF_HEADER)?
        + EXIF_HEADER.len();
    let exif = &jpeg[start..];
    let tiff = GenericTiffReader::new_with_buffer(exif, 0, 0, None).ok()?;
    let exif_ifd = tiff.find_first_ifd_with_tag(ExifTag::MakerNotes)?;
    let offset = exif_ifd.get_entry(ExifTag::MakerNotes)?.offset()?;
    if !exif.get(offset..)?.starts_with(MAKER_NOTE_HEADER) {
        return None;
    }
    // The offsets in the notes count from the start of the EXIF data.
    let ifd = IFD::new(
        &mut Cursor::new(exif),
        u32::try_from(offset + MAKER_NOTE_HEADER.len()).ok()?,
        0,
        0,
        exif_ifd.endian,
        &[],
    )
    .ok()?;
    lens_name(ifd.get_entry(LENS_TYPE)?.value.as_string()?)
}

/// The name without its padding, unless it says that there is no lens.
fn lens_name(stored: &str) -> Option<String> {
    let name = stored
        .trim_matches(|character: char| character == '\0' || character.is_whitespace())
        .to_owned();
    (!name.is_empty() && !NO_LENS.contains(&name.as_str())).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A little-endian IFD with one entry.
    fn ifd(tag: u16, kind: u16, count: u32, value: u32) -> Vec<u8> {
        let mut bytes = 1_u16.to_le_bytes().to_vec();
        bytes.extend(tag.to_le_bytes());
        bytes.extend(kind.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value.to_le_bytes());
        bytes.extend(0_u32.to_le_bytes());
        bytes
    }

    /// The start of a JPEG whose maker notes hold `name`, with its offset
    /// counted from the EXIF data.
    fn jpeg(name: &[u8]) -> Vec<u8> {
        const IFD_BYTES: u32 = 18;
        let exif_ifd = 8 + IFD_BYTES;
        let notes = exif_ifd + IFD_BYTES;
        let notes_ifd = notes + MAKER_NOTE_HEADER.len() as u32;
        let text = notes_ifd + IFD_BYTES;
        let notes_bytes = text + name.len() as u32 - notes;

        let mut bytes = b"\xff\xd8\xff\xe1\0\0Exif\0\0II*\0\x08\0\0\0".to_vec();
        bytes.extend(ifd(0x8769, 4, 1, exif_ifd));
        bytes.extend(ifd(0x927c, 7, notes_bytes, notes));
        bytes.extend(MAKER_NOTE_HEADER);
        bytes.extend(ifd(LENS_TYPE, 2, name.len() as u32, text));
        bytes.extend(name);
        bytes
    }

    #[test]
    fn the_lens_name_is_read_without_its_padding() {
        assert_eq!(
            lens_model(&jpeg(b"LUMIX G VARIO 14-42/F3.5-5.6 II \0\0")).as_deref(),
            Some("LUMIX G VARIO 14-42/F3.5-5.6 II")
        );
    }

    #[test]
    fn placeholders_and_missing_notes_are_no_lens() {
        assert_eq!(lens_model(&jpeg(b"NO-LENS\0\0\0\0\0")), None);
        assert_eq!(lens_model(&jpeg(b"\0\0\0\0\0\0\0\0")), None);
        assert_eq!(lens_model(b"\xff\xd8\xff\xe1\0\0Exif\0\0II*\0"), None);
        assert_eq!(lens_model(b"\xff\xd8\xff\xdb"), None);
    }
}
