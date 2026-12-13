//! Reference plugin: **Black & White Channel Mixer**.
//!
//! Each pixel becomes a gray value `w_r R + w_g G + w_b B` (optionally divided by the sum of the
//! weights), gets an optional contrast around middle gray, and is then tinted with a color of
//! unit luminance, so the tint changes hue but not brightness. The defaults are the Rec.2020
//! luminance weights with no contrast and no tint.
//!
//! The conversion is per pixel (`margin = 0`) and never clamps, so values above 1 in the
//! Extended (HDR) rendition stay smooth, and negative inputs never produce `NaN`.

use rohditor_plugin_sdk::{Params, Rgb, Tile, export_plugin, luminance};

/// Middle gray, the fixed point of the contrast curve.
const MIDDLE_GRAY: f32 = 0.18;

/// Below this absolute weight sum, `normalize` is skipped rather than dividing by almost zero.
const MIN_WEIGHT_SUM: f32 = 1e-3;

/// The adjustment's settings, read once per tile.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Mix {
    /// Channel weights, already divided by their sum when normalizing.
    weights: Rgb,
    /// Exponent of the contrast curve, `1 + contrast`.
    exponent: f32,
    /// Multiplier for the gray value, with Rec.2020 luminance 1.
    tint: Rgb,
}

impl Mix {
    fn from_params(params: &Params) -> Result<Self, String> {
        let mut weights = [
            params.number("red")?,
            params.number("green")?,
            params.number("blue")?,
        ];
        let sum: f32 = weights.iter().sum();
        if params.toggle("normalize")? && sum.abs() >= MIN_WEIGHT_SUM {
            weights = weights.map(|w| w / sum);
        }
        Ok(Self {
            weights,
            exponent: 1.0 + params.number("contrast")?,
            tint: tint(params.number("tint_hue")?, params.number("tint_amount")?),
        })
    }

    fn apply(&self, rgb: Rgb) -> Rgb {
        let [wr, wg, wb] = self.weights;
        let gray = contrast(wr * rgb[0] + wg * rgb[1] + wb * rgb[2], self.exponent);
        self.tint.map(|t| gray * t)
    }
}

/// Power curve through middle gray, mirrored for negative values (where a power is undefined),
/// so the curve is odd and has no slope jump at 0.
fn contrast(gray: f32, exponent: f32) -> f32 {
    MIDDLE_GRAY * (gray.abs() / MIDDLE_GRAY).powf(exponent).copysign(gray)
}

/// The tint color for `hue` (degrees) at saturation `amount`, scaled to luminance 1.
fn tint(hue: f32, amount: f32) -> Rgb {
    let color = hsv_to_rgb(hue, amount);
    // The brightest channel is 1, so the luminance is at least the smallest weight (> 0).
    let y = luminance(color);
    color.map(|c| c / y)
}

/// A fully bright color (`value = 1`) with the given hue (degrees) and saturation.
fn hsv_to_rgb(hue: f32, saturation: f32) -> Rgb {
    let h = hue.rem_euclid(360.0) / 60.0;
    let f = h - h.floor();
    let p = 1.0 - saturation;
    let q = 1.0 - saturation * f;
    let t = 1.0 - saturation * (1.0 - f);
    match h as u32 {
        0 => [1.0, t, p],
        1 => [q, 1.0, p],
        2 => [p, 1.0, t],
        3 => [p, q, 1.0],
        4 => [t, p, 1.0],
        _ => [1.0, p, q],
    }
}

/// The `bw-mixer` adjustment.
fn bw_mixer(tile: &Tile, params: &Params) -> Result<Vec<f32>, String> {
    let mix = Mix::from_params(params)?;
    Ok(tile.map_core(|rgb, _, _| mix.apply(rgb)))
}

export_plugin!("bw-mixer" => bw_mixer);

#[cfg(test)]
mod tests {
    use super::*;

    fn mix(weights: Rgb, contrast: f32, hue: f32, amount: f32) -> Mix {
        Mix {
            weights,
            exponent: 1.0 + contrast,
            tint: tint(hue, amount),
        }
    }

    fn close(a: Rgb, b: Rgb) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5)
    }

    #[test]
    fn default_mix_is_rec2020_luminance() {
        let m = mix([0.2627, 0.6780, 0.0593], 0.0, 35.0, 0.0);
        let rgb = [0.9, 0.2, -0.1];
        let y = luminance(rgb);
        assert!(close(m.apply(rgb), [y, y, y]));
    }

    #[test]
    fn weights_pick_channels_asymmetrically() {
        let m = mix([1.0, 0.0, 0.0], 0.0, 0.0, 0.0);
        assert!(close(m.apply([0.7, 0.3, 0.1]), [0.7; 3]));
        let m = mix([0.0, 0.0, 1.0], 0.0, 0.0, 0.0);
        assert!(close(m.apply([0.7, 0.3, 0.1]), [0.1; 3]));
    }

    #[test]
    fn contrast_pivots_on_middle_gray_without_clamping() {
        assert!((contrast(MIDDLE_GRAY, 0.5) - MIDDLE_GRAY).abs() < 1e-6);
        assert!(contrast(0.36, 1.5) > 0.36);
        assert!(contrast(0.09, 1.5) < 0.09);
        // HDR values stay above 1 and grow smoothly.
        assert!(contrast(4.0, 1.2) > 4.0);
        // Negative values mirror the positive ones, and zero stays zero.
        assert_eq!(contrast(-0.36, 1.5), -contrast(0.36, 1.5));
        assert_eq!(contrast(0.0, 0.5), 0.0);
        assert_eq!(contrast(0.0, 1.5), 0.0);
    }

    #[test]
    fn tint_keeps_luminance_and_sets_the_hue() {
        for hue in [0.0, 35.0, 120.0, 210.0, 300.0, 359.0] {
            let t = tint(hue, 0.6);
            assert!((luminance(t) - 1.0).abs() < 1e-5, "hue {hue}");
        }
        let warm = tint(35.0, 0.5);
        assert!(warm[0] > warm[1] && warm[1] > warm[2]);
        assert!(close(tint(200.0, 0.0), [1.0; 3]));
    }
}
