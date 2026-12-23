//! Black and white mode: each pixel becomes a gray whose brightness its hue adjusts.

use rohditor_edit::BlackAndWhiteAdjustments;

use super::adjustments::{hsl_channel_weights, rgb_to_hsl};
use super::common::luminance;

/// How many stops a mixer amount of 1 brightens a fully saturated color of its band. A color
/// that is half as saturated, such as most skies and skin, moves half as far.
pub const BLACK_AND_WHITE_MIX_STOPS: f32 = 2.0;

/// Turns a **Working space** pixel gray: its luminance, times the mixer's gain for its hue.
///
/// The gain is a power of two, so it never changes the sign of the luminance and works the same
/// at every brightness, HDR values included. Its exponent is proportional to the saturation, so
/// it fades out toward gray, where a hue means nothing and noise would decide it.
pub(super) fn apply_black_and_white(pixel: &mut [f32], adjustments: &BlackAndWhiteAdjustments) {
    let gray = luminance(pixel);
    let stops = BLACK_AND_WHITE_MIX_STOPS * mix_amount(pixel, adjustments);
    pixel.fill(if stops == 0.0 {
        gray
    } else {
        gray * stops.exp2()
    });
}

/// The mixer's amount for the pixel's hue, scaled by its saturation.
fn mix_amount(pixel: &[f32], adjustments: &BlackAndWhiteAdjustments) -> f32 {
    if pixel.iter().any(|value| !value.is_finite()) {
        return 0.0;
    }
    // As the HSL mixer: lift negative values to zero and scale by the brightest channel.
    let minimum = pixel[0].min(pixel[1]).min(pixel[2]);
    let offset = (-minimum).max(0.0);
    let shifted = [pixel[0] + offset, pixel[1] + offset, pixel[2] + offset];
    let scale = shifted[0].max(shifted[1]).max(shifted[2]);
    if !scale.is_finite() || scale <= f32::EPSILON {
        return 0.0;
    }
    let normalized = shifted.map(|value| value / scale);
    // The brightest channel is 1 now, which makes the HSL saturation 1 for every color but
    // gray. The distance of the darkest channel from it is what tells pale from strong.
    let saturation = 1.0 - normalized[0].min(normalized[1]).min(normalized[2]);
    let [hue, ..] = rgb_to_hsl(normalized);
    let weights = hsl_channel_weights(hue);
    let amount: f32 = (adjustments.mixer.iter().zip(weights))
        .map(|(amount, weight)| amount * weight)
        .sum();
    amount * saturation
}
