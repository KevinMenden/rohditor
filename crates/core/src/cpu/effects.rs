//! Effects: post-crop vignette and grain, the last change before output conversion.
//!
//! The per-pixel math is `rohditor_edit::EffectsField`; this stage runs it over the pixels of a
//! developed linear image that the output geometry keeps, at their output coordinates. Pixels
//! the crop leaves out are not touched. A straightened or keystoned photo is sampled to the output first.

use rayon::prelude::*;
use rohditor_edit::{EffectsAdjustments, EffectsField};
use rohditor_image::{LinearRgbImage, Orientation};

use crate::export_resize::crop_and_orient;
use crate::{CancellationToken, OutputGeometry, PipelineError};

/// Apply `effects` in place to `image`, the uncropped source of `geometry`. A no-op (the image
/// stays bit-identical) when no effect is active.
///
/// Effects belong to output pixels. A straighten turn or keystone warp does not map those onto developed pixels,
/// so then `image` is first replaced by the output it shows (sampled as the GPU does before its
/// effects) and `geometry` by the identity on it.
pub fn apply_effects(
    image: &mut LinearRgbImage<f32>,
    geometry: &mut OutputGeometry,
    effects: &EffectsAdjustments,
    cancellation: &CancellationToken,
) -> Result<(), PipelineError> {
    let (output_width, output_height) = geometry.output_dimensions();
    let Some(field) = EffectsField::new(effects, output_width, output_height) else {
        return Ok(());
    };
    if !geometry.is_whole_pixel() {
        *image = crop_and_orient(image, *geometry, cancellation)?;
        *geometry = OutputGeometry::new(output_width, output_height, Orientation::Normal, None)?;
    }
    let geometry = *geometry;
    let span = tracing::info_span!(
        "cpu.effects",
        vignette = effects.vignette.amount,
        grain = effects.grain.amount
    );
    let _guard = span.enter();
    let (width, height) = (image.width(), image.height());
    debug_assert_eq!((width, height), geometry.developed_dimensions());
    let row_stride = image.row_stride();
    image
        .data_mut()
        .par_chunks_mut(row_stride)
        .take(height)
        .enumerate()
        .try_for_each(|(source_y, row)| {
            cancellation.checkpoint()?;
            for (source_x, pixel) in row[..width * 3]
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .enumerate()
            {
                if let Some((x, y)) = geometry.output_coordinate(source_x, source_y) {
                    *pixel = field.apply(*pixel, x, y);
                }
            }
            Ok(())
        })
}

#[cfg(test)]
mod tests {
    use rohditor_edit::NormalizedCropRect;
    use rohditor_image::{LinearRgbSpace, Orientation};

    use super::*;

    fn grey(width: usize, height: usize) -> LinearRgbImage<f32> {
        LinearRgbImage::new(
            width,
            height,
            width * 3,
            LinearRgbSpace::Rec2020D65,
            vec![0.25; width * height * 3],
        )
        .expect("image")
    }

    fn dark_vignette() -> EffectsAdjustments {
        let mut effects = EffectsAdjustments::default();
        effects.vignette.amount = -1.0;
        effects
    }

    #[test]
    fn neutral_effects_leave_the_image_untouched() {
        let mut image = grey(9, 5);
        let mut geometry =
            OutputGeometry::new(9, 5, Orientation::Rotate90, None).expect("geometry");
        apply_effects(
            &mut image,
            &mut geometry,
            &EffectsAdjustments::default(),
            &CancellationToken::new(),
        )
        .expect("effects");
        assert_eq!(image, grey(9, 5));
    }

    #[test]
    fn the_vignette_is_centred_on_the_crop_and_skips_cropped_pixels() {
        // A crop of the right part of a wide frame: the centre of the crop stays, the
        // uncropped frame's centre (now at the crop's left edge) darkens.
        let (width, height) = (40, 10);
        let crop = NormalizedCropRect {
            left: 0.5,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        };
        let mut geometry =
            OutputGeometry::new(width, height, Orientation::Normal, Some(crop)).expect("geometry");
        let mut image = grey(width, height);
        apply_effects(
            &mut image,
            &mut geometry,
            &dark_vignette(),
            &CancellationToken::new(),
        )
        .expect("effects");
        let at = |x: usize, y: usize| image.data()[(y * width + x) * 3];
        // Left of the crop: untouched.
        assert_eq!(at(5, 5), 0.25);
        // Crop centre is pixel 30 (output 10 of 20) in the middle row; the output is 20x10.
        assert!(at(30, 5) > 0.24, "{}", at(30, 5));
        assert!(at(20, 0) < 0.1, "{}", at(20, 0));
    }

    #[test]
    fn each_pixel_gets_the_effect_of_its_output_coordinate() {
        let (width, height) = (12, 7);
        let crop = NormalizedCropRect {
            left: 0.1,
            top: 0.2,
            right: 0.9,
            bottom: 0.9,
        };
        let mut effects = dark_vignette();
        effects.grain.amount = 0.8;
        for orientation in [Orientation::Rotate90, Orientation::Transverse] {
            let mut geometry =
                OutputGeometry::new(width, height, orientation, Some(crop)).expect("geometry");
            let mut image = grey(width, height);
            apply_effects(
                &mut image,
                &mut geometry,
                &effects,
                &CancellationToken::new(),
            )
            .expect("effects");
            let (output_width, output_height) = geometry.output_dimensions();
            let field = EffectsField::new(&effects, output_width, output_height).expect("active");
            for y in 0..output_height {
                for x in 0..output_width {
                    let (sx, sy) = geometry.developed_pixel(x, y);
                    let start = (sy * width + sx) * 3;
                    assert_eq!(
                        image.data()[start..start + 3],
                        field.apply([0.25; 3], x, y),
                        "{orientation:?} ({x}, {y})"
                    );
                }
            }
        }
    }

    #[test]
    fn a_straightened_photo_gets_its_effects_on_the_sampled_output() {
        let (width, height) = (12, 8);
        let crop = rohditor_edit::TransformedCanvas::straightened((width, height), 10.0)
            .largest_crop(width as f64 / height as f64);
        let mut geometry =
            OutputGeometry::straightened(width, height, Orientation::Normal, 10.0, Some(crop))
                .expect("geometry");
        let output = geometry.output_dimensions();
        let mut image = grey(width, height);
        let mut effects = dark_vignette();
        effects.grain.amount = 0.8;
        apply_effects(
            &mut image,
            &mut geometry,
            &effects,
            &CancellationToken::new(),
        )
        .expect("effects");
        assert_eq!((image.width(), image.height()), output);
        assert!(geometry.is_whole_pixel());
        let field = EffectsField::new(&effects, output.0, output.1).expect("active");
        for y in 0..output.1 {
            for x in 0..output.0 {
                // Catmull-Rom of the flat grey is 0.25 but for rounding.
                let start = (y * output.0 + x) * 3;
                let expected = field.apply([0.25; 3], x, y);
                for (got, want) in image.data()[start..start + 3].iter().zip(expected) {
                    assert!((got - want).abs() < 1e-6, "({x}, {y}): {got} != {want}");
                }
            }
        }
    }
}
