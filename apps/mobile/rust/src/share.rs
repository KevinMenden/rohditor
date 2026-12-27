//! The JPEG of the open photo that is handed to other apps.

use std::io;
use std::path::{Path, PathBuf};

use image::ImageError;
use rohditor_sidecar::{PhotoId, write_transactionally};

use crate::jpeg;
use crate::open_photo::{OpenPhoto, PhotoError};

const JPEG_QUALITY: u8 = 90;

#[derive(Debug, thiserror::Error)]
pub(crate) enum ShareError {
    #[error(transparent)]
    Photo(#[from] PhotoError),
    #[error("could not encode the photo: {0}")]
    Encode(#[from] ImageError),
    #[error("could not store the photo: {0}")]
    Io(#[from] io::Error),
}

/// Write `photo` with its current edit, as large as it gets, into `folder` and return the file.
pub(crate) fn write(photo: &OpenPhoto, folder: &Path) -> Result<PathBuf, ShareError> {
    let path = folder.join(file_name(photo.id())?);
    let (width, height) = photo.dimensions();
    let image = photo.render_rgb(width.max(height))?;
    write_transactionally(&path, &jpeg::encode(&image, JPEG_QUALITY)?)?;
    Ok(path)
}

/// The name that the receiver sees, like that of a desktop export.
fn file_name(id: &PhotoId) -> Result<String, PhotoError> {
    let stem = id.path().file_stem().ok_or(PhotoError::NoFileName)?;
    let stem = stem.to_string_lossy();
    Ok(match id.copy() {
        Some(copy) => format!("{stem}-copy-{copy}.jpg"),
        None => format!("{stem}.jpg"),
    })
}

#[cfg(test)]
mod tests {
    use image::{ImageDecoder, ImageReader};
    use rohditor_core::icc_profile;
    use rohditor_image::DisplayColorSpace;

    use super::*;
    use crate::api::Adjustment;
    use crate::test_support::{HEIGHT, WIDTH, write_smart_preview};

    fn mean(path: &Path) -> f64 {
        let pixels = image::open(path).expect("a JPEG").into_rgb8().into_raw();
        pixels.iter().map(|&byte| f64::from(byte)).sum::<f64>() / pixels.len() as f64
    }

    #[test]
    fn a_shared_photo_has_the_unsaved_edit_the_full_size_and_a_color_profile() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let shared = folder.path().join("shared");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let photo = OpenPhoto::load(&id).expect("open");

        let path = write(&photo, &shared).expect("share");
        assert_eq!(path, shared.join("a.jpg"));
        let reader = ImageReader::open(&path).expect("open");
        let mut decoder = reader.into_decoder().expect("a JPEG");
        // The test photo is turned by 90 degrees.
        assert_eq!(decoder.dimensions(), (HEIGHT as u32, WIDTH as u32));
        assert_eq!(
            decoder.icc_profile().expect("read"),
            Some(icc_profile(DisplayColorSpace::SRGB))
        );

        let before = mean(&path);
        photo.drag(Adjustment::Exposure, 1.0);
        assert_eq!(write(&photo, &shared).expect("share again"), path);
        assert!(mean(&path) > before + 5.0);
    }

    #[test]
    fn a_virtual_copy_has_a_file_name_of_its_own() {
        let id = PhotoId::from_copy("/photos/a.b.ARW", Some(2));
        assert_eq!(file_name(&id).expect("name"), "a.b-copy-2.jpg");
    }
}
