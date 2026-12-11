//! Effects: post-crop vignette and film grain.
//!
//! Both are creative effects that follow the framing: they are evaluated in output coordinates
//! (the oriented, cropped and possibly resized image) after every other adjustment, on linear
//! Rec.2020, just before output conversion. The lens vignetting correction of Optics is a
//! different thing.
//!
//! The math is here as pure functions so the CPU stage and the GPU shader (which mirrors
//! [`EffectsField::apply`] operation for operation) agree:
//!
//! - The vignette is centred on the output, so on the crop and not on the sensor.
//! - Grain is a value-noise field over the output, seeded by its lattice cell, with cells sized
//!   as a share of the output's long edge. The same photo therefore shows the same pattern in
//!   the fit preview, at 1:1 and in a re-export, and a downscaled export keeps its look.

use serde::{Deserialize, Serialize};

use crate::{EditError, ParameterRange};

/// Vignette amount: -1 darkens the edges, +1 brightens them.
pub const VIGNETTE_AMOUNT_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
/// Where the falloff is half way, from near the centre (0) to past the edges (1).
pub const VIGNETTE_MIDPOINT_RANGE: ParameterRange = ParameterRange {
    minimum: 0.0,
    maximum: 1.0,
    neutral: 0.5,
};
/// Shape: -1 a rounded rectangle, 0 an ellipse following the frame, +1 a circle.
pub const VIGNETTE_ROUNDNESS_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
/// Width of the falloff, from a hard edge (0) to a very gradual one (1).
pub const VIGNETTE_FEATHER_RANGE: ParameterRange = ParameterRange {
    minimum: 0.0,
    maximum: 1.0,
    neutral: 0.5,
};
/// How much a darkening vignette spares bright pixels.
pub const VIGNETTE_HIGHLIGHTS_RANGE: ParameterRange = ParameterRange {
    minimum: 0.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const GRAIN_AMOUNT_RANGE: ParameterRange = ParameterRange {
    minimum: 0.0,
    maximum: 1.0,
    neutral: 0.0,
};
/// Grain size, from the finest to the coarsest grain.
pub const GRAIN_SIZE_RANGE: ParameterRange = ParameterRange {
    minimum: 0.0,
    maximum: 1.0,
    neutral: 0.25,
};
/// How much of a second, finer octave is mixed in: 0 is smooth, 1 is rough.
pub const GRAIN_ROUGHNESS_RANGE: ParameterRange = ParameterRange {
    minimum: 0.0,
    maximum: 1.0,
    neutral: 0.5,
};

/// Exposure change, in stops, of a full vignette at amount ±1.
pub const VIGNETTE_STOPS: f32 = 3.0;
/// Exposure swing, in stops, of grain at amount 1 where the noise peaks.
pub const GRAIN_STOPS: f32 = 0.5;
/// Long edge, in pixels, at which grain cells span 1 (size 0) to 5 (size 1) pixels. Grain cells
/// are a share of the output's long edge, so other output sizes scale them.
pub const GRAIN_REFERENCE_LONG_EDGE: f32 = 3000.0;
/// Rec.2020 luminance weights, used for highlight protection.
const LUMINANCE: [f32; 3] = [0.2627, 0.6780, 0.0593];

/// Post-crop vignette. Neutral (no change) when `amount` is 0, whatever the shape.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Vignette {
    pub amount: f32,
    pub midpoint: f32,
    pub roundness: f32,
    pub feather: f32,
    /// Highlight protection.
    pub highlights: f32,
}

impl Default for Vignette {
    fn default() -> Self {
        Self {
            amount: VIGNETTE_AMOUNT_RANGE.neutral,
            midpoint: VIGNETTE_MIDPOINT_RANGE.neutral,
            roundness: VIGNETTE_ROUNDNESS_RANGE.neutral,
            feather: VIGNETTE_FEATHER_RANGE.neutral,
            highlights: VIGNETTE_HIGHLIGHTS_RANGE.neutral,
        }
    }
}

/// Film grain. Neutral (no change) when `amount` is 0, whatever the size and roughness.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Grain {
    pub amount: f32,
    pub size: f32,
    pub roughness: f32,
}

impl Default for Grain {
    fn default() -> Self {
        Self {
            amount: GRAIN_AMOUNT_RANGE.neutral,
            size: GRAIN_SIZE_RANGE.neutral,
            roughness: GRAIN_ROUGHNESS_RANGE.neutral,
        }
    }
}

/// The effects section of a recipe.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectsAdjustments {
    pub vignette: Vignette,
    pub grain: Grain,
}

