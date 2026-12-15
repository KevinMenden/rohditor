use crate::{LightAdjustments, Parameter};

/// Number of samples in the deterministic Light-control transfer function.
///
/// The CPU interpolates this table and the GPU uploads the same values, which
/// keeps the interactive preview tied to the reference implementation.
pub const LIGHT_TONE_LUT_SIZE: usize = 4_096;

const CONTRAST_PIVOT: f32 = 0.18;
const SHADOW_STRENGTH: f32 = 0.45;
const HIGHLIGHT_STRENGTH: f32 = 0.45;
const BLACK_STRENGTH: f32 = 0.25;
const WHITE_STRENGTH: f32 = 0.25;

/// The five tonal sliders shared by global [`LightAdjustments`] and per-layer
/// [`crate::LocalSettings`], which feed [`LightToneLut`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ToneSliders {
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
}

impl ToneSliders {
    /// Whether all five tone sliders are at their neutral zero.
    #[must_use]
    pub fn is_neutral(self) -> bool {
        self.contrast == 0.0
            && self.highlights == 0.0
            && self.shadows == 0.0
            && self.whites == 0.0
            && self.blacks == 0.0
    }
}

/// Bounded, monotonic scene-to-display tonal transform for the Light controls.
///
/// Exposure is deliberately not part of this table. Values in `[0, 1]` are
/// mapped into `[0, 1]`; negative and HDR values use an identity extension so
/// the scene-linear working range is not silently discarded.
#[derive(Debug, Clone, PartialEq)]
pub struct LightToneLut {
    values: [f32; LIGHT_TONE_LUT_SIZE],
}

impl LightToneLut {
    /// Build the shared CPU/GPU transfer table for one validated recipe.
    #[must_use]
    pub fn new(light: &LightAdjustments) -> Self {
        Self::from_sliders(light.tone_sliders())
    }

    /// Build the shared CPU/GPU transfer table from the five tonal sliders.
    #[must_use]
    pub fn from_sliders(sliders: ToneSliders) -> Self {
        let mut values = [0.0; LIGHT_TONE_LUT_SIZE];
        let denominator = (LIGHT_TONE_LUT_SIZE - 1) as f32;
        for (index, value) in values.iter_mut().enumerate() {
            let input = index as f32 / denominator;
            *value = evaluate_light_tone(sliders, input);
        }

        // Interacting regional controls must never invert tonal order. Do the
        // projection once while constructing the LUT so CPU and GPU consume
        // exactly the same monotonic result.
        let mut previous = values[0];
        for value in &mut values[1..] {
            *value = value.max(previous);
            previous = *value;
        }

        Self { values }
    }

    /// Evaluate the table with linear interpolation.
    #[must_use]
    pub fn sample(&self, input: f32) -> f32 {
        sample_lut(&self.values, input)
    }

    /// [`Self::sample`] for an extended-range (HDR) rendition, where values
    /// above 1.0 are highlights to keep rather than out-of-range samples.
    ///
    /// Above 1.0 the curve continues from its value at 1.0 with unit slope
    /// instead of returning to the identity, so lowered Whites (which move 1.0
    /// down) cannot make brighter pixels end up darker than dimmer ones.
    #[must_use]
    pub fn sample_extended(&self, input: f32) -> f32 {
        if input.is_finite() && input > 1.0 {
            return input + self.values[LIGHT_TONE_LUT_SIZE - 1] - 1.0;
        }
        self.sample(input)
    }

    /// Packed LUT samples suitable for a GPU storage-buffer upload.
    #[must_use]
    pub const fn values(&self) -> &[f32; LIGHT_TONE_LUT_SIZE] {
        &self.values
    }
}

/// Linearly interpolate a table sampled evenly over `0..=1`. Inputs outside
/// that range, and NaN, pass through.
#[inline]
pub(crate) fn sample_lut(values: &[f32], input: f32) -> f32 {
    if !(0.0..=1.0).contains(&input) {
        return input;
    }
    let last = values.len() - 1;
    let position = input * last as f32;
    let lower = position.floor() as usize;
    let upper = (lower + 1).min(last);
    let fraction = position - lower as f32;
    values[lower] + (values[upper] - values[lower]) * fraction
}

fn evaluate_light_tone(sliders: ToneSliders, input: f32) -> f32 {
    let mut output = protected_contrast(input, sliders.contrast);

    // Blacks and Whites own the toe and shoulder endpoints. Moving toward a
    // boundary is proportional to the remaining room, so no control can push
    // an in-range luminance below zero or above one.
    let [black, shadow, highlight, white] = regional_strengths(input);
    output = bounded_move(output, sliders.shadows, shadow);
    output = bounded_move(output, sliders.highlights, highlight);
    output = bounded_move(output, sliders.blacks, black);
    output = bounded_move(output, sliders.whites, white);
    output.clamp(0.0, 1.0)
}

