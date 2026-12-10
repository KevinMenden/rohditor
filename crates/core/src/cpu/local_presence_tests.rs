//! Tests for texture, clarity and dehaze inside mask layers.

use rohditor_edit::{EditRecipe, LocalSettings, MaskShape, PresenceAdjustments};
use rohditor_image::{LinearRgbImage, LinearRgbSpace};

use super::adjustments::apply_adjustments;
use super::local_tests::{layer, linear, neutral_recipe};

/// Wider than tall and not a multiple of anything, so a swapped axis or row shows.
const WIDTH: usize = 157;
const HEIGHT: usize = 61;

/// Blocks of color with a dark floor and some fine grain: every presence slider has something
/// to act on.
fn scene() -> LinearRgbImage<f32> {
    let mut data = Vec::with_capacity(WIDTH * HEIGHT * 3);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let cell = ((x / 9) * 31 + (y / 7) * 17) % 7;
            let grain = 0.02 * (((x * 7_919 + y * 104_729) % 101) as f32 / 101.0 - 0.5);
            let base = 0.3 + 0.08 * cell as f32 + grain;
            data.extend([base, base * 0.85, base * 0.7]);
        }
    }
    LinearRgbImage::new(WIDTH, HEIGHT, WIDTH * 3, LinearRgbSpace::Rec2020D65, data)
        .expect("valid test image")
}

fn adjusted(recipe: &EditRecipe) -> Vec<f32> {
    let mut image = scene();
    apply_adjustments(&mut image, recipe).expect("valid adjustments");
    image.data().to_vec()
}

fn presence(texture: f32, clarity: f32, dehaze: f32) -> PresenceAdjustments {
    PresenceAdjustments {
        texture,
        clarity,
        dehaze,
    }
}

fn with_presence(presence: PresenceAdjustments) -> LocalSettings {
    LocalSettings {
        presence,
        ..LocalSettings::default()
    }
}

/// Full strength left of `full` (a fraction of the width), none right of `none`.
fn left_part(full: f32, none: f32) -> MaskShape {
    linear(full, none)
}

/// Every column of the frame lies before the gradient starts, so the alpha is 1 everywhere.
fn whole_frame() -> MaskShape {
    linear(1.9, 2.0)
}

fn columns(data: &[f32], range: std::ops::Range<usize>) -> Vec<f32> {
    (0..HEIGHT)
        .flat_map(|y| {
            let start = (y * WIDTH + range.start) * 3;
            let end = (y * WIDTH + range.end) * 3;
            data[start..end].to_vec()
        })
        .collect()
}

#[test]
fn a_mask_with_zero_presence_is_bit_identical_to_no_mask() {
    let mut recipe = neutral_recipe();
    recipe.presence = presence(0.3, 0.4, 0.2);
    let reference = adjusted(&recipe);

    let mut neutral = recipe.clone();
    neutral
        .local
        .layers
        .push(layer(0, left_part(0.3, 0.6), LocalSettings::default()));
    let mut transparent = recipe.clone();
    let mut hidden = layer(
        1,
        left_part(0.3, 0.6),
        with_presence(presence(1.0, 1.0, 1.0)),
    );
    hidden.opacity = 0.0;
    transparent.local.layers.push(hidden);
    for masked in [neutral, transparent] {
        assert!(!masked.local.has_presence());
        assert_eq!(adjusted(&masked), reference);
    }
}

#[test]
fn local_clarity_in_a_linear_mask_changes_only_the_masked_side() {
    let plain = adjusted(&neutral_recipe());
    let mut global = neutral_recipe();
    global.presence.clarity = 0.8;
    let everywhere = adjusted(&global);

    let mut masked = neutral_recipe();
    masked.local.layers.push(layer(
        0,
        left_part(0.3, 0.45),
        with_presence(presence(0.0, 0.8, 0.0)),
    ));
    let result = adjusted(&masked);

    // Alpha is 1 up to 30 % of the width and 0 from 45 %: one column of margin on each side.
    let full = 0..(WIDTH * 3 / 10 - 1);
    let none = (WIDTH * 45 / 100 + 1)..WIDTH;
    assert_eq!(columns(&result, none.clone()), columns(&plain, none));
    // The filtered planes are those of the whole frame, so where the mask is full the result is
    // exactly the global slider's.
    assert_eq!(
        columns(&result, full.clone()),
        columns(&everywhere, full.clone())
    );
    assert_ne!(columns(&result, full.clone()), columns(&plain, full));
}

#[test]
fn layers_add_their_amounts_to_the_global_slider() {
    // Two whole-frame layers of 0.25 texture and dehaze on top of a global 0.5 are the global
    // sliders at 1.0.
    let mut global = neutral_recipe();
    global.presence = presence(1.0, 0.0, 1.0);
    let expected = adjusted(&global);

    let mut layered = neutral_recipe();
    layered.presence = presence(0.5, 0.0, 0.5);
    for id in 0..2 {
        layered.local.layers.push(layer(
            id,
            whole_frame(),
            with_presence(presence(0.25, 0.0, 0.25)),
        ));
    }
    assert_eq!(adjusted(&layered), expected);
}

#[test]
fn a_local_amount_can_take_away_the_global_one() {
    // Negative local dehaze cancels the global dehaze on the left; the right keeps it.
    let plain = adjusted(&neutral_recipe());
    let mut global = neutral_recipe();
    global.presence.dehaze = 0.6;
    let everywhere = adjusted(&global);

    let mut masked = global.clone();
    masked.local.layers.push(layer(
        0,
        left_part(0.4, 0.5),
        with_presence(presence(0.0, 0.0, -0.6)),
    ));
    let result = adjusted(&masked);
    let full = 0..(WIDTH * 4 / 10 - 1);
    let none = (WIDTH / 2 + 1)..WIDTH;
    assert_eq!(columns(&result, full.clone()), columns(&plain, full));
    assert_eq!(columns(&result, none.clone()), columns(&everywhere, none));
}