impl EffectsAdjustments {
    /// Whether any effect changes a pixel.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.vignette.amount != 0.0 || self.grain.amount != 0.0
    }

    pub(crate) fn validate(&self) -> Result<(), EditError> {
        let Self { vignette, grain } = self;
        for (field, value, range) in [
            (
                "effects.vignette.amount",
                vignette.amount,
                VIGNETTE_AMOUNT_RANGE,
            ),
            (
                "effects.vignette.midpoint",
                vignette.midpoint,
                VIGNETTE_MIDPOINT_RANGE,
            ),
            (
                "effects.vignette.roundness",
                vignette.roundness,
                VIGNETTE_ROUNDNESS_RANGE,
            ),
            (
                "effects.vignette.feather",
                vignette.feather,
                VIGNETTE_FEATHER_RANGE,
            ),
            (
                "effects.vignette.highlights",
                vignette.highlights,
                VIGNETTE_HIGHLIGHTS_RANGE,
            ),
            ("effects.grain.amount", grain.amount, GRAIN_AMOUNT_RANGE),
            ("effects.grain.size", grain.size, GRAIN_SIZE_RANGE),
            (
                "effects.grain.roughness",
                grain.roughness,
                GRAIN_ROUGHNESS_RANGE,
            ),
        ] {
            if !range.contains(value) {
                return Err(EditError {
                    field,
                    reason: format!(
                        "expected a finite value in {}..={}",
                        range.minimum, range.maximum
                    ),
                });
            }
        }
        Ok(())
    }
}

/// The effects of a recipe resolved for one output size. [`Self::apply`] is the per-pixel
/// function; the GPU shader (`effects.wgsl` in `rohditor-gpu`) mirrors it.
#[derive(Debug, Clone, Copy)]
pub struct EffectsField {
    effects: EffectsAdjustments,
    width: f32,
    height: f32,
}

impl EffectsField {
    /// `None` when the effects change nothing, so callers can skip the pass and stay
    /// bit-identical to a render without effects.
    #[must_use]
    pub fn new(effects: &EffectsAdjustments, width: usize, height: usize) -> Option<Self> {
        effects.is_active().then_some(Self {
            effects: *effects,
            width: width as f32,
            height: height as f32,
        })
    }

    /// The linear Rec.2020 `rgb` of output pixel `(x, y)` with the effects applied.
    #[must_use]
    pub fn apply(&self, rgb: [f32; 3], x: usize, y: usize) -> [f32; 3] {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        let mut stops = 0.0;
        let vignette = self.effects.vignette;
        if vignette.amount != 0.0 {
            stops += vignette_stops(&vignette, rgb, x, y, self.width, self.height);
        }
        let grain = self.effects.grain;
        if grain.amount != 0.0 {
            let long_edge = self.width.max(self.height);
            stops += grain.amount * GRAIN_STOPS * grain_noise(&grain, x / long_edge, y / long_edge);
        }
        let gain = stops.exp2();
        rgb.map(|channel| channel * gain)
    }
}

