//! Grain and the vignette after the crop.

use rohditor_edit::{Parameter, VIGNETTE_STOPS};

use super::Draft;
use crate::strengths;
use crate::value::Settings;

pub(super) fn convert(settings: &Settings, draft: &mut Draft) {
    if !settings.group_on("EnableEffects") {
        return;
    }
    if let Some(slider) = settings.number("PostCropVignetteAmount") {
        draft.set(Parameter::VignetteAmount, vignette_amount(slider));
    }
    for (parameter, keys, strength) in [
        (
            Parameter::VignetteMidpoint,
            &["PostCropVignetteMidpoint"][..],
            strengths::VIGNETTE_SHAPE,
        ),
        (
            Parameter::VignetteRoundness,
            &["PostCropVignetteRoundness"],
            strengths::VIGNETTE_SHAPE,
        ),
        (
            Parameter::VignetteFeather,
            &["PostCropVignetteFeather"],
            strengths::VIGNETTE_SHAPE,
        ),
        (
            Parameter::VignetteHighlights,
            &["PostCropVignetteHighlightContrast"],
            strengths::VIGNETTE_SHAPE,
        ),
        (
            Parameter::GrainAmount,
            &["GrainAmount"],
            strengths::GRAIN_AMOUNT,
        ),
        (Parameter::GrainSize, &["GrainSize"], strengths::GRAIN_SIZE),
        (
            Parameter::GrainRoughness,
            // `.lrtemplate` files have the second name.
            &["GrainRoughness", "GrainFrequency"],
            strengths::GRAIN_ROUGHNESS,
        ),
    ] {
        // Their scales start at 0, not at our neutral value.
        if let Some(slider) = settings.first_number(keys) {
            draft.set(parameter, slider * strength);
        }
    }
}

/// Lightroom darkens the corners by a share of the display-encoded value, we by stops. The
/// exponent is the one darktable fitted to pictures from Lightroom (`lr2dt_vignette_gain` in
/// `src/develop/lightroom.c`, Copyright (C) 2013-2026 darktable developers, GNU General Public
/// License, version 3 or later).
fn vignette_amount(slider: f32) -> f32 {
    if slider >= 0.0 {
        return slider * strengths::VIGNETTE_BRIGHTEN;
    }
    let left = (1.0 + slider / 100.0).max(1.0e-3);
    2.5 * left.log2() / VIGNETTE_STOPS
}
