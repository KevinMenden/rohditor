//! Stable names of the parameters, for agents and command plugins.
//!
//! A name is dot-separated, lowercase, with kebab-case words: the area of the
//! recipe first, then the parameter (`light.exposure`, `color.hsl.red.hue`).
//! Names are part of the parameter API and are independent of the recipe's
//! JSON layout, so the recipe can change without breaking a tool. Never rename
//! a parameter casually: see [`PARAMETER_API_VERSION`].

use super::Parameter;
use crate::HSL_CHANNEL_COUNT;

/// Version of the parameter API (names, units and value meanings), as
/// `(major, minor)`. Adding a name is a minor bump; renaming or removing one,
/// or changing what its value means, is a major bump.
pub const PARAMETER_API_VERSION: (u32, u32) = (1, 2);

/// The color mixer's names, by channel: hue, saturation and luminance.
const HSL_NAMES: [[&str; 3]; HSL_CHANNEL_COUNT] = [
    [
        "color.hsl.red.hue",
        "color.hsl.red.saturation",
        "color.hsl.red.luminance",
    ],
    [
        "color.hsl.orange.hue",
        "color.hsl.orange.saturation",
        "color.hsl.orange.luminance",
    ],
    [
        "color.hsl.yellow.hue",
        "color.hsl.yellow.saturation",
        "color.hsl.yellow.luminance",
    ],
    [
        "color.hsl.green.hue",
        "color.hsl.green.saturation",
        "color.hsl.green.luminance",
    ],
    [
        "color.hsl.aqua.hue",
        "color.hsl.aqua.saturation",
        "color.hsl.aqua.luminance",
    ],
    [
        "color.hsl.blue.hue",
        "color.hsl.blue.saturation",
        "color.hsl.blue.luminance",
    ],
    [
        "color.hsl.purple.hue",
        "color.hsl.purple.saturation",
        "color.hsl.purple.luminance",
    ],
    [
        "color.hsl.magenta.hue",
        "color.hsl.magenta.saturation",
        "color.hsl.magenta.luminance",
    ],
];

/// The black and white mixer's names, by color mixer channel.
const BLACK_AND_WHITE_NAMES: [&str; HSL_CHANNEL_COUNT] = [
    "color.black-and-white.red",
    "color.black-and-white.orange",
    "color.black-and-white.yellow",
    "color.black-and-white.green",
    "color.black-and-white.aqua",
    "color.black-and-white.blue",
    "color.black-and-white.purple",
    "color.black-and-white.magenta",
];

/// Color grading's names, by tonal range: the red, green and blue offsets.
const GRADING_NAMES: [[&str; 3]; 3] = [
    [
        "color.grading.shadows.red",
        "color.grading.shadows.green",
        "color.grading.shadows.blue",
    ],
    [
        "color.grading.midtones.red",
        "color.grading.midtones.green",
        "color.grading.midtones.blue",
    ],
    [
        "color.grading.highlights.red",
        "color.grading.highlights.green",
        "color.grading.highlights.blue",
    ],
];

impl Parameter {
    /// The parameter's stable name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Temperature => "white-balance.temperature",
            Self::Tint => "white-balance.tint",
            Self::Exposure => "light.exposure",
            Self::Contrast => "light.contrast",
            Self::Highlights => "light.highlights",
            Self::Shadows => "light.shadows",
            Self::Whites => "light.whites",
            Self::Blacks => "light.blacks",
            Self::Texture => "presence.texture",
            Self::Clarity => "presence.clarity",
            Self::Dehaze => "presence.dehaze",
            Self::Saturation => "color.saturation",
            Self::Vibrance => "color.vibrance",
            Self::HslHue(channel) => HSL_NAMES[channel][0],
            Self::HslSaturation(channel) => HSL_NAMES[channel][1],
            Self::HslLuminance(channel) => HSL_NAMES[channel][2],
            Self::BlackAndWhiteMix(channel) => BLACK_AND_WHITE_NAMES[channel],
            Self::GradingShadows(channel) => GRADING_NAMES[0][channel],
            Self::GradingMidtones(channel) => GRADING_NAMES[1][channel],
            Self::GradingHighlights(channel) => GRADING_NAMES[2][channel],
            Self::HighlightClipThreshold => "highlight-reconstruction.clip-threshold",
            Self::HighlightDetectionThreshold => "highlight-reconstruction.detection-threshold",
            Self::ChromaNoiseReduction => "noise-reduction.chroma",
            Self::LuminanceNoiseReduction => "noise-reduction.luminance",
            Self::LuminanceDetail => "noise-reduction.luminance-detail",
            Self::NeuralDenoise => "noise-reduction.neural",
            Self::CaptureAmount => "capture-sharpening.amount",
            Self::CaptureRadius => "capture-sharpening.radius",
            Self::CaptureNoise => "capture-sharpening.noise-protection",
            Self::FalseColorSteps => "false-color.steps",
            Self::DefringePurpleAmount => "defringe.purple.amount",
            Self::DefringePurpleHueStart => "defringe.purple.hue-start",
            Self::DefringePurpleHueEnd => "defringe.purple.hue-end",
            Self::DefringeGreenAmount => "defringe.green.amount",
            Self::DefringeGreenHueStart => "defringe.green.hue-start",
            Self::DefringeGreenHueEnd => "defringe.green.hue-end",
            Self::VignetteAmount => "effects.vignette.amount",
            Self::VignetteMidpoint => "effects.vignette.midpoint",
            Self::VignetteRoundness => "effects.vignette.roundness",
            Self::VignetteFeather => "effects.vignette.feather",
            Self::VignetteHighlights => "effects.vignette.highlight-protection",
            Self::GrainAmount => "effects.grain.amount",
            Self::GrainSize => "effects.grain.size",
            Self::GrainRoughness => "effects.grain.roughness",
        }
    }

    /// The parameter with this stable name, if there is one.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::all().find(|parameter| parameter.name() == name)
    }
}
