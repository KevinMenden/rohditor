//! A synthetic image that proves the building-block crates link and run on a phone.

use rohditor_color::linear_srgb_to_srgb;
use rohditor_edit::{EditError, EditRecipe, LightToneLut};
use rohditor_image::{
    ImageError, LinearRgbImage, LinearRgbSpace, allocate_zeroed_f32, allocate_zeroed_u8,
};

/// Why the demo image could not be rendered.
#[derive(Debug, thiserror::Error)]
pub enum DemoError {
    #[error("the demo image size {width} x {height} is not usable")]
    Size { width: usize, height: usize },
    #[error(transparent)]
    Image(#[from] ImageError),
    #[error(transparent)]
    Edit(#[from] EditError),
}

/// Render the gradient through [`demo_recipe`] as tightly packed RGBA8 sRGB rows.
pub fn render(width: usize, height: usize) -> Result<Vec<u8>, DemoError> {
    let recipe = demo_recipe();
    recipe.validate()?;
    let scene = gradient(width, height)?;
    let exposure = recipe.light.exposure_ev.exp2();
    let tone = LightToneLut::new(&recipe.light);

    // `gradient` already checked that three f32 per pixel fit, so four bytes do too.
    let mut rgba = allocate_zeroed_u8(width * height * 4)?;
    let sources = scene.data().as_chunks::<3>().0;
    let targets = rgba.as_chunks_mut::<4>().0;
    for (source, target) in sources.iter().zip(targets) {
        for (sample, byte) in source.iter().zip(&mut target[..3]) {
            let toned = tone.sample(sample * exposure).clamp(0.0, 1.0);
            *byte = (linear_srgb_to_srgb(toned) * 255.0).round() as u8;
        }
        target[3] = u8::MAX;
    }
    Ok(rgba)
}

/// A light edit, so that the image shows the recipe at work.
fn demo_recipe() -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 0.5;
    recipe.light.contrast = 0.2;
    recipe
}

/// Red grows to the right and green downwards, over a constant blue.
fn gradient(width: usize, height: usize) -> Result<LinearRgbImage<f32>, DemoError> {
    let elements = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(3))
        .filter(|elements| *elements > 0)
        .ok_or(DemoError::Size { width, height })?;
    let mut data = allocate_zeroed_f32(elements)?;
    let ramp = |position: usize, length: usize| position as f32 / (length.max(2) - 1) as f32;
    for (y, row) in data.chunks_exact_mut(width * 3).enumerate() {
        for (x, pixel) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            *pixel = [ramp(x, width), ramp(y, height), 0.2];
        }
    }
    Ok(LinearRgbImage::new(
        width,
        height,
        width * 3,
        LinearRgbSpace::SrgbD65,
        data,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_opaque_rgba_with_red_to_the_right_and_green_downwards() {
        let (width, height) = (5, 3);
        let rgba = render(width, height).expect("render the demo image");
        assert_eq!(rgba.len(), width * height * 4);
        let pixel = |x: usize, y: usize| &rgba[(y * width + x) * 4..][..4];
        assert!(rgba.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255));
        assert_eq!(pixel(0, 0)[..2], [0, 0]);
        assert_eq!(pixel(4, 0)[..2], [255, 0]);
        assert_eq!(pixel(0, 2)[..2], [0, 255]);
    }

    #[test]
    fn the_demo_recipe_changes_the_image() {
        let rgba = render(3, 1).expect("render the demo image");
        let unedited = (linear_srgb_to_srgb(0.5) * 255.0).round() as u8;
        assert!(rgba[4] > unedited);
    }

    #[test]
    fn rejects_sizes_that_are_empty_or_overflow() {
        assert!(matches!(render(0, 3), Err(DemoError::Size { .. })));
        assert!(matches!(render(usize::MAX, 2), Err(DemoError::Size { .. })));
    }
}
