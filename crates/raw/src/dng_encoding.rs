//! DNG encodings `rawler` decodes without an error but wrongly: refused as
//! unsupported, so they never develop to garbage.
//!
//! - Lossless JPEG with restart markers (Samsung Expert RAW): `rawler` ignores
//!   the markers, so every row after the first restart interval is noise.
//! - Tone curves in the opcode lists (MapTable, MapPolynomial; Adobe's lossy
//!   DNGs store gamma-encoded data and linearize it this way): `rawler` does
//!   not run opcodes, so the data would be treated as linear.

use rawler::decoders::{Decoder, FormatHint, WellKnownIFD};
use rawler::formats::tiff::{IFD, Value};
use rawler::rawsource::RawSource;
use rawler::tags::{DngTag, TiffCommonTag};

/// TIFF compression code of lossless JPEG.
const LOSSLESS_JPEG: u32 = 7;
/// The JPEG header lies at the start of the first strip or tile; this is far
/// more than its tables need.
const HEADER_BYTES: u64 = 64 * 1024;
/// DNG opcode ids that change sample values by a curve.
const MAP_TABLE: u32 = 7;
const MAP_POLYNOMIAL: u32 = 8;

/// Why this DNG's raw data cannot be decoded correctly, if it cannot.
pub(crate) fn unsupported_encoding(decoder: &dyn Decoder, source: &RawSource) -> Option<String> {
    if decoder.format_hint() != FormatHint::DNG {
        return None;
    }
    let ifd = decoder.ifd(WellKnownIFD::Raw).ok()??;
    if [DngTag::OpcodeList1, DngTag::OpcodeList2]
        .into_iter()
        .filter_map(|tag| match &ifd.get_entry(tag)?.value {
            Value::Undefined(bytes) => Some(bytes.as_slice()),
            _ => None,
        })
        .any(has_tone_curve)
    {
        return Some(
            "stores its data with a tone curve (a DNG MapTable or MapPolynomial opcode, as in \
             Adobe's lossy DNGs), which the decoder does not apply"
                .to_owned(),
        );
    }
    let compression = ifd
        .get_entry(TiffCommonTag::Compression)?
        .value
        .force_u32(0);
    if compression == LOSSLESS_JPEG && first_segment(&ifd, source).is_some_and(has_restart_interval)
    {
        return Some(
            "uses lossless JPEG with restart markers (as Samsung Expert RAW does), which the \
             decoder cannot read yet"
                .to_owned(),
        );
    }
    None
}

/// The start of the first strip or tile of the raw image.
fn first_segment<'a>(ifd: &IFD, source: &'a RawSource) -> Option<&'a [u8]> {
    let (offsets, counts) = match ifd.get_entry(TiffCommonTag::TileOffsets) {
        Some(offsets) => (offsets, ifd.get_entry(TiffCommonTag::TileByteCounts)?),
        None => (
            ifd.get_entry(TiffCommonTag::StripOffsets)?,
            ifd.get_entry(TiffCommonTag::StripByteCounts)?,
        ),
    };
    let offset = u64::from(offsets.value.force_u32(0));
    let length = u64::from(counts.value.force_u32(0)).min(HEADER_BYTES);
    source.subview(offset, length).ok()
}

/// Whether a JPEG stream declares a restart interval before its scan.
fn has_restart_interval(jpeg: &[u8]) -> bool {
    const DRI: u8 = 0xDD;
    const SOS: u8 = 0xDA;
    // Skip SOI, then walk the marker segments up to the start of the scan.
    let mut position = 2;
    while let Some(&[0xFF, marker, high, low]) = jpeg.get(position..position + 4) {
        let length = usize::from(u16::from_be_bytes([high, low]));
        match marker {
            DRI => {
                return jpeg
                    .get(position + 4..position + 6)
                    .is_some_and(|interval| interval != [0, 0]);
            }
            SOS => return false,
            _ => position += 2 + length,
        }
    }
    false
}

/// Whether a DNG opcode list (big-endian: a count, then id, version, flags,
/// parameter size and parameters per opcode) maps values through a curve.
fn has_tone_curve(list: &[u8]) -> bool {
    let word = |at: usize| {
        list.get(at..at + 4)
            .map(|bytes| u32::from_be_bytes(bytes.try_into().expect("four bytes")))
    };
    let Some(count) = word(0) else {
        return false;
    };
    let mut position = 4;
    for _ in 0..count {
        let (Some(id), Some(size)) = (word(position), word(position + 12)) else {
            return false;
        };
        if matches!(id, MAP_TABLE | MAP_POLYNOMIAL) {
            return true;
        }
        position = position.saturating_add(16).saturating_add(size as usize);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opcode_list(ids: &[u32]) -> Vec<u8> {
        let mut list = (ids.len() as u32).to_be_bytes().to_vec();
        for (index, &id) in ids.iter().enumerate() {
            let parameters = vec![0xAB; 4 * (index + 1)];
            for word in [id, 3, 0, parameters.len() as u32] {
                list.extend(word.to_be_bytes());
            }
            list.extend(parameters);
        }
        list
    }

    #[test]
    fn only_map_opcodes_count_as_tone_curves() {
        // GainMap (9) and WarpRectilinear (1) leave the tone alone.
        assert!(!has_tone_curve(&opcode_list(&[9, 1])));
        assert!(has_tone_curve(&opcode_list(&[9, MAP_POLYNOMIAL])));
        assert!(has_tone_curve(&opcode_list(&[MAP_TABLE])));
        assert!(!has_tone_curve(&[]));
        // A truncated list is not read past its end.
        let truncated = opcode_list(&[9, MAP_TABLE]);
        assert!(!has_tone_curve(&truncated[..20]));
    }

    #[test]
    fn a_restart_interval_before_the_scan_is_found() {
        let soi = [0xFF, 0xD8];
        let sof3 = [0xFF, 0xC3, 0x00, 0x05, 0x0C, 0x00, 0x01];
        let sos = [0xFF, 0xDA, 0x00, 0x02];
        let dri = |interval: u16| {
            let mut segment = vec![0xFF, 0xDD, 0x00, 0x04];
            segment.extend(interval.to_be_bytes());
            segment
        };
        let stream = |segments: &[&[u8]]| segments.concat();

        assert!(has_restart_interval(&stream(&[
            &soi,
            &sof3,
            &dri(0xE400),
            &sos
        ])));
        assert!(!has_restart_interval(&stream(&[
            &soi,
            &sof3,
            &dri(0),
            &sos
        ])));
        assert!(!has_restart_interval(&stream(&[
            &soi,
            &sof3,
            &sos,
            &dri(16)
        ])));
        assert!(!has_restart_interval(&stream(&[&soi, &sof3])));
    }
}
