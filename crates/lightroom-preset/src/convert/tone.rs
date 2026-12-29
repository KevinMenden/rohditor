//! Exposure, the tone sliders and Presence.

use rohditor_edit::Parameter;

use super::Draft;
use crate::strengths;
use crate::value::Settings;

/// Where the contrast slider of the process versions before 2012 did nothing.
const OLD_NEUTRAL_CONTRAST: f32 = 25.0;

pub(super) fn convert(settings: &Settings, draft: &mut Draft) {
    // Both are stops.
    draft.slide(
        Parameter::Exposure,
        settings.first_number(&["Exposure2012", "Exposure"]),
        1.0,
    );
    let contrast = settings.number("Contrast2012").or_else(|| {
        let contrast = settings.number("Contrast")?;
        Some(contrast - OLD_NEUTRAL_CONTRAST)
    });
    draft.slide(Parameter::Contrast, contrast, strengths::CONTRAST);
    for (parameter, key, strength) in [
        (
            Parameter::Highlights,
            "Highlights2012",
            strengths::HIGHLIGHTS,
        ),
        (Parameter::Shadows, "Shadows2012", strengths::SHADOWS),
        (Parameter::Whites, "Whites2012", strengths::WHITES),
        (Parameter::Blacks, "Blacks2012", strengths::BLACKS),
        (Parameter::Texture, "Texture", strengths::TEXTURE),
        (Parameter::Dehaze, "Dehaze", strengths::DEHAZE),
    ] {
        draft.slide(parameter, settings.number(key), strength);
    }
    let clarity = settings.first_number(&["Clarity2012", "Clarity"]);
    draft.slide(Parameter::Clarity, clarity, strengths::CLARITY);
}

/// Older presets have one switch per slider; the one for exposure stands for all.
pub(super) fn asks_for_auto_tone(settings: &Settings) -> bool {
    ["AutoTone", "AutoExposure"]
        .iter()
        .any(|key| settings.switch(key) == Some(true))
}
