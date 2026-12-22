//! JPEG marker-segment framing and splicing, just enough to add APPn segments (XMP, gain-map
//! metadata) to the output of an encoder.

use super::ExportError;

pub(super) const APP1: u8 = 0xE1;
pub(super) const APP2: u8 = 0xE2;
/// Start of image.
pub(super) const SOI: [u8; 2] = [0xFF, 0xD8];

/// Identifier of an XMP packet in APP1.
pub(super) const XMP_SIGNATURE: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
/// Identifier of ISO 21496-1 gain-map metadata in APP2.
pub(super) const ISO_SIGNATURE: &[u8] = b"urn:iso:std:iso:ts:21496:-1\0";

/// One `FF <marker> <length> <signature> <payload>` segment.
pub(super) fn app_segment(
    marker: u8,
    signature: &[u8],
    payload: &[u8],
) -> Result<Vec<u8>, ExportError> {
    // The length field counts itself, but not the two marker bytes.
    let length = 2 + signature.len() + payload.len();
    let length = u16::try_from(length)
        .map_err(|_| segment_error(format!("a {length}-byte APP segment is too long")))?;
    let mut segment = Vec::with_capacity(usize::from(length) + 2);
    segment.extend_from_slice(&[0xFF, marker]);
    segment.extend_from_slice(&length.to_be_bytes());
    segment.extend_from_slice(signature);
    segment.extend_from_slice(payload);
    Ok(segment)
}

/// The APP1 segment of an XMP packet. JPEG readers expect all of it in one segment, so the
/// text must fit.
pub(super) fn xmp_segment(packet: &str) -> Result<Vec<u8>, ExportError> {
    app_segment(APP1, XMP_SIGNATURE, packet.as_bytes()).map_err(|_| {
        segment_error(format!(
            "the title, caption and keywords need {} bytes, more than the 64 KB a JPEG holds",
            packet.len()
        ))
    })
}

/// Offset just after the APPn segments that follow SOI (JFIF, ICC, EXIF), where further APPn
/// segments can go without displacing the ones readers expect first.
pub(super) fn app_insertion_point(jpeg: &[u8]) -> Result<usize, ExportError> {
    if !jpeg.starts_with(&SOI) {
        return Err(segment_error("encoder output does not start with SOI"));
    }
    let mut position = SOI.len();
    loop {
        let Some(&[0xFF, marker, high, low]) = jpeg.get(position..position + 4) else {
            return Err(segment_error("encoder output ends inside its header"));
        };
        if !(0xE0..=0xEF).contains(&marker) {
            return Ok(position);
        }
        position += 2 + usize::from(u16::from_be_bytes([high, low]));
    }
}

/// `jpeg` with `segments` inserted at `position`.
pub(super) fn insert(jpeg: &[u8], position: usize, segments: &[&[u8]]) -> Vec<u8> {
    let extra: usize = segments.iter().map(|segment| segment.len()).sum();
    let mut out = Vec::with_capacity(jpeg.len() + extra);
    out.extend_from_slice(&jpeg[..position]);
    for segment in segments {
        out.extend_from_slice(segment);
    }
    out.extend_from_slice(&jpeg[position..]);
    out
}

fn segment_error(reason: impl Into<String>) -> ExportError {
    ExportError::MetadataConfiguration {
        format: "JPEG",
        reason: reason.into(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn frames_the_length_without_the_marker() {
        let segment = app_segment(APP2, b"AB\0", &[7, 8]).unwrap();
        assert_eq!(segment, [0xFF, 0xE2, 0, 7, b'A', b'B', 0, 7, 8]);
        assert!(app_segment(APP1, b"", &vec![0; 65_534]).is_err());
        let error = xmp_segment(&"x".repeat(70_000)).unwrap_err().to_string();
        assert!(error.contains("70000 bytes"), "{error}");
    }

    #[test]
    fn inserts_after_the_leading_app_segments() {
        let jpeg = [
            0xFF, 0xD8, // SOI
            0xFF, 0xE0, 0, 4, 1, 2, // APP0
            0xFF, 0xE2, 0, 3, 9, // APP2
            0xFF, 0xDB, 0, 2, // DQT
        ];
        let position = app_insertion_point(&jpeg).unwrap();
        assert_eq!(position, 13);
        let out = insert(&jpeg, position, &[&[0xAA], &[0xBB, 0xCC]]);
        assert_eq!(out[13..16], [0xAA, 0xBB, 0xCC]);
        assert_eq!(out[16..], [0xFF, 0xDB, 0, 2]);
    }

    #[test]
    fn rejects_broken_encoder_output() {
        assert!(app_insertion_point(&[0xFF, 0xD9]).is_err());
        assert!(app_insertion_point(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 40]).is_err());
    }
}
