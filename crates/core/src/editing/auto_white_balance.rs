//! Automatic white balance: a robust gray-world estimate of the scene's neutral.
//!
//! Gray world assumes the average of a scene is neutral. That fails for a scene dominated by
//! one color, so the average is taken over trustworthy pixels only (not clipped, not near
//! black, not strongly colored) and the correction it asks for is bounded relative to the
//! camera's As Shot balance. The estimate is a camera-native *sample* like the one of the white
//! balance picker, so it turns into a [`WhiteBalance`] through the same
//! [`white_balance_from_camera_sample`].

use rohditor_edit::{CameraProfileSelection, WhiteBalance};
use rohditor_image::LinearRgbImage;

use super::white_balance::white_balance_from_camera_sample;
use crate::{ReconstructedPreview, resolve_camera_color};

/// Camera-native values at or above this are treated as clipped (the picker uses 1.0; the
/// margin leaves out pixels that a highlight reconstruction pushed to the edge).
const CLIP_CEILING: f32 = 0.98;
/// Pixels whose As Shot balanced green is below this are too dark to tell a color from noise.
const MIN_GREEN: f32 = 0.02;
/// Pixels more saturated than this (after the As Shot balance) are a color of the scene, not
/// an illuminant: skipping them keeps a field or a sunset from pulling the estimate.
const MAX_SATURATION: f32 = 0.5;
/// The estimate needs this share of the pixels to be usable, or the scene has no neutral to
/// speak of (a night shot, a blown-out sky).
const MIN_USED_FRACTION: f64 = 0.02;
/// The largest ratio between the average red or blue and the average green that the estimate
/// corrects, measured after the As Shot balance. A scene whose average is further off is
/// taken to be colored, and is corrected only this far (about 0.4 stops).
const MAX_CAST: f64 = 1.3;

/// The white balance that makes the average of `reconstructed` neutral, for the camera
/// color of `camera_profile`. `None` when the photo has no usable calibration or As Shot
/// multipliers, or too little of it is neither clipped, black nor strongly colored.
#[must_use]
pub fn auto_white_balance(
    reconstructed: &ReconstructedPreview,
    camera_profile: &CameraProfileSelection,
) -> Option<WhiteBalance> {
    let sample =
        auto_white_balance_sample(reconstructed.image(), reconstructed.as_shot_white_balance())?;
    let color = resolve_camera_color(
        reconstructed.calibration(),
        camera_profile,
        WhiteBalance::AsShot,
    )
    .ok()?;
    white_balance_from_camera_sample(
        sample,
        color.unbalanced_camera_to_xyz,
        Some(reconstructed.as_shot_white_balance()),
    )
}

/// The camera-native color that the scene's neutral most likely has: the average of the
/// usable pixels, with a cast beyond [`MAX_CAST`] pulled back to it. `as_shot` are the
/// decoder's multipliers; `None` without them, as then there is no balance to measure
/// saturation or the cast against.
#[must_use]
pub fn auto_white_balance_sample(
    image: &LinearRgbImage<f32>,
    as_shot: [Option<f32>; 4],
) -> Option<[f32; 3]> {
    let [Some(red), Some(green), Some(blue), _] = as_shot else {
        return None;
    };
    if ![red, green, blue]
        .iter()
        .all(|gain| gain.is_finite() && *gain > 1.0e-5)
    {
        return None;
    }
    // The As Shot multipliers relative to green, as the picker's conversion reads them.
    let gains = [red / green, 1.0, blue / green];

    let mut sum = [0.0_f64; 3];
    let mut used = 0_usize;
    for row in 0..image.height() {
        for column in 0..image.width() {
            let pixel = image.pixel(column, row)?;
            let balanced = [pixel[0] * gains[0], pixel[1], pixel[2] * gains[2]];
            if !is_usable(pixel, balanced) {
                continue;
            }
            for (total, value) in sum.iter_mut().zip(balanced) {
                *total += f64::from(value);
            }
            used += 1;
        }
    }
    let pixels = image.width() * image.height();
    if (used as f64) < MIN_USED_FRACTION * pixels as f64 {
        return None;
    }

    // Average ratios in the As Shot balance, where a neutral scene averages to 1:1:1.
    let red_to_green = (sum[0] / sum[1]).clamp(1.0 / MAX_CAST, MAX_CAST) as f32;
    let blue_to_green = (sum[2] / sum[1]).clamp(1.0 / MAX_CAST, MAX_CAST) as f32;
    // Back to camera-native values: what As Shot balances to this ratio.
    Some([red_to_green / gains[0], 1.0, blue_to_green / gains[2]])
}

/// Whether a pixel says something about the illuminant. `balanced` is `pixel` with the As
/// Shot multipliers applied.
fn is_usable(pixel: &[f32], balanced: [f32; 3]) -> bool {
    if !balanced
        .iter()
        .all(|value| value.is_finite() && *value > 1.0e-5)
    {
        return false;
    }
    if pixel.iter().any(|value| *value >= CLIP_CEILING) || balanced[1] < MIN_GREEN {
        return false;
    }
    let brightest = balanced.into_iter().fold(f32::MIN, f32::max);
    let darkest = balanced.into_iter().fold(f32::MAX, f32::min);
    (brightest - darkest) / brightest <= MAX_SATURATION
}

