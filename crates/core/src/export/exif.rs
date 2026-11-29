//! Capture metadata (a "safe" EXIF subset) written with exported files.

use rohditor_raw::{RationalValue, RawFileInfo};

pub(super) fn align_to_four(data: &mut Vec<u8>) {
    while !data.len().is_multiple_of(4) {
        data.push(0);
    }
}

/// The capture fields written with an export, independent of how they are
/// serialized: a standalone EXIF blob for JPEG and PNG, or entries of the main
/// and Exif directories for TIFF.
#[derive(Debug)]
pub(super) struct SafeMetadata {
    /// Tags of the main (image) directory, without the Exif directory pointer.
    pub(super) ifd0: Vec<TiffField>,
    /// Tags of the Exif sub-directory.
    pub(super) exif: Vec<TiffField>,
}

impl SafeMetadata {
    pub(super) fn new(source: &RawFileInfo, width: u32, height: u32) -> Self {
        let software = format!("Rohditor {}", env!("CARGO_PKG_VERSION"));
        let mut ifd0 = Vec::new();
        push_ascii(&mut ifd0, 0x010f, &source.make);
        push_ascii(&mut ifd0, 0x0110, &source.model);
        ifd0.push(TiffField::inline_short(0x0112, 1));
        push_ascii(&mut ifd0, 0x0131, &software);

        let mut exif = Vec::new();
        if let Some(value) = source.capture.exposure_time.filter(valid_rational) {
            exif.push(TiffField::rational(0x829a, value));
        }
        if let Some(value) = source.capture.aperture.filter(valid_rational) {
            exif.push(TiffField::rational(0x829d, value));
        }
        if let Some(value) = source
            .capture
            .iso
            .and_then(|value| u16::try_from(value).ok())
        {
            exif.push(TiffField::inline_short(0x8827, value));
        }
        if let Some(value) = source
            .capture
            .captured_at
            .as_deref()
            .and_then(exif_datetime)
        {
            push_ascii(&mut exif, 0x9003, &value);
        }
        exif.push(TiffField::undefined(0x9000, b"0232"));
        if let Some(value) = source.capture.focal_length.filter(valid_rational) {
            exif.push(TiffField::rational(0x920a, value));
        }
        exif.push(TiffField::inline_short(0xa001, 1));
        exif.push(TiffField::inline_long(0xa002, width));
        exif.push(TiffField::inline_long(0xa003, height));
        if let Some(value) = source.capture.lens_make.as_deref() {
            push_ascii(&mut exif, 0xa433, value);
        }
        if let Some(value) = source.capture.lens_model.as_deref() {
            push_ascii(&mut exif, 0xa434, value);
        }
        Self { ifd0, exif }
    }

    /// A little-endian TIFF structure holding the fields, the form JPEG and PNG
    /// encoders embed as EXIF.
    pub(super) fn to_exif_blob(&self) -> Vec<u8> {
        const TYPE_LONG: u16 = 4;

        let ifd0_count = self.ifd0.len() + 1;
        let mut output = b"II\x2a\0\x08\0\0\0".to_vec();
        let ifd0_offset = output.len();
        output.resize(ifd0_offset + ifd_size(ifd0_count), 0);
        let mut ifd0_entries = self
            .ifd0
            .iter()
            .map(|field| field.materialize(&mut output))
            .collect::<Vec<_>>();
        align_to_four(&mut output);
        let exif_ifd_offset = output.len() as u32;
        ifd0_entries.push(TiffEntry {
            tag: 0x8769,
            field_type: TYPE_LONG,
            count: 1,
            value: exif_ifd_offset,
        });

        let exif_ifd_start = output.len();
        output.resize(exif_ifd_start + ifd_size(self.exif.len()), 0);
        let exif_entries = self
            .exif
            .iter()
            .map(|field| field.materialize(&mut output))
            .collect::<Vec<_>>();
        write_ifd(&mut output, ifd0_offset, ifd0_entries);
        write_ifd(&mut output, exif_ifd_start, exif_entries);
        output
    }
}

fn valid_rational(value: &RationalValue) -> bool {
    value.denominator != 0
}

fn exif_datetime(value: &str) -> Option<String> {
    let candidate = value.get(..19)?;
    let bytes = candidate.as_bytes();
    let valid_digits = [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18]
        .into_iter()
        .all(|index| bytes[index].is_ascii_digit());
    let valid_separators = matches!(bytes[4], b':' | b'-')
        && bytes[7] == bytes[4]
        && bytes[10] == b' '
        && bytes[13] == b':'
        && bytes[16] == b':';
    if !valid_digits || !valid_separators {
        return None;
    }
    let mut normalized = candidate.to_owned();
    normalized.replace_range(4..5, ":");
    normalized.replace_range(7..8, ":");
    Some(normalized)
}

