//! Tests for black and white mode in the per-pixel adjustment chain.

use rohditor_edit::{EditRecipe, RenderingProfileSelection};
use rohditor_image::{LinearRgbImage, LinearRgbSpace};

use super::adjustments::{HSL_CHANNEL_CENTERS, hsl_to_rgb};
use super::common::luminance;
use super::{BLACK_AND_WHITE_MIX_STOPS, apply_adjustments, apply_adjustments_extended};

const SKY: [f32; 3] = [0.2, 0.3, 0.6];
const FOLIAGE: [f32; 3] = [0.14, 0.2, 0.05];
const GRAY: [f32; 3] = [0.35; 3];
/// Out of the working gamut, brighter than white, black, and negative altogether.
const EXTREMES: [[f32; 3]; 5] = [
    [-0.1, 0.02, 0.7],
    [9.0, 2.0, -0.4],
    [0.0; 3],
    [-0.3, -0.1, -0.2],
    [1.0e-7, 0.0, 3.0e-7],
];

fn black_and_white() -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
    recipe.color.black_and_white.enabled = true;
    recipe
}

/// A different amount in every band.
fn mixed() -> EditRecipe {
    let mut recipe = black_and_white();
    recipe.color.black_and_white.mixer = [0.4, -0.7, 1.0, -0.2, 0.6, -1.0, 0.1, 0.8];
    recipe
}

fn image(pixels: &[[f32; 3]]) -> LinearRgbImage<f32> {
    let row = pixels.len() * 3;
    let data = pixels.as_flattened().to_vec();
    LinearRgbImage::new(pixels.len(), 1, row, LinearRgbSpace::Rec2020D65, data)
        .expect("valid image")
}

fn render(pixels: &[[f32; 3]], recipe: &EditRecipe) -> Vec<[f32; 3]> {
    let mut image = image(pixels);
    apply_adjustments(&mut image, recipe).expect("valid recipe");
    image.data().as_chunks::<3>().0.to_vec()
}

/// The gray one pixel becomes.
fn gray(pixel: [f32; 3], recipe: &EditRecipe) -> f32 {
    let [rendered] = render(&[pixel], recipe)[..] else {
        panic!("one pixel in, one out");
    };
    assert_eq!(rendered, [rendered[0]; 3], "{pixel:?} is not gray");
    rendered[0]
}

#[test]
fn neutral_amounts_give_the_luminance_of_every_pixel() {
    for pixel in EXTREMES.into_iter().chain([SKY, FOLIAGE, GRAY]) {
        assert_eq!(gray(pixel, &black_and_white()), luminance(&pixel));
    }
}

#[test]
fn every_pixel_is_gray_with_every_stage_before_the_mode_active() {
    let pixels: Vec<_> = EXTREMES.into_iter().chain([SKY, FOLIAGE, GRAY]).collect();
    for profile in [
        RenderingProfileSelection::NEUTRAL,
        RenderingProfileSelection::STANDARD,
        RenderingProfileSelection::MATCHED,
    ] {
        let mut recipe = mixed();
        recipe.rendering.profile = profile;
        recipe.light.exposure_ev = 0.6;
        recipe.light.shadows = 0.4;
        recipe.light.whites = -0.5;
        recipe.light.channel_curves.blue = rohditor_edit::ToneCurve::through(&[[0.3, 0.45]]);
        recipe.presence.clarity = 0.4;
        recipe.presence.dehaze = 0.3;
        let mut extended = image(&pixels);
        apply_adjustments_extended(&mut extended, &recipe, 4.0).expect("HDR rendition");
        let extended = extended.data().as_chunks::<3>().0.to_vec();
        for (rendition, rendered) in [("SDR", render(&pixels, &recipe)), ("HDR", extended)] {
            for (source, [red, green, blue]) in pixels.iter().zip(rendered) {
                assert!(red.is_finite());
                assert_eq!(
                    [red, red],
                    [green, blue],
                    "{rendition} {profile:?} {source:?}"
                );
            }
        }
    }
}

