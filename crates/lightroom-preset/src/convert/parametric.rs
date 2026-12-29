//! The tone curve that Lightroom sets with four sliders and three splits.
//!
//! The formula is a port of `_lr_parametric_curve` in darktable's `src/develop/lightroom.c`,
//! Copyright (C) 2013-2026 darktable developers, which follows RawTherapee's `DCT_Parametric`
//! (`rtengine/diagonalcurves.cc`). Both are licensed under the GNU General Public License,
//! version 3 or later. See `THIRD_PARTY_NOTICES.md`.

use crate::value::Settings;

pub(super) struct ParametricCurve {
    /// Shadows, darks, lights and highlights, 0 to 1 with 0.5 for no change.
    regions: [f64; 4],
    /// Where one region ends and the next one begins.
    splits: [f64; 3],
}

impl ParametricCurve {
    /// `None` when no slider is moved.
    pub fn from_settings(settings: &Settings) -> Option<Self> {
        let sliders = [
            "ParametricShadows",
            "ParametricDarks",
            "ParametricLights",
            "ParametricHighlights",
        ]
        .map(|key| settings.number(key).unwrap_or(0.0).clamp(-100.0, 100.0));
        if sliders == [0.0; 4] {
            return None;
        }
        let split = |key, start: f32| f64::from(settings.number(key).unwrap_or(start)) / 100.0;
        let shadows = split("ParametricShadowSplit", 25.0).clamp(0.01, 0.97);
        let midtones = split("ParametricMidtoneSplit", 50.0).clamp(shadows + 0.01, 0.98);
        let highlights = split("ParametricHighlightSplit", 75.0).clamp(midtones + 0.01, 0.99);
        Some(Self {
            regions: sliders.map(|slider| (f64::from(slider) + 100.0) / 200.0),
            splits: [shadows, midtones, highlights],
        })
    }

    /// `input` and the result are display-encoded, 0 to 1.
    pub fn evaluate(&self, input: f32) -> f32 {
        let input = f64::from(input);
        if input <= 0.0 {
            return 0.0;
        }
        let [shadows, darks, lights, highlights] = self.regions;
        let [shadow_split, midtone_split, highlight_split] = self.splits;
        // The exponent that moves `split` to the middle, where a bend has its two halves.
        let centering = |split: f64| -std::f64::consts::LN_2 / split.ln();

        let middle = centering(midtone_split);
        let darks_and_lights =
            |input: f64| bend(input.powf(middle), darks, lights).powf(1.0 / middle);
        let base = darks_and_lights(input);
        let knee = darks_and_lights(midtone_split);
        let output = if input < midtone_split {
            let exponent = centering(shadow_split / midtone_split);
            knee * bend((base / knee).powf(exponent), shadows, 0.5).powf(1.0 / exponent)
        } else {
            let exponent = centering((highlight_split - midtone_split) / (1.0 - midtone_split));
            let above = ((base - knee) / (1.0 - knee)).max(0.0).powf(exponent);
            knee + (1.0 - knee) * bend(above, 0.5, highlights).powf(1.0 / exponent)
        };
        output as f32
    }
}

/// Bends the lower half of 0 to 1 by `low` and the upper half by `high`, 0.5 for no change.
fn bend(x: f64, low: f64, high: f64) -> f64 {
    let both = (1.0 - low) * (1.0 - high) * below(x) + low * high * above(x);
    if x <= 0.5 {
        both + (1.0 - low) * high * below(2.0 * x) * 0.5 + low * (1.0 - high) * above(2.0 * x) * 0.5
    } else {
        both + (1.0 - low) * high * (0.5 + above(2.0 * x - 1.0) * 0.5)
            + low * (1.0 - high) * (0.5 + below(2.0 * x - 1.0) * 0.5)
    }
}

fn below(x: f64) -> f64 {
    (2.0 - x) * x * x * x
}

fn above(x: f64) -> f64 {
    x * (2.0 + (x - 2.0) * x * x)
}
