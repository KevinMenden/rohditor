//! The Multi-Picture Format (CIPA DC-007) APP2 index that tells readers where the gain-map
//! JPEG starts after the primary image.
//!
//! The payload is a big-endian TIFF structure: header, one MP Index IFD with three entries
//! (MPFVersion, NumberOfImages, MPEntry) and the two 16-byte MP entries. MP entry offsets are
//! relative to the TIFF header, which starts right after the `MPF\0` signature; the primary
//! image's own entry has offset 0 by definition.

use super::assembly_error;
use super::segments::{APP2, app_segment};
use crate::ExportError;

const SIGNATURE: &[u8] = b"MPF\0";
/// Marker, length and signature in front of the TIFF header.
pub(super) const HEADER_LEN: usize = 2 + 2 + SIGNATURE.len();
const IFD_OFFSET: u32 = 8;
const ENTRY_COUNT: u16 = 3;
/// TIFF header (8) + entry count (2) + three IFD entries (36) + next-IFD offset (4).
const MP_ENTRIES_OFFSET: u32 = 8 + 2 + 12 * ENTRY_COUNT as u32 + 4;
const MP_ENTRY_LEN: u32 = 16;
/// The whole segment, fixed because the image count is fixed.
pub(super) const SEGMENT_LEN: usize = HEADER_LEN + MP_ENTRIES_OFFSET as usize + 32;

const TYPE_LONG: u16 = 4;
const TYPE_UNDEFINED: u16 = 7;
/// Image attribute of the primary image: JPEG data, "Baseline MP Primary Image" type.
const PRIMARY_ATTRIBUTE: u32 = 0x0003_0000;
/// The gain map: plain JPEG data with no MP type (as libultrahdr writes it).
const SECONDARY_ATTRIBUTE: u32 = 0;

/// The MPF segment for a primary image of `primary_size` bytes (MPF segment included) followed
/// by a `secondary_size`-byte image starting `secondary_offset` bytes after the TIFF header.
pub(super) fn segment(
    primary_size: usize,
    secondary_size: usize,
    secondary_offset: usize,
) -> Result<Vec<u8>, ExportError> {
    let to_u32 = |value: usize| {
        u32::try_from(value)
            .map_err(|_| assembly_error("a gain-map JPEG must stay below 4 GiB for its MPF index"))
    };
    let mut payload = Vec::with_capacity(SEGMENT_LEN - HEADER_LEN);
    payload.extend_from_slice(b"MM\0\x2A");
    payload.extend_from_slice(&IFD_OFFSET.to_be_bytes());
    payload.extend_from_slice(&ENTRY_COUNT.to_be_bytes());
    push_entry(
        &mut payload,
        0xB000,
        TYPE_UNDEFINED,
        4,
        u32::from_be_bytes(*b"0100"),
    );
    push_entry(&mut payload, 0xB001, TYPE_LONG, 1, 2);
    push_entry(
        &mut payload,
        0xB002,
        TYPE_UNDEFINED,
        2 * MP_ENTRY_LEN,
        MP_ENTRIES_OFFSET,
    );
    payload.extend_from_slice(&0_u32.to_be_bytes()); // no next IFD
    push_mp_entry(&mut payload, PRIMARY_ATTRIBUTE, to_u32(primary_size)?, 0);
    push_mp_entry(
        &mut payload,
        SECONDARY_ATTRIBUTE,
        to_u32(secondary_size)?,
        to_u32(secondary_offset)?,
    );
    let segment = app_segment(APP2, SIGNATURE, &payload)?;
    debug_assert_eq!(segment.len(), SEGMENT_LEN);
    Ok(segment)
}

fn push_entry(out: &mut Vec<u8>, tag: u16, kind: u16, count: u32, value: u32) {
    out.extend_from_slice(&tag.to_be_bytes());
    out.extend_from_slice(&kind.to_be_bytes());
    out.extend_from_slice(&count.to_be_bytes());
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_mp_entry(out: &mut Vec<u8>, attribute: u32, size: u32, offset: u32) {
    out.extend_from_slice(&attribute.to_be_bytes());
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(&offset.to_be_bytes());
    out.extend_from_slice(&[0; 4]); // no dependent images
}

/// Reads `(size, offset)` of both MP entries back from a segment; for tests.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(super) fn read_entries(segment: &[u8]) -> [(u32, u32); 2] {
    let tiff = &segment[HEADER_LEN..];
    let be = |at: usize| u32::from_be_bytes(tiff[at..at + 4].try_into().unwrap());
    let entries = MP_ENTRIES_OFFSET as usize;
    [
        (be(entries + 4), be(entries + 8)),
        (be(entries + 20), be(entries + 24)),
    ]
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn writes_the_index_layout() {
        let segment = segment(5000, 700, 4900).unwrap();
        assert_eq!(segment.len(), 90);
        assert_eq!(segment[..8], [0xFF, 0xE2, 0, 88, b'M', b'P', b'F', 0]);
        let tiff = &segment[HEADER_LEN..];
        assert_eq!(tiff[..8], *b"MM\0\x2A\0\0\0\x08");
        assert_eq!(tiff[8..10], [0, 3]);
        // MPFVersion "0100", NumberOfImages 2, MPEntry pointing at offset 50.
        assert_eq!(
            tiff[10..22],
            [0xB0, 0, 0, 7, 0, 0, 0, 4, b'0', b'1', b'0', b'0']
        );
        assert_eq!(tiff[22..34], [0xB0, 1, 0, 4, 0, 0, 0, 1, 0, 0, 0, 2]);
        assert_eq!(tiff[34..46], [0xB0, 2, 0, 7, 0, 0, 0, 32, 0, 0, 0, 50]);
        assert_eq!(tiff[50..54], [0, 3, 0, 0]);
        assert_eq!(read_entries(&segment), [(5000, 0), (700, 4900)]);
    }

    #[test]
    fn rejects_files_beyond_four_gibibytes() {
        assert!(segment(usize::MAX, 1, 1).is_err());
    }
}
