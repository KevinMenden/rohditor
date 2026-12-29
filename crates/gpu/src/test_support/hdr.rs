//! Fixtures for tests of the extended-range (HDR) rendition.

use rohditor_edit::{
    EditRecipe, LocalDetail, LocalSettings, LuminanceRange, MaskMode, MaskShape,
    RenderingProfileSelection, ToneCurve,
};
use rohditor_image::Orientation;
use rohditor_raw::RawFrame;

use crate::masks::test_recipes::{colored_frame, component, layer, with_unique_ids};
use crate::preview::test_support::{retouch_spots, standard_dynamic_recipe};

/// Two stops of headroom; the default of the export panel is 3, and 2 keeps more of the
/// fixture's highlights below the ceiling, where clipping would hide differences.
pub(crate) const HEADROOM_STOPS: f32 = 2.0;

/// Recipes whose HDR rendition differs from the SDR one in every stage that has an extended
/// form: the base rendering's shoulder, global and local Light tone above 1.0, the SDR range
/// reference of a mask, and effects on values above 1.0.
pub(crate) fn hdr_recipes() -> Vec<(&'static str, EditRecipe)> {
    let mut standard = standard_dynamic_recipe();
    standard.light.exposure_ev = 1.5;
    let mut light = standard.clone();
    light.light.whites = -0.6;
    light.light.highlights = -0.3;
    light.light.contrast = 0.2;
    let mut masked = standard.clone();
    // A highlight range, where the SDR reference and the extended rendering differ: a mask
    // that measured the HDR rendition would select other pixels.
    let highlights = MaskShape::Luminance(LuminanceRange {
        low: 0.75,
        high: 0.92,
        feather_low: 0.1,
        feather_high: 0.05,
    });
    masked.local.layers = with_unique_ids(vec![layer(
        vec![component(MaskMode::Add, false, highlights)],
        LocalSettings {
            exposure_ev: 0.7,
            whites: -0.5,
            highlights: 0.4,
            saturation: 0.3,
            ..LocalSettings::default()
        },
    )]);
    let mut neutral = standard.clone();
    neutral.rendering.profile = RenderingProfileSelection::NEUTRAL;
    neutral.color.saturation = 1.4;
    // Lowered white, which highlights above 1.0 go on from, and lifted black.
    let mut faded = neutral.clone();
    faded.light.tone_curve = ToneCurve::through(&[[0.0, 0.15], [0.5, 0.55], [1.0, 0.85]]);
    faded.light.channel_curves.blue = ToneCurve {
        points: vec![[0.05, 0.1], [0.9, 0.95]],
    };
    let mut black_and_white = standard.clone();
    black_and_white.color.black_and_white.enabled = true;
    black_and_white.color.black_and_white.mixer = [0.4, -0.7, 0.5, -0.2, 0.6, -0.5, 0.1, 0.8];
    let mut effects = standard.clone();
    effects.effects.vignette.amount = -0.5;
    effects.effects.vignette.highlights = 0.6;
    effects.effects.grain.amount = 0.3;
    let mut retouched = standard.clone();
    retouched.retouch.spots = retouch_spots();
    let mut presence = standard.clone();
    presence.presence.texture = 0.4;
    presence.presence.clarity = 0.7;
    presence.presence.dehaze = 0.5;
    vec![
        ("presence", presence),
        ("retouched", retouched),
        ("standard", standard),
        ("light", light),
        ("masked", masked),
        ("neutral", neutral),
        ("faded", faded),
        ("black_and_white", black_and_white),
        ("effects", effects),
    ]
}

/// An asymmetric frame whose width does not fill a 256-byte row, bright enough at the bottom
/// that +1.5 EV lifts it well above diffuse white.
pub(crate) fn hdr_frame() -> RawFrame {
    colored_frame(46, 31, Orientation::Normal)
}

/// Noise reduction in the brighter part of the photo, which reaches above diffuse white.
pub(crate) fn local_detail_recipe() -> EditRecipe {
    let mut recipe = standard_dynamic_recipe();
    recipe.light.exposure_ev = 1.5;
    let bright = MaskShape::Luminance(LuminanceRange {
        low: 0.4,
        high: 1.0,
        feather_low: 0.2,
        feather_high: 0.0,
    });
    recipe.local.layers = with_unique_ids(vec![layer(
        vec![component(MaskMode::Add, false, bright)],
        LocalSettings {
            detail: LocalDetail {
                luminance_noise: 0.8,
                chroma_noise: 0.6,
                ..LocalDetail::default()
            },
            ..LocalSettings::default()
        },
    )]);
    recipe
}
