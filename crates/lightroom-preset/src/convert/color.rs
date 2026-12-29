//! Saturation, the color mixer, black and white, and color grading.

use rohditor_edit::{GradingTint, GradingTones, HSL_CHANNEL_COUNT, Parameter, RecipeSection};

use super::Draft;
use crate::strengths;
use crate::value::Settings;

/// Lightroom's names of our color mixer channels, in the same order.
const COLORS: [&str; HSL_CHANNEL_COUNT] = [
    "Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta",
];

pub(super) fn convert(settings: &Settings, draft: &mut Draft) {
    draft.slide(
        Parameter::Saturation,
        settings.number("Saturation"),
        strengths::SATURATION,
    );
    draft.slide(
        Parameter::Vibrance,
        settings.number("Vibrance"),
        strengths::VIBRANCE,
    );
    if settings.group_on("EnableColorAdjustments") {
        color_mixer(settings, draft);
    }
    black_and_white(settings, draft);
    if settings.group_on("EnableSplitToning") {
        color_grading(settings, draft);
    }
}

fn color_mixer(settings: &Settings, draft: &mut Draft) {
    for (channel, color) in COLORS.into_iter().enumerate() {
        for (parameter, slider, strength) in [
            (Parameter::HslHue(channel), "Hue", strengths::MIXER_HUE),
            (
                Parameter::HslSaturation(channel),
                "Saturation",
                strengths::MIXER_SATURATION,
            ),
            (
                Parameter::HslLuminance(channel),
                "Luminance",
                strengths::MIXER_LUMINANCE,
            ),
        ] {
            let amount = settings.number(&format!("{slider}Adjustment{color}"));
            draft.slide(parameter, amount, strength);
        }
    }
}

/// The switch and the mixer. The switch is no [`Parameter`], so a preset that has it sets the
/// whole section.
fn black_and_white(settings: &Settings, draft: &mut Draft) {
    let treatment = settings.text("Treatment").and_then(|name| match name {
        "Black & White" => Some(true),
        "Color" => Some(false),
        _ => None,
    });
    if let Some(gray) = settings.switch("ConvertToGrayscale").or(treatment) {
        draft.recipe.color.black_and_white.enabled = gray;
        draft.sections.push(RecipeSection::BlackAndWhite);
    }
    if settings.group_on("EnableGrayscaleMix") {
        for (channel, color) in COLORS.into_iter().enumerate() {
            draft.slide(
                Parameter::BlackAndWhiteMix(channel),
                settings.number(&format!("GrayMixer{color}")),
                strengths::BLACK_AND_WHITE_MIX,
            );
        }
    }
}

/// Split toning is color grading without midtones. Lightroom still writes its names for the
/// shadows and highlights of color grading.
fn color_grading(settings: &Settings, draft: &mut Draft) {
    let everywhere = tint(
        settings.number("ColorGradeGlobalHue"),
        settings.number("ColorGradeGlobalSat"),
    );
    for (tones, hue_keys, saturation_keys) in [
        (
            GradingTones::Shadows,
            &["ColorGradeShadowHue", "SplitToningShadowHue"][..],
            &["ColorGradeShadowSat", "SplitToningShadowSaturation"][..],
        ),
        (
            GradingTones::Midtones,
            &["ColorGradeMidtoneHue"],
            &["ColorGradeMidtoneSat"],
        ),
        (
            GradingTones::Highlights,
            &["ColorGradeHighlightHue", "SplitToningHighlightHue"],
            &["ColorGradeHighlightSat", "SplitToningHighlightSaturation"],
        ),
    ] {
        let hue = settings.first_number(hue_keys);
        let saturation = settings.first_number(saturation_keys);
        if saturation.is_none() && everywhere == GradingTint::default() {
            continue;
        }
        // We have no wheel for all tones at once, so each of the three gets that tint.
        let own = tint(hue, saturation);
        let mixed = GradingTint::new(own.x + everywhere.x, own.y + everywhere.y);
        let parameters = match tones {
            GradingTones::Shadows => Parameter::GradingShadows,
            GradingTones::Midtones => Parameter::GradingMidtones,
            GradingTones::Highlights => Parameter::GradingHighlights,
        };
        for (channel, value) in mixed.to_rgb().into_iter().enumerate() {
            draft.set(parameters(channel), value);
        }
    }
}

/// `hue` is in degrees, with the primaries where our wheel has them.
fn tint(hue: Option<f32>, saturation: Option<f32>) -> GradingTint {
    let hue = hue.unwrap_or(0.0).to_radians();
    let strength = saturation.unwrap_or(0.0).max(0.0) * strengths::GRADING;
    GradingTint::new(strength * hue.cos(), strength * hue.sin())
}