#[test]
fn a_band_moves_only_its_own_hues() {
    let neutral = black_and_white();
    for band in 0..HSL_CHANNEL_CENTERS.len() {
        let mut recipe = black_and_white();
        recipe.color.black_and_white.mixer[band] = 0.5;
        for (other, center) in HSL_CHANNEL_CENTERS.into_iter().enumerate() {
            let color = hsl_to_rgb([center, 1.0, 0.4]);
            let (before, after) = (gray(color, &neutral), gray(color, &recipe));
            if other == band {
                // Fully saturated, so half the amount is half the range.
                let expected = before * (0.5 * BLACK_AND_WHITE_MIX_STOPS).exp2();
                assert!((after - expected).abs() < 1.0e-5, "band {band}");
            } else {
                assert_eq!(after, before, "band {band} moved band {other}");
            }
        }
    }
}

#[test]
fn amounts_darken_and_brighten_colors_but_never_gray() {
    let mut recipe = black_and_white();
    recipe.color.black_and_white.mixer[5] = -1.0;
    recipe.color.black_and_white.mixer[3] = 1.0;
    // The sky is two thirds saturated, and near enough to blue to lose about a stop.
    let sky = gray(SKY, &recipe) / luminance(&SKY);
    assert!((0.35..0.6).contains(&sky), "{sky}");
    assert!(gray(FOLIAGE, &recipe) > 1.3 * luminance(&FOLIAGE));
    assert_eq!(gray(GRAY, &recipe), luminance(&GRAY));
    // Almost gray moves almost not at all, whatever its hue.
    let nearly = [0.35, 0.35, 0.3535];
    let change = gray(nearly, &recipe) / luminance(&nearly);
    assert!((0.98..1.0).contains(&change), "{change}");
}

#[test]
fn a_hue_sweep_has_no_edges_between_bands() {
    let recipe = mixed();
    let steps = 3_600;
    let stops = |step: usize| {
        let color = hsl_to_rgb([step as f32 / steps as f32, 1.0, 0.5]);
        (gray(color, &recipe) / luminance(&color)).log2()
    };
    for step in 0..steps {
        // The steepest pair of neighbours, 1.7 apart over 30 degrees, moves 0.0113 in a step.
        let jump = (stops(step) - stops((step + 1) % steps)).abs();
        assert!(jump < 0.013, "{jump} at step {step}");
    }
}

#[test]
fn it_replaces_saturation_vibrance_and_the_hsl_mixer_but_not_grading() {
    let recipe = mixed();
    let mut colored = recipe.clone();
    colored.color.saturation = 1.7;
    colored.color.vibrance = -0.5;
    colored.color.hsl.channels[5].luminance = 0.8;
    colored.color.hsl.channels[3].hue = 1.0;
    let pixels = [SKY, FOLIAGE, EXTREMES[1]];
    assert_eq!(render(&pixels, &colored), render(&pixels, &recipe));

    // Grading tones the gray and keeps its luminance.
    let mut toned = recipe.clone();
    toned.color.grading.shadows = [0.6, 0.1, -0.4];
    let [red, green, blue] = render(&[SKY], &toned)[0];
    assert!(red > green && green > blue);
    assert!((luminance(&[red, green, blue]) - gray(SKY, &recipe)).abs() < 1.0e-6);
}

#[test]
fn amounts_kept_while_the_mode_is_off_change_nothing() {
    let mut off = mixed();
    off.color.black_and_white.enabled = false;
    off.color.saturation = 1.3;
    let mut plain = EditRecipe::default();
    plain.rendering.profile = RenderingProfileSelection::NEUTRAL;
    plain.color.saturation = 1.3;
    let pixels = [SKY, FOLIAGE, GRAY, EXTREMES[0]];
    assert_eq!(render(&pixels, &off), render(&pixels, &plain));
}
