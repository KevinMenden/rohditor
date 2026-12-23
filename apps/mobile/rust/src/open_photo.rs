//! The one photo that is open in the viewer.

use std::time::Instant;

use rohditor_core::{
    CancellationToken, OutputPolicy, PipelineError, render_from_smart_preview,
    smart_preview_dimensions,
};
use rohditor_edit::EditRecipe;
use rohditor_image::{DisplayRgbImage, ImageError, allocate_zeroed_u8};
use rohditor_sidecar::PhotoId;
use rohditor_smartpreview::{
    SmartPreview, SmartPreviewError, read_smart_preview, smart_preview_path,
};

use crate::api::RenderedPhoto;
use crate::library::stored_recipe;

/// Why a photo cannot be shown.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PhotoError {
    #[error("the photo has no file name")]
    NoFileName,
    #[error(transparent)]
    SmartPreview(#[from] SmartPreviewError),
    #[error(transparent)]
    Render(#[from] PipelineError),
    #[error(transparent)]
    Image(#[from] ImageError),
}

/// A decoded smart preview with the edit to show. Dart holds it as an opaque handle.
pub struct OpenPhoto {
    preview: SmartPreview,
    recipe: EditRecipe,
    dimensions: (u32, u32),
}

impl OpenPhoto {
    pub(crate) fn load(id: &PhotoId) -> Result<Self, PhotoError> {
        let path = smart_preview_path(id.path()).ok_or(PhotoError::NoFileName)?;
        let preview = read_smart_preview(&path)?;
        let recipe = stored_recipe(id);
        let (width, height) = smart_preview_dimensions(&preview, &recipe)?;
        Ok(Self {
            preview,
            recipe,
            // A smart preview is at most 2560 pixels long.
            dimensions: (width as u32, height as u32),
        })
    }

    pub(crate) const fn dimensions(&self) -> (u32, u32) {
        self.dimensions
    }

    pub(crate) fn render_rgb(&self, long_edge: u32) -> Result<DisplayRgbImage<u8>, PhotoError> {
        Ok(render_from_smart_preview(
            &self.preview,
            &self.recipe,
            long_edge as usize,
            OutputPolicy::default(),
            &CancellationToken::new(),
        )?)
    }

    pub(crate) fn render_rgba(&self, long_edge: u32) -> Result<RenderedPhoto, PhotoError> {
        let started = Instant::now();
        let image = self.render_rgb(long_edge)?;
        let rgba = to_rgba(&image)?;
        Ok(RenderedPhoto {
            width: image.width() as u32,
            height: image.height() as u32,
            rgba,
            render_micros: u32::try_from(started.elapsed().as_micros()).unwrap_or(u32::MAX),
        })
    }
}

/// Opaque RGBA rows, the layout Flutter draws.
fn to_rgba(image: &DisplayRgbImage<u8>) -> Result<Vec<u8>, ImageError> {
    let row = image.width() * 3;
    // At most 2560 pixels a side, so this cannot overflow.
    let mut rgba = allocate_zeroed_u8(image.width() * image.height() * 4)?;
    let rows = image.data().chunks(image.row_stride());
    for (source, target) in rows.zip(rgba.chunks_exact_mut(image.width() * 4)) {
        let pixels = source[..row].as_chunks::<3>().0;
        for (&[red, green, blue], pixel) in pixels.iter().zip(target.as_chunks_mut::<4>().0) {
            *pixel = [red, green, blue, u8::MAX];
        }
    }
    Ok(rgba)
}

#[cfg(test)]
mod tests {
    use rohditor_core::default_recipe;
    use rohditor_edit::{NormalizedCropRect, WhiteBalance};
    use rohditor_sidecar::save_recipe;

    use super::*;
    use crate::test_support::{HEIGHT, WIDTH, write_smart_preview};

    fn mean(photo: &RenderedPhoto) -> f64 {
        let sum: u64 = photo.rgba.iter().map(|&byte| u64::from(byte)).sum();
        sum as f64 / photo.rgba.len() as f64
    }

    #[test]
    fn a_photo_opens_with_its_saved_edit_and_renders_at_the_asked_size() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let plain = OpenPhoto::load(&id).expect("open");
        // The test photo is turned by 90 degrees.
        let (width, height) = (HEIGHT as u32, WIDTH as u32);
        assert_eq!(plain.dimensions(), (width, height));
        let full = plain.render_rgba(4000).expect("render");
        assert_eq!((full.width, full.height), (width, height));
        assert_eq!(full.rgba.len(), WIDTH * HEIGHT * 4);
        assert!(full.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        let small = plain.render_rgba(height / 2).expect("render");
        assert_eq!((small.width, small.height), (width / 2, height / 2));

        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 1.0;
        recipe.geometry.crop = Some(NormalizedCropRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 0.5,
        });
        save_recipe(&id, &recipe).expect("save");
        let edited = OpenPhoto::load(&id).expect("open");
        assert_eq!(edited.dimensions(), (width, height / 2));
        assert!(mean(&edited.render_rgba(4000).expect("render")) > mean(&full) + 5.0);
    }

    #[test]
    fn an_unedited_photo_has_the_white_balance_of_the_camera() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let unedited = OpenPhoto::load(&id).expect("open");
        let unedited = unedited.render_rgba(4000).expect("render");

        let mut recipe = default_recipe(None);
        recipe.color.white_balance = WhiteBalance::AsShot;
        save_recipe(&id, &recipe).expect("save");
        let as_shot = OpenPhoto::load(&id).expect("open");
        assert_eq!(
            unedited.rgba,
            as_shot.render_rgba(4000).expect("render").rgba
        );
    }

    #[test]
    fn a_photo_without_a_smart_preview_cannot_be_opened() {
        let id = PhotoId::original("/nowhere/a.ARW");
        assert!(matches!(
            OpenPhoto::load(&id),
            Err(PhotoError::SmartPreview(_))
        ));
    }
}
