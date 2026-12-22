//! PNG chunk framing for metadata that the encoder cannot write itself.

use super::ExportError;

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Signature, length, type, the 13 IHDR bytes and its CRC.
const IHDR_END: usize = 8 + 4 + 4 + 13 + 4;
const CHUNK_OVERHEAD: usize = 4 + 4 + 4;
/// Keyword terminator, compression flag and method, and empty language and translated keyword.
const XMP_PREFIX: &[u8] = b"XML:com.adobe.xmp\0\0\0\0\0";

/// Return `png` with one uncompressed XMP `iTXt` chunk immediately after `IHDR`.
pub(super) fn insert_xmp(png: &[u8], packet: &str) -> Result<Vec<u8>, ExportError> {
    validate_ihdr(png)?;
    let data_length = packet
        .len()
        .checked_add(XMP_PREFIX.len())
        .ok_or_else(|| chunk_error("XMP metadata is too large for a PNG chunk"))?;
    let length = u32::try_from(data_length).map_err(|_| {
        chunk_error(format!(
            "XMP metadata needs {data_length} bytes, more than a PNG chunk holds"
        ))
    })?;
    let chunk_length = data_length
        .checked_add(CHUNK_OVERHEAD)
        .ok_or_else(|| chunk_error("XMP metadata is too large for a PNG chunk"))?;
    let output_length = png
        .len()
        .checked_add(chunk_length)
        .ok_or_else(|| chunk_error("XMP metadata is too large for this PNG"))?;

    let mut output = Vec::with_capacity(output_length);
    output.extend_from_slice(&png[..IHDR_END]);
    output.extend_from_slice(&length.to_be_bytes());
    output.extend_from_slice(b"iTXt");
    output.extend_from_slice(XMP_PREFIX);
    output.extend_from_slice(packet.as_bytes());

    let mut crc = crc32fast::Hasher::new();
    crc.update(b"iTXt");
    crc.update(XMP_PREFIX);
    crc.update(packet.as_bytes());
    output.extend_from_slice(&crc.finalize().to_be_bytes());
    output.extend_from_slice(&png[IHDR_END..]);
    Ok(output)
}

fn validate_ihdr(png: &[u8]) -> Result<(), ExportError> {
    let ihdr_length = png
        .get(8..12)
        .and_then(|bytes| bytes.try_into().ok())
        .map(u32::from_be_bytes);
    if png.get(..8) != Some(PNG_SIGNATURE)
        || ihdr_length != Some(13)
        || png.get(12..16) != Some(b"IHDR".as_slice())
        || png.len() < IHDR_END
    {
        return Err(chunk_error(
            "encoder output does not start with a complete PNG IHDR chunk",
        ));
    }
    Ok(())
}

fn chunk_error(reason: impl Into<String>) -> ExportError {
    ExportError::MetadataConfiguration {
        format: "PNG",
        reason: reason.into(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn png_header() -> Vec<u8> {
        let mut png = PNG_SIGNATURE.to_vec();
        png.extend_from_slice(&13_u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&[0; 13]);
        png.extend_from_slice(&[0; 4]);
        png.extend_from_slice(b"remaining chunks");
        png
    }

    #[test]
    fn inserts_an_uncompressed_xmp_chunk_without_changing_the_other_bytes() {
        let png = png_header();
        let packet = "Zürich";
        let output = insert_xmp(&png, packet).unwrap();
        assert_eq!(&output[..IHDR_END], &png[..IHDR_END]);
        assert_eq!(
            &output[output.len() - (png.len() - IHDR_END)..],
            &png[IHDR_END..]
        );

        let length =
            u32::from_be_bytes(output[IHDR_END..IHDR_END + 4].try_into().unwrap()) as usize;
        assert_eq!(length, XMP_PREFIX.len() + packet.len());
        assert_eq!(&output[IHDR_END + 4..IHDR_END + 8], b"iTXt");
        let data = IHDR_END + 8;
        assert_eq!(&output[data..data + XMP_PREFIX.len()], XMP_PREFIX);
        assert_eq!(
            &output[data + XMP_PREFIX.len()..data + length],
            packet.as_bytes()
        );
        let crc_offset = data + length;
        let expected_crc = crc32fast::hash(&output[IHDR_END + 4..crc_offset]);
        assert_eq!(
            &output[crc_offset..crc_offset + 4],
            &expected_crc.to_be_bytes()
        );
    }

    #[test]
    fn rejects_a_malformed_png_header() {
        assert!(insert_xmp(b"not a PNG", "x").is_err());

        let mut truncated = png_header();
        truncated.truncate(IHDR_END - 1);
        assert!(insert_xmp(&truncated, "x").is_err());

        let mut wrong_length = png_header();
        wrong_length[8..12].copy_from_slice(&12_u32.to_be_bytes());
        assert!(insert_xmp(&wrong_length, "x").is_err());

        let mut wrong_type = png_header();
        wrong_type[12..16].copy_from_slice(b"IDAT");
        assert!(insert_xmp(&wrong_type, "x").is_err());
    }
}