/// Exposure change of the vignette at pixel centre `(x, y)` of a `width` × `height` output.
fn vignette_stops(
    vignette: &Vignette,
    rgb: [f32; 3],
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> f32 {
    // -1..1 across the output on both axes.
    let centred_x = x / width * 2.0 - 1.0;
    let centred_y = y / height * 2.0 - 1.0;
    // Positive roundness pulls the ellipse that follows the frame towards a circle; negative
    // roundness squares it towards a rounded rectangle.
    let long_edge = width.max(height);
    let circle = vignette.roundness.max(0.0);
    let scaled_x = centred_x * (1.0 + (width / long_edge - 1.0) * circle);
    let scaled_y = centred_y * (1.0 + (height / long_edge - 1.0) * circle);
    let exponent = 2.0 + 6.0 * (-vignette.roundness).max(0.0);
    // The floor keeps pow away from zero, which WGSL leaves undefined.
    let distance = (scaled_x.abs().max(1.0e-6).powf(exponent)
        + scaled_y.abs().max(1.0e-6).powf(exponent))
    .powf(1.0 / exponent);
    let midpoint = 0.25 + vignette.midpoint;
    let half_width = 0.02 + 0.73 * vignette.feather;
    let weight = smoothstep(midpoint - half_width, midpoint + half_width, distance);
    let mut protection = 0.0;
    if vignette.amount < 0.0 {
        let luminance = rgb[0] * LUMINANCE[0] + rgb[1] * LUMINANCE[1] + rgb[2] * LUMINANCE[2];
        protection = vignette.highlights * smoothstep(0.5, 1.0, luminance);
    }
    vignette.amount * VIGNETTE_STOPS * weight * (1.0 - protection)
}

/// Grain noise, about -1..1, at a position given in long-edge units.
fn grain_noise(grain: &Grain, u: f32, v: f32) -> f32 {
    let cell = (1.0 + 4.0 * grain.size) / GRAIN_REFERENCE_LONG_EDGE;
    let (lattice_u, lattice_v) = (u / cell, v / cell);
    let coarse = value_noise(lattice_u, lattice_v, 0);
    let fine = value_noise(lattice_u * 2.0, lattice_v * 2.0, 1);
    let rough = grain.roughness;
    let smooth = 1.0 - rough;
    // Keep the spread of the mix at that of one octave.
    (smooth * coarse + rough * fine) / (smooth * smooth + rough * rough).sqrt()
}

/// Smoothly interpolated noise over an integer lattice whose nodes hold hashed values in -1..1.
fn value_noise(u: f32, v: f32, octave: u32) -> f32 {
    let (cell_u, cell_v) = (u.floor(), v.floor());
    let (fraction_u, fraction_v) = (u - cell_u, v - cell_v);
    let (index_u, index_v) = (cell_u as u32, cell_v as u32);
    let node = |du: u32, dv: u32| lattice_value(index_u + du, index_v + dv, octave);
    let (weight_u, weight_v) = (fade(fraction_u), fade(fraction_v));
    let top = node(0, 0) + (node(1, 0) - node(0, 0)) * weight_u;
    let bottom = node(0, 1) + (node(1, 1) - node(0, 1)) * weight_u;
    top + (bottom - top) * weight_v
}

/// A deterministic value in -1..1 for one lattice node (the lowbias32 integer hash).
fn lattice_value(u: u32, v: u32, octave: u32) -> f32 {
    let mut hash = u
        .wrapping_mul(0x8da6_b343)
        .wrapping_add(v.wrapping_mul(0xd816_3841))
        .wrapping_add(octave.wrapping_mul(0x9e37_79b9));
    hash ^= hash >> 16;
    hash = hash.wrapping_mul(0x7feb_352d);
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(0x846c_a68b);
    hash ^= hash >> 16;
    (hash >> 8) as f32 / 8_388_608.0 - 1.0
}

fn fade(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let t = ((value - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EditRecipe;

    fn vignette(amount: f32) -> EffectsAdjustments {
        EffectsAdjustments {
            vignette: Vignette {
                amount,
                ..Vignette::default()
            },
            ..EffectsAdjustments::default()
        }
    }

    fn grain(amount: f32) -> EffectsAdjustments {
        EffectsAdjustments {
            grain: Grain {
                amount,
                ..Grain::default()
            },
            ..EffectsAdjustments::default()
        }
    }

    #[test]
    fn default_is_neutral_and_resolves_to_no_pass() {
        let effects = EffectsAdjustments::default();
        assert!(!effects.is_active());
        assert!(effects.validate().is_ok());
        assert!(EffectsField::new(&effects, 30, 20).is_none());
        // Shape settings alone change nothing.
        let mut shaped = effects;
        shaped.vignette.midpoint = 0.1;
        shaped.grain.size = 1.0;
        assert!(EffectsField::new(&shaped, 30, 20).is_none());
    }

    #[test]
    fn rejects_out_of_range_and_non_finite_values() {
        for bad in [1.01, -1.01, f32::NAN, f32::INFINITY] {
            for set in [
                |e: &mut EffectsAdjustments, v| e.vignette.amount = v,
                |e: &mut EffectsAdjustments, v| e.vignette.midpoint = v,
                |e: &mut EffectsAdjustments, v| e.vignette.roundness = v,
                |e: &mut EffectsAdjustments, v| e.vignette.feather = v,
                |e: &mut EffectsAdjustments, v| e.vignette.highlights = v,
                |e: &mut EffectsAdjustments, v| e.grain.amount = v,
                |e: &mut EffectsAdjustments, v| e.grain.size = v,
                |e: &mut EffectsAdjustments, v| e.grain.roughness = v,
            ] {
                let mut recipe = EditRecipe::default();
                set(&mut recipe.effects, bad);
                assert!(recipe.validate().is_err(), "{bad} should be rejected");
            }
        }
    }

    #[test]
    fn recipes_without_effects_load_neutral_and_round_trip() {
        let mut recipe = EditRecipe::default();
        let mut json: serde_json::Value = serde_json::to_value(&recipe).expect("serialize");
        json.as_object_mut().expect("object").remove("effects");
        let loaded: EditRecipe = serde_json::from_value(json).expect("load without effects");
        assert!(!loaded.effects.is_active());

        recipe.effects.vignette.amount = -0.4;
        recipe.effects.grain.roughness = 0.9;
        let json = serde_json::to_string(&recipe).expect("serialize");
        let loaded: EditRecipe = serde_json::from_str(&json).expect("round trip");
        assert_eq!(loaded.effects, recipe.effects);
    }

    #[test]
    fn a_dark_vignette_leaves_the_centre_and_darkens_the_corners() {
        let field = EffectsField::new(&vignette(-1.0), 300, 200).expect("active");
        let grey = [0.18; 3];
        assert_eq!(field.apply(grey, 150, 100), grey);
        let corner = field.apply(grey, 0, 0)[0];
        assert!(corner < 0.18 / 4.0, "{corner}");
        // Symmetric about the centre of the output.
        assert_eq!(field.apply(grey, 0, 0), field.apply(grey, 299, 199));
        let bright = EffectsField::new(&vignette(1.0), 300, 200).expect("active");
        assert!(bright.apply(grey, 0, 0)[0] > 0.18 * 4.0);
    }

    #[test]
    fn the_vignette_follows_the_output_frame_not_absolute_pixels() {
        // The same relative position in two output sizes gets the same change.
        let small = EffectsField::new(&vignette(-0.7), 300, 200).expect("active");
        let large = EffectsField::new(&vignette(-0.7), 3000, 2000).expect("active");
        let grey = [0.3; 3];
        let ratio = |field: &EffectsField, x, y| field.apply(grey, x, y)[0] / 0.3;
        assert!((ratio(&small, 30, 20) - ratio(&large, 304, 204)).abs() < 2.0e-3);
    }

    #[test]
    fn roundness_moves_between_rectangle_ellipse_and_circle() {
        // On a wide frame a circle reaches the short edges sooner than the ellipse.
        let at_top_middle = |roundness| {
            let mut effects = vignette(-1.0);
            effects.vignette.roundness = roundness;
            effects.vignette.midpoint = 0.6;
            EffectsField::new(&effects, 400, 200)
                .expect("active")
                .apply([0.5; 3], 200, 15)[0]
        };
        assert!(at_top_middle(1.0) > at_top_middle(0.0));
        // A square superellipse equals the ellipse on an axis.
        assert!((at_top_middle(-1.0) - at_top_middle(0.0)).abs() < 1.0e-3);
        // Towards a corner the rounded rectangle keeps the falloff further out than the ellipse.
        let at_diagonal = |roundness| {
            let mut effects = vignette(-1.0);
            effects.vignette.roundness = roundness;
            EffectsField::new(&effects, 400, 200)
                .expect("active")
                .apply([0.5; 3], 100, 50)[0]
        };
        assert!(at_diagonal(-1.0) > at_diagonal(0.0));
    }

    #[test]
    fn highlight_protection_spares_bright_pixels_of_a_dark_vignette() {
        let mut effects = vignette(-1.0);
        let plain = EffectsField::new(&effects, 300, 200).expect("active");
        effects.vignette.highlights = 1.0;
        let protected = EffectsField::new(&effects, 300, 200).expect("active");
        assert_eq!(protected.apply([2.0; 3], 0, 0), [2.0; 3]);
        assert!(plain.apply([2.0; 3], 0, 0)[0] < 1.0);
        // Dark pixels are not protected.
        assert_eq!(protected.apply([0.1; 3], 0, 0), plain.apply([0.1; 3], 0, 0));
    }

    #[test]
    fn grain_is_deterministic_neutral_on_average_and_scales_with_the_output() {
        let field = EffectsField::new(&grain(1.0), 600, 400).expect("active");
        let again = EffectsField::new(&grain(1.0), 600, 400).expect("active");
        let mut log_sum = 0.0_f64;
        let mut differs = 0;
        for y in 0..400 {
            for x in 0..600 {
                let value = field.apply([0.2; 3], x, y);
                assert_eq!(value, again.apply([0.2; 3], x, y));
                // Monochrome: one gain for all channels.
                assert_eq!(value[0], value[2]);
                log_sum += f64::from((value[0] / 0.2).log2());
                differs += usize::from(value[0] != 0.2);
            }
        }
        assert!(differs > 200_000, "{differs}");
        assert!((log_sum / 240_000.0).abs() < 0.02, "{log_sum}");
        // Twice the output size samples the same field at twice the density: pixel (2x, 2y)
        // of the larger output sits next to pixel (x, y) of the smaller one.
        let large = EffectsField::new(&grain(1.0), 6000, 4000).expect("active");
        let small = EffectsField::new(&grain(1.0), 3000, 2000).expect("active");
        let mut close = 0;
        for i in 0..100 {
            let (x, y) = (17 * i + 3, 11 * i + 5);
            let a = small.apply([0.2; 3], x, y)[0];
            let b = large.apply([0.2; 3], 2 * x, 2 * y)[0];
            close += usize::from((a - b).abs() < 0.03);
        }
        assert!(close > 80, "{close}");
    }

    #[test]
    fn lattice_values_cover_minus_one_to_one() {
        let values: Vec<f32> = (0..1000).map(|i| lattice_value(i, 7 * i, 0)).collect();
        assert!(values.iter().all(|v| (-1.0..1.0).contains(v)));
        assert!(values.iter().any(|&v| v < -0.9) && values.iter().any(|&v| v > 0.9));
    }
}