fn push_ascii(fields: &mut Vec<TiffField>, tag: u16, value: &str) {
    let sanitized = value
        .chars()
        .filter_map(|character| match character {
            ' '..='~' => Some(character as u8),
            '\0'..='\u{1f}' | '\u{7f}' => None,
            _ => Some(b'?'),
        })
        .take(255)
        .collect::<Vec<_>>();
    if !sanitized.is_empty() {
        let mut terminated = sanitized;
        terminated.push(0);
        fields.push(TiffField {
            tag,
            field_type: 2,
            count: terminated.len() as u32,
            bytes: terminated,
        });
    }
}

fn ifd_size(entry_count: usize) -> usize {
    2 + entry_count * 12 + 4
}

#[derive(Debug, Clone)]
pub(super) struct TiffField {
    pub(super) tag: u16,
    pub(super) field_type: u16,
    pub(super) bytes: Vec<u8>,
    count: u32,
}

impl TiffField {
    fn inline_short(tag: u16, value: u16) -> Self {
        Self {
            tag,
            field_type: 3,
            count: 1,
            bytes: value.to_le_bytes().to_vec(),
        }
    }

    fn inline_long(tag: u16, value: u32) -> Self {
        Self {
            tag,
            field_type: 4,
            count: 1,
            bytes: value.to_le_bytes().to_vec(),
        }
    }

    fn rational(tag: u16, value: RationalValue) -> Self {
        let mut bytes = value.numerator.to_le_bytes().to_vec();
        bytes.extend_from_slice(&value.denominator.to_le_bytes());
        Self {
            tag,
            field_type: 5,
            count: 1,
            bytes,
        }
    }

    fn undefined(tag: u16, value: &[u8]) -> Self {
        Self {
            tag,
            field_type: 7,
            count: value.len() as u32,
            bytes: value.to_vec(),
        }
    }

    fn materialize(&self, output: &mut Vec<u8>) -> TiffEntry {
        let value = if self.bytes.len() <= 4 {
            let mut inline = [0_u8; 4];
            inline[..self.bytes.len()].copy_from_slice(&self.bytes);
            u32::from_le_bytes(inline)
        } else {
            if !output.len().is_multiple_of(2) {
                output.push(0);
            }
            let offset = output.len() as u32;
            output.extend_from_slice(&self.bytes);
            offset
        };
        TiffEntry {
            tag: self.tag,
            field_type: self.field_type,
            count: self.count,
            value,
        }
    }
}

#[derive(Debug)]
struct TiffEntry {
    tag: u16,
    field_type: u16,
    count: u32,
    value: u32,
}

fn write_ifd(output: &mut [u8], offset: usize, mut entries: Vec<TiffEntry>) {
    entries.sort_by_key(|entry| entry.tag);
    output[offset..offset + 2].copy_from_slice(&(entries.len() as u16).to_le_bytes());
    for (index, entry) in entries.into_iter().enumerate() {
        let start = offset + 2 + index * 12;
        output[start..start + 2].copy_from_slice(&entry.tag.to_le_bytes());
        output[start + 2..start + 4].copy_from_slice(&entry.field_type.to_le_bytes());
        output[start + 4..start + 8].copy_from_slice(&entry.count.to_le_bytes());
        output[start + 8..start + 12].copy_from_slice(&entry.value.to_le_bytes());
    }
    let next_ifd = offset
        + 2
        + 12 * output[offset..offset + 2]
            .try_into()
            .map(u16::from_le_bytes)
            .map(usize::from)
            .expect("IFD entry count is present");
    output[next_ifd..next_ifd + 4].fill(0);
}

#[cfg(test)]
mod tests {
    use super::exif_datetime;

    #[test]
    fn exif_dates_are_normalized_and_invalid_dates_are_omitted() {
        assert_eq!(
            exif_datetime("2026-08-29 12:34:56+02:00").as_deref(),
            Some("2026:08:29 12:34:56")
        );
        assert_eq!(
            exif_datetime("2026:08:29 12:34:56").as_deref(),
            Some("2026:08:29 12:34:56")
        );
        assert_eq!(exif_datetime("not a date"), None);
    }
}