/// How strongly each regional control can move `input` (linear luminance, before contrast and the
/// regional controls): its region weight times its strength, in the order Blacks, Shadows,
/// Highlights, Whites.
fn regional_strengths(input: f32) -> [f32; 4] {
    // Shadows and highlights are interior bell-shaped regions. They vanish at
    // the endpoints, leaving black/white point behavior to their named
    // controls and greatly reducing unintended cross-region movement.
    let shadow_weight = smoothstep(0.0, 0.16, input) * (1.0 - smoothstep(0.38, 0.68, input));
    let highlight_weight = smoothstep(0.32, 0.62, input) * (1.0 - smoothstep(0.84, 1.0, input));
    let black_weight = 1.0 - smoothstep(0.0, 0.32, input);
    let white_weight = smoothstep(0.68, 1.0, input);
    [
        BLACK_STRENGTH * black_weight,
        SHADOW_STRENGTH * shadow_weight,
        HIGHLIGHT_STRENGTH * highlight_weight,
        WHITE_STRENGTH * white_weight,
    ]
}

/// The Light slider that moves a tone the most: Blacks, Shadows, Highlights or Whites, whichever
/// has the largest region weight times strength there.
///
/// `input` is the linear luminance as it enters the Light controls (after exposure), clamped to
/// `0..=1`. The regions mirror each other about 0.5, where Shadows and Highlights are equally
/// strong; a tie goes to the first of Blacks, Shadows, Highlights, Whites.
#[must_use]
pub fn tone_slider_at(input: f32) -> Parameter {
    const SLIDERS: [Parameter; 4] = [
        Parameter::Blacks,
        Parameter::Shadows,
        Parameter::Highlights,
        Parameter::Whites,
    ];
    let strengths = regional_strengths(input.clamp(0.0, 1.0));
    let mut best = 0;
    for (index, strength) in strengths.iter().enumerate() {
        // Strictly greater, so a tie keeps the earlier slider.
        if *strength > strengths[best] {
            best = index;
        }
    }
    SLIDERS[best]
}

fn protected_contrast(input: f32, contrast: f32) -> f32 {
    if contrast == 0.0 {
        return input;
    }
    let exponent = contrast.exp2();
    if input <= CONTRAST_PIVOT {
        CONTRAST_PIVOT * (input / CONTRAST_PIVOT).powf(exponent)
    } else {
        1.0 - (1.0 - CONTRAST_PIVOT) * ((1.0 - input) / (1.0 - CONTRAST_PIVOT)).powf(exponent)
    }
}

fn bounded_move(value: f32, amount: f32, weight: f32) -> f32 {
    if amount >= 0.0 {
        value + (1.0 - value) * amount * weight
    } else {
        value + value * amount * weight
    }
}

fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let normalized = ((value - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    normalized * normalized * (3.0 - 2.0 * normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_lut_is_identity_with_identity_extensions() {
        let lut = LightToneLut::new(&LightAdjustments::default());
        for input in [0.0, 0.01, 0.18, 0.5, 0.91, 1.0] {
            assert!((lut.sample(input) - input).abs() < 1.0e-6);
        }
        assert_eq!(lut.sample(-0.25), -0.25);
        assert_eq!(lut.sample(1.5), 1.5);
        assert!(lut.sample(f32::NAN).is_nan());
    }

    #[test]
    fn extended_sampling_continues_through_one_without_a_jump() {
        let lowered_whites = LightToneLut::new(&LightAdjustments {
            whites: -1.0,
            ..LightAdjustments::default()
        });
        let at_one = lowered_whites.sample(1.0);
        assert!(at_one < 0.9);
        // The SDR extension jumps back to the identity; the extended one does not.
        assert_eq!(lowered_whites.sample(1.01), 1.01);
        assert!((lowered_whites.sample_extended(1.01) - (at_one + 0.01)).abs() < 1.0e-6);
        let mut previous = 0.0;
        for index in 0..=800 {
            let input = index as f32 / 100.0;
            let output = lowered_whites.sample_extended(input);
            assert!(output >= previous, "{input} mapped below its predecessor");
            previous = output;
        }
        // Inside [0, 1] and for invalid input it is the ordinary sample.
        for input in [-0.5, 0.0, 0.3, 0.97, 1.0] {
            assert_eq!(
                lowered_whites.sample_extended(input),
                lowered_whites.sample(input)
            );
        }
        assert!(lowered_whites.sample_extended(f32::NAN).is_nan());
        assert_eq!(
            LightToneLut::new(&LightAdjustments::default()).sample_extended(3.0),
            3.0
        );
    }

    #[test]
    fn extreme_combination_is_bounded_and_monotonic() {
        let light = LightAdjustments {
            contrast: 1.0,
            highlights: 1.0,
            shadows: -1.0,
            whites: -1.0,
            blacks: 1.0,
            ..LightAdjustments::default()
        };
        let lut = LightToneLut::new(&light);
        let mut previous = 0.0;
        for &value in lut.values() {
            assert!((0.0..=1.0).contains(&value));
            assert!(value >= previous);
            previous = value;
        }
    }

    #[test]
    fn small_signed_changes_move_without_creating_new_clipping() {
        let samples = [0.02, 0.09, 0.22, 0.47, 0.73, 0.91, 0.98];
        for select in [
            |light: &mut LightAdjustments, value| light.contrast = value,
            |light: &mut LightAdjustments, value| light.shadows = value,
            |light: &mut LightAdjustments, value| light.highlights = value,
            |light: &mut LightAdjustments, value| light.blacks = value,
            |light: &mut LightAdjustments, value| light.whites = value,
        ] {
            for amount in [-0.05, 0.05] {
                let mut light = LightAdjustments::default();
                select(&mut light, amount);
                let lut = LightToneLut::new(&light);
                for input in samples {
                    let output = lut.sample(input);
                    assert!(output > 0.0 && output < 1.0, "{input} mapped to {output}");
                }
            }
        }
    }

    #[test]
    fn shadow_and_highlight_masks_are_local() {
        let shadows = LightAdjustments {
            shadows: 0.5,
            ..LightAdjustments::default()
        };
        let shadows = LightToneLut::new(&shadows);
        assert!(shadows.sample(0.2) - 0.2 > 0.05);
        assert!((shadows.sample(0.9) - 0.9).abs() < 1.0e-5);

        let highlights = LightAdjustments {
            highlights: -0.5,
            ..LightAdjustments::default()
        };
        let highlights = LightToneLut::new(&highlights);
        assert!(0.8 - highlights.sample(0.8) > 0.05);
        assert!((highlights.sample(0.1) - 0.1).abs() < 1.0e-5);
    }

    #[test]
    fn black_and_white_controls_own_the_endpoints() {
        let raised_blacks = LightAdjustments {
            blacks: 1.0,
            ..LightAdjustments::default()
        };
        let raised_blacks = LightToneLut::new(&raised_blacks);
        assert!((raised_blacks.sample(0.0) - BLACK_STRENGTH).abs() < 1.0e-6);
        assert!((raised_blacks.sample(0.8) - 0.8).abs() < 1.0e-5);

        let lowered_whites = LightAdjustments {
            whites: -1.0,
            ..LightAdjustments::default()
        };
        let lowered_whites = LightToneLut::new(&lowered_whites);
        assert!(lowered_whites.sample(1.0) < 1.0);
        assert!((lowered_whites.sample(0.2) - 0.2).abs() < 1.0e-5);
    }

    #[test]
    fn the_slider_is_the_region_the_tone_is_in() {
        // Deliberately not mirror pairs: Shadows and Highlights tie at 0.5.
        for (input, slider) in [
            (0.0, Parameter::Blacks),
            (0.03, Parameter::Blacks),
            (0.18, Parameter::Shadows),
            (0.2, Parameter::Shadows),
            (0.7, Parameter::Highlights),
            (0.97, Parameter::Whites),
            (1.0, Parameter::Whites),
        ] {
            assert_eq!(tone_slider_at(input), slider, "{input}");
        }
        // Out of range clamps to the nearest end.
        assert_eq!(tone_slider_at(-0.1), Parameter::Blacks);
        assert_eq!(tone_slider_at(1.5), Parameter::Whites);
    }

    #[test]
    fn the_slider_moves_its_tone_at_least_as_much_as_any_other() {
        let move_of = |parameter: Parameter, input: f32| {
            let mut light = LightAdjustments::default();
            match parameter {
                Parameter::Blacks => light.blacks = 0.5,
                Parameter::Shadows => light.shadows = 0.5,
                Parameter::Highlights => light.highlights = 0.5,
                Parameter::Whites => light.whites = 0.5,
                _ => unreachable!(),
            }
            LightToneLut::new(&light).sample(input) - input
        };
        let sliders = [
            Parameter::Blacks,
            Parameter::Shadows,
            Parameter::Highlights,
            Parameter::Whites,
        ];
        // Skip the neighbourhood of the crossovers, where two sliders are about equally strong
        // and the monotonic projection of the table can blur the comparison.
        let crossovers = [0.078, 0.5, 0.923];
        for step in 0..=100 {
            let input = step as f32 / 100.0;
            if crossovers.iter().any(|c| (input - c).abs() < 0.01) {
                continue;
            }
            let chosen = move_of(tone_slider_at(input), input);
            for other in sliders {
                assert!(
                    chosen >= move_of(other, input) - 1.0e-6,
                    "{other:?} moves {input} more than {:?}",
                    tone_slider_at(input)
                );
            }
        }
    }
}
