//! Tests for the LUT at the end of the per-pixel adjustment chain.

use std::sync::Arc;

use rohditor_color::{
    LINEAR_REC2020_TO_XYZ_D65, XYZ_D65_TO_LINEAR_SRGB, linear_srgb_to_srgb, srgb_to_linear_srgb,
};
use rohditor_edit::{EditRecipe, LutLook, RenderingProfileSelection};
use rohditor_image::{LinearRgbImage, LinearRgbSpace};
use rohditor_lut::CubeLut;

use super::{Rendition, apply_adjustments_with_local};
use crate::loaded_assets::{LoadedAssets, LutSet};
use crate::{CancellationToken, PipelineError};

const EXTENDED: Rendition = Rendition::Extended { headroom: 8.0 };

/// Rec.2020 pixels whose sRGB channels lie between 0 and 1.
const IN_RANGE: [[f32; 3]; 6] = [
    [0.0; 3],
    [1.0; 3],
    [0.18; 3],
    [0.2, 0.3, 0.55],
    [0.4, 0.2, 0.08],
    [0.002, 0.003, 0.001],
];

/// The largest change an identity LUT may make to an in-range pixel, from rounding in the
/// matrices, the sRGB curve and the lookup. An 8-bit step near white is 9e-3 in linear light and
/// one near black 3e-4.
const IDENTITY_TOLERANCE: f32 = 2.0e-6;

/// A `.cube` file of `size` whose colors are `f(red, green, blue)` at each grid point.
fn cube(size: usize, f: impl Fn(f32, f32, f32) -> [f32; 3]) -> CubeLut {
    let mut text = format!("LUT_3D_SIZE {size}\n");
    let at = |index: usize| index as f32 / (size - 1) as f32;
    // Red in the innermost loop, as the format wants it.
    for blue in 0..size {
        for green in 0..size {
            for red in 0..size {
                let [r, g, b] = f(at(red), at(green), at(blue));
                text.push_str(&format!("{r} {g} {b}\n"));
            }
        }
    }
    CubeLut::parse(text.as_bytes()).expect("valid file")
}

fn recipe(amount: f32) -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
    recipe.lut = Some(LutLook {
        name: "Test".to_owned(),
        content_hash: "ab".repeat(32),
        amount,
    });
    recipe
}

fn assets(lut: CubeLut) -> LoadedAssets {
    LoadedAssets {
        luts: LutSet::default().with_lut("ab".repeat(32), Arc::new(lut)),
        ..LoadedAssets::default()
    }
}

fn render(
    pixels: &[[f32; 3]],
    recipe: &EditRecipe,
    assets: &LoadedAssets,
    rendition: Rendition,
) -> Result<Vec<[f32; 3]>, PipelineError> {
    let mut image = LinearRgbImage::new(
        pixels.len(),
        1,
        pixels.len() * 3,
        LinearRgbSpace::Rec2020D65,
        pixels.as_flattened().to_vec(),
    )?;
    let token = CancellationToken::new();
    apply_adjustments_with_local(&mut image, recipe, None, rendition, assets, &token)?;
    Ok(image.data().as_chunks::<3>().0.to_vec())
}

fn linear_srgb(pixel: [f32; 3]) -> [f32; 3] {
    LINEAR_REC2020_TO_XYZ_D65
        .then(XYZ_D65_TO_LINEAR_SRGB)
        .transform(pixel)
}

fn assert_close(actual: [f32; 3], expected: [f32; 3], tolerance: f32) {
    for (a, e) in actual.into_iter().zip(expected) {
        assert!(
            (a - e).abs() <= tolerance,
            "{actual:?}, expected {expected:?}"
        );
    }
}

#[test]
fn an_identity_lut_changes_in_range_pixels_only_by_rounding() -> Result<(), PipelineError> {
    for size in [2, 33] {
        let assets = assets(cube(size, |r, g, b| [r, g, b]));
        for rendition in [Rendition::Sdr, EXTENDED] {
            let rendered = render(&IN_RANGE, &recipe(1.0), &assets, rendition)?;
            for (actual, pixel) in rendered.into_iter().zip(IN_RANGE) {
                assert_close(actual, pixel, IDENTITY_TOLERANCE);
            }
        }
    }
    Ok(())
}

#[test]
fn the_axes_of_the_file_are_the_channels_of_the_pixel() -> Result<(), PipelineError> {
    // Red out is blue in, green out is red in, and blue out half of green in.
    let assets = assets(cube(3, |r, g, b| [b, r, 0.5 * g]));
    let pixel = IN_RANGE[3];
    let [r, g, b] = linear_srgb(pixel).map(linear_srgb_to_srgb);
    let rendered = render(&[pixel], &recipe(1.0), &assets, Rendition::Sdr)?;
    let expected = [b, r, 0.5 * g].map(srgb_to_linear_srgb);
    assert_close(linear_srgb(rendered[0]), expected, 1.0e-5);
    Ok(())
}

