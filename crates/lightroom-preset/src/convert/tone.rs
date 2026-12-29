//! Exposure, the tone sliders and Presence.

use rohditor_edit::Parameter;

use super::Draft;
use crate::factors;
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
    draft.slide(Parameter::Contrast, contrast, factors::CONTRAST);
    for (parameter, key, factor) in [
        (Parameter::Highlights, "Highlights2012", factors::HIGHLIGHTS),
        (Parameter::Shadows, "Shadows2012", factors::SHADOWS),
        (Parameter::Whites, "Whites2012", factors::WHITES),
        (Parameter::Blacks, "Blacks2012", factors::BLACKS),
        (Parameter::Texture, "Texture", factors::TEXTURE),
        (Parameter::Dehaze, "Dehaze", factors::DEHAZE),
    ] {
        draft.slide(parameter, settings.number(key), factor);
    }
    let clarity = settings.first_number(&["Clarity2012", "Clarity"]);
    draft.slide(Parameter::Clarity, clarity, factors::CLARITY);
}

/// Older presets have one switch per slider; the one for exposure stands for all.
pub(super) fn asks_for_auto_tone(settings: &Settings) -> bool {
    ["AutoTone", "AutoExposure"]
        .iter()
        .any(|key| settings.switch(key) == Some(true))
}
