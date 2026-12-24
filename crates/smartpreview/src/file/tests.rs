use std::path::{Path, PathBuf};
use std::{env, fs, process};

use rohditor_image::{LinearRgbImage, LinearRgbSpace};

use super::{
    HEADER_BYTES, decode_smart_preview, encode_smart_preview, read_smart_preview,
    read_smart_preview_metadata, smart_preview_path, write_smart_preview,
};
use crate::test_support::{metadata, synthetic_photo};
use crate::{MAX_LONG_EDGE, SmartPreview, SmartPreviewError};

/// A 3x2 preview whose samples all differ.
fn small_preview() -> SmartPreview {
    let data = (0..18_u8).map(|i| f32::from(i) * 0.125 - 0.25).collect();
    let image = LinearRgbImage::new(3, 2, 9, LinearRgbSpace::CameraNative, data).unwrap();
    SmartPreview::new(image, metadata()).unwrap()
}

/// `bytes` with the metadata text `from` replaced by `to`, and its length corrected.
fn with_metadata(bytes: &[u8], from: &str, to: &str) -> Vec<u8> {
    let length = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let (metadata, pixels) = bytes[HEADER_BYTES..].split_at(length);
    let text = std::str::from_utf8(metadata).unwrap();
    assert!(text.contains(from), "{from} is not in {text}");
    let text = text.replacen(from, to, 1);
    let mut changed = bytes[..HEADER_BYTES].to_vec();
    changed[12..16].copy_from_slice(&(text.len() as u32).to_le_bytes());
    changed.extend(text.as_bytes());
    changed.extend(pixels);
    changed
}

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new(name: &str) -> Self {
        let path = env::temp_dir().join(format!("rohditor-smartpreview-{name}-{}", process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_file_from_before_the_starting_noise_reduction_still_opens() {
    let bytes = encode_smart_preview(&small_preview()).unwrap();
    let older = with_metadata(&bytes, ",\"starting_chroma\":0.35", "");
    let restored = decode_smart_preview(&older).unwrap();
    assert_eq!(restored.metadata().starting_chroma, None);
}

#[test]
fn a_file_round_trips_and_replaces_an_older_one() {
    let directory = TestDirectory::new("round-trip");
    let path = smart_preview_path(&directory.0.join("DSC01.ARW")).unwrap();
    assert_eq!(path, directory.0.join("DSC01.ARW.rohsmart"));
    fs::write(&path, b"older file").unwrap();

    let preview = small_preview();
    write_smart_preview(&path, &preview).unwrap();

    let restored = read_smart_preview(&path).unwrap();
    assert_eq!(restored.metadata(), preview.metadata());
    let image = restored.image();
    assert_eq!((image.width(), image.height()), (3, 2));
    // The compression is lossy; `pixels` tests how close the samples stay.
    assert!((image.pixel(2, 1).unwrap()[0] - preview.image().pixel(2, 1).unwrap()[0]).abs() < 0.1);
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
}

#[test]
fn a_failed_write_leaves_nothing_behind() {
    let directory = TestDirectory::new("failed-write");
    // A directory cannot be replaced by a file, so the final rename fails.
    let path = directory.0.join("taken.rohsmart");
    fs::create_dir(&path).unwrap();

    let error = write_smart_preview(&path, &small_preview()).unwrap_err();

    assert!(matches!(error, SmartPreviewError::Io { .. }));
    assert!(path.is_dir());
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
}

#[test]
fn a_path_without_a_file_name_has_no_smart_preview() {
    assert_eq!(smart_preview_path(Path::new("/")), None);
}

#[test]
fn wrong_magic_and_unknown_versions_are_rejected() {
    let mut bytes = encode_smart_preview(&small_preview()).unwrap();
    bytes[8] = 1;
    assert!(matches!(
        decode_smart_preview(&bytes),
        Err(SmartPreviewError::UnsupportedVersion { found: 1 })
    ));
    bytes[0] = b'r';
    assert!(matches!(
        decode_smart_preview(&bytes),
        Err(SmartPreviewError::WrongMagic)
    ));
}

#[test]
fn oversize_and_wrong_dimensions_are_rejected() {
    let bytes = encode_smart_preview(&small_preview()).unwrap();
    // Unchanged metadata still decodes, so the failures below come from the new dimensions.
    let same = with_metadata(&bytes, "\"width\":3", "\"width\":3");
    assert!(decode_smart_preview(&same).is_ok());

    for width in ["2561", "18446744073709551615"] {
        let oversize = with_metadata(&bytes, "\"width\":3", &format!("\"width\":{width}"));
        assert!(matches!(
            decode_smart_preview(&oversize),
            Err(SmartPreviewError::TooLarge { height: 2, .. })
        ));
    }
    for width in ["0", "2", "4"] {
        let wrong = with_metadata(&bytes, "\"width\":3", &format!("\"width\":{width}"));
        assert!(decode_smart_preview(&wrong).is_err(), "width {width}");
    }
}

#[test]
fn truncated_data_is_rejected_at_every_length() {
    let bytes = encode_smart_preview(&small_preview()).unwrap();
    for length in 0..bytes.len() {
        assert!(
            matches!(
                decode_smart_preview(&bytes[..length]),
                Err(SmartPreviewError::Truncated)
            ),
            "length {length}"
        );
    }
}

#[test]
fn damaged_pixels_and_trailing_data_are_rejected() {
    let bytes = encode_smart_preview(&small_preview()).unwrap();
    let mut damaged = bytes.clone();
    *damaged.last_mut().unwrap() ^= 1;
    let mut trailing = bytes;
    trailing.push(0);
    for bytes in [damaged, trailing] {
        assert!(matches!(
            decode_smart_preview(&bytes),
            Err(SmartPreviewError::Damaged { .. })
        ));
    }
}

#[test]
fn the_metadata_is_read_without_the_pixels() {
    let directory = TestDirectory::new("metadata");
    let path = directory.0.join("photo.ARW.rohsmart");
    let bytes = encode_smart_preview(&small_preview()).unwrap();
    let metadata_end = bytes.len() - pixel_bytes(&bytes);
    fs::write(&path, &bytes[..metadata_end]).unwrap();
    assert_eq!(read_smart_preview_metadata(&path).unwrap(), metadata());

    fs::write(&path, &bytes[..metadata_end - 1]).unwrap();
    assert!(matches!(
        read_smart_preview_metadata(&path),
        Err(SmartPreviewError::Truncated)
    ));
    fs::write(&path, [b'x'; HEADER_BYTES]).unwrap();
    assert!(matches!(
        read_smart_preview_metadata(&path),
        Err(SmartPreviewError::WrongMagic)
    ));
}

/// The length of the pixel data that the header names.
fn pixel_bytes(bytes: &[u8]) -> usize {
    u64::from_le_bytes(bytes[16..24].try_into().unwrap()) as usize
}

/// Large images take other paths through the decoder than small ones, and the square one is the
/// largest that its memory limit must let through.
#[test]
fn full_size_previews_are_small_and_can_be_read() {
    for (width, height) in [(MAX_LONG_EDGE, 1707), (MAX_LONG_EDGE, MAX_LONG_EDGE)] {
        let image = synthetic_photo(width, height);
        let preview = SmartPreview::new(image, metadata()).unwrap();

        let bytes = encode_smart_preview(&preview).unwrap();
        let restored = decode_smart_preview(&bytes).unwrap();

        assert!(bytes.len() < width * height, "{} bytes", bytes.len());
        let image = restored.image();
        assert_eq!((image.width(), image.height()), (width, height));
        // The bright corner, far from the first group of the codestream.
        let (x, y) = (width - 40, 20);
        let (pixel, expected) = (
            image.pixel(x, y).unwrap(),
            preview.image().pixel(x, y).unwrap(),
        );
        for (value, expected) in pixel.iter().zip(expected) {
            assert!((value - expected).abs() < 0.03, "{pixel:?}");
        }
    }
}