#[test]
fn the_amount_mixes_and_zero_or_a_missing_lut_changes_nothing() -> Result<(), PipelineError> {
    let inverting = assets(cube(2, |r, g, b| [1.0 - r, 1.0 - g, 1.0 - b]));
    let sdr = Rendition::Sdr;
    let full = render(&IN_RANGE, &recipe(1.0), &inverting, sdr)?;
    let quarter = render(&IN_RANGE, &recipe(0.25), &inverting, sdr)?;
    for ((quarter, full), pixel) in quarter.into_iter().zip(full).zip(IN_RANGE) {
        let expected = std::array::from_fn(|c| pixel[c] + 0.25 * (full[c] - pixel[c]));
        assert_close(quarter, expected, 1.0e-6);
    }
    // Exactly, also for colors a LUT would clip.
    let pixels = [[3.0, -0.2, 0.4], [0.2, 0.3, 0.55]];
    assert_eq!(render(&pixels, &recipe(0.0), &inverting, sdr)?, pixels);
    let none = LoadedAssets::default();
    assert_eq!(render(&pixels, &recipe(1.0), &none, sdr)?, pixels);
    Ok(())
}

#[test]
fn the_lut_comes_after_color_grading() -> Result<(), PipelineError> {
    let assets = assets(cube(2, |r, g, b| [b, r, g]));
    let mut graded = recipe(1.0);
    graded.color.grading.midtones = [0.8, -0.3, -0.6];
    let mut grading_alone = graded.clone();
    grading_alone.lut = None;
    let pixels = [[0.3, 0.32, 0.28]];
    let first = render(&pixels, &grading_alone, &assets, Rendition::Sdr)?;
    let expected = render(&first, &recipe(1.0), &assets, Rendition::Sdr)?;
    assert_eq!(render(&pixels, &graded, &assets, Rendition::Sdr)?, expected);
    Ok(())
}

#[test]
fn a_matte_lut_holds_white_in_sdr_and_rises_steadily_in_the_extended_rendition()
-> Result<(), PipelineError> {
    // Whites end at 80% and blacks start at 10%.
    let assets = assets(cube(5, |r, g, b| [r, g, b].map(|v| 0.1 + 0.7 * v)));
    let white = srgb_to_linear_srgb(0.8);
    // Gray and a warm color, from black to three stops above white.
    for tint in [[1.0, 1.0, 1.0], [1.0, 0.7, 0.45]] {
        let ramp: Vec<_> = (0..=800)
            .map(|step| tint.map(|channel| channel * step as f32 * 0.01))
            .collect();
        let sdr = render(&ramp, &recipe(1.0), &assets, Rendition::Sdr)?;
        let extended = render(&ramp, &recipe(1.0), &assets, EXTENDED)?;
        for (source, (sdr, extended)) in ramp.iter().zip(sdr.iter().zip(&extended)) {
            assert!(
                linear_srgb(*sdr)
                    .iter()
                    .all(|value| *value <= white + 1.0e-5),
                "{sdr:?}"
            );
            if linear_srgb(*source).iter().all(|value| *value <= 1.0) {
                assert_eq!(sdr, extended, "{source:?}");
            }
        }
        for pair in extended.windows(2) {
            let (darker, brighter) = (pair[0], pair[1]);
            for channel in 0..3 {
                let step = brighter[channel] - darker[channel];
                // Rising, and without a jump where the LUT's range ends.
                assert!((-1.0e-6..0.03).contains(&step), "{darker:?} {brighter:?}");
            }
        }
        assert!(extended[800][0] > 4.0 * extended[100][0]);
    }
    Ok(())
}

#[test]
fn values_beyond_every_range_stay_finite() -> Result<(), PipelineError> {
    // A table that itself leaves the range.
    let assets = assets(cube(2, |r, g, b| [4.0 * r - 2.0, g, 9.0 * b]));
    let pixels = [[-0.3, -0.1, -0.2], [900.0, 2.0, -40.0], [1.0e-9, 0.0, 0.0]];
    for rendition in [Rendition::Sdr, EXTENDED] {
        for pixel in render(&pixels, &recipe(1.0), &assets, rendition)? {
            assert!(pixel.iter().all(|value| value.is_finite()), "{pixel:?}");
        }
    }
    Ok(())
}

/// Auto tone reads this, so the amount has to count here as it does in a photo.
#[test]
fn the_look_of_a_gray_mixes_the_amount_in_linear_light() {
    let black_and_red = cube(2, |red, _, _| [red, 0.0, 0.0]);
    let looks = super::lut::looks_of_grays(&black_and_red, 0.5).expect("valid matrices");
    assert_eq!(looks[0], [0; 3]);
    // Half of linear 1.0 is code 188, where mixing the codes would give 128.
    assert_eq!(looks[255], [255, 188, 188]);
}