#[cfg(test)]
mod tests {
    use rohditor_image::LinearRgbSpace;

    use super::*;
    use crate::Matrix3;

    /// The multipliers of a typical daylight shot: red and blue lifted against green.
    const AS_SHOT: [Option<f32>; 4] = [Some(2.0), Some(1.0), Some(1.5), None];

    fn image(
        width: usize,
        height: usize,
        pixel: impl Fn(usize, usize) -> [f32; 3],
    ) -> LinearRgbImage<f32> {
        let mut data = Vec::with_capacity(width * height * 3);
        for y in 0..height {
            for x in 0..width {
                data.extend(pixel(x, y));
            }
        }
        LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::CameraNative, data)
            .expect("image")
    }

    /// A camera-native pixel that As Shot balances to `balanced`.
    fn native(balanced: [f32; 3]) -> [f32; 3] {
        [balanced[0] / 2.0, balanced[1], balanced[2] / 1.5]
    }

    fn assert_close(sample: [f32; 3], expected: [f32; 3]) {
        for (value, expected) in sample.into_iter().zip(expected) {
            assert!(
                (value - expected).abs() < 1.0e-4,
                "{sample:?} vs {expected:?}"
            );
        }
    }

    #[test]
    fn a_scene_that_is_neutral_as_shot_keeps_the_as_shot_balance() {
        let scene = image(16, 16, |_, _| native([0.4, 0.4, 0.4]));
        assert_close(
            auto_white_balance_sample(&scene, AS_SHOT).expect("an estimate"),
            native([1.0, 1.0, 1.0]),
        );
    }

    #[test]
    fn a_tinted_scene_is_pulled_back_towards_neutral() {
        // 15% too red and 10% too blue after the As Shot balance: within the bound, so it is
        // corrected in full (the sample is what As Shot sees as neutral).
        let scene = image(16, 16, |x, _| {
            let level = 0.2 + 0.02 * x as f32;
            native([level * 1.15, level, level * 1.1])
        });
        assert_close(
            auto_white_balance_sample(&scene, AS_SHOT).expect("an estimate"),
            native([1.15, 1.0, 1.1]),
        );
    }

    #[test]
    fn a_scene_of_one_color_swings_no_further_than_the_bound() {
        // The left half is saturated green, which is left out; the right half has a mild green cast.
        let scene = image(16, 16, |x, _| {
            if x < 8 {
                native([0.1, 0.5, 0.1])
            } else {
                native([0.35, 0.5, 0.35])
            }
        });
        let sample = auto_white_balance_sample(&scene, AS_SHOT).expect("an estimate");
        // Only the mild half counts: 0.7 red and blue against green, corrected up to 1/1.3.
        assert_close(sample, native([1.0 / 1.3, 1.0, 1.0 / 1.3]));
    }

    #[test]
    fn clipped_black_and_saturated_pixels_are_left_out() {
        let scene = image(16, 16, |x, y| match (x % 4, y % 2) {
            (0, _) => [0.99, 0.99, 0.99],
            (1, _) => [0.001, 0.001, 0.001],
            (2, _) => native([0.05, 0.6, 0.05]),
            _ => native([0.5, 0.5, 0.5]),
        });
        assert_close(
            auto_white_balance_sample(&scene, AS_SHOT).expect("an estimate"),
            native([1.0, 1.0, 1.0]),
        );
    }

    #[test]
    fn a_scene_without_usable_pixels_has_no_estimate() {
        let clipped = image(8, 8, |_, _| [1.0, 1.0, 1.0]);
        assert!(auto_white_balance_sample(&clipped, AS_SHOT).is_none());
        let dark = image(8, 8, |_, _| [0.001, 0.001, 0.001]);
        assert!(auto_white_balance_sample(&dark, AS_SHOT).is_none());
    }

    #[test]
    fn without_as_shot_multipliers_there_is_no_estimate() {
        let scene = image(4, 4, |_, _| [0.3, 0.3, 0.3]);
        assert!(auto_white_balance_sample(&scene, [None; 4]).is_none());
        assert!(auto_white_balance_sample(&scene, [Some(2.0), Some(1.0), None, None]).is_none());
    }

    #[test]
    fn the_estimate_turns_into_a_white_balance() {
        let scene = image(16, 16, |_, _| native([0.4, 0.4, 0.4]));
        let sample = auto_white_balance_sample(&scene, AS_SHOT).expect("an estimate");
        let balance = white_balance_from_camera_sample(sample, Matrix3::identity(), Some(AS_SHOT));
        assert!(balance.is_some_and(|balance| balance != WhiteBalance::AsShot));
    }
}
