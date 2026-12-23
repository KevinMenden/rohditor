//! What each parameter does and its unit, so that a tool can describe it to
//! an agent. Values are always recipe values, as [`Parameter::get`] returns
//! them: a frontend may show them scaled (contrast `0.25` as `+25`), but the
//! named-parameter API does not.

use super::Parameter;

/// The unit of a parameter's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParameterUnit {
    /// Stops of exposure.
    Ev,
    /// Correlated color temperature in kelvin.
    Kelvin,
    /// Degrees on the hue circle.
    Degrees,
    /// Pixels of the source image.
    Pixels,
    /// A whole number; a fractional value is rounded.
    Count,
    /// A plain number whose meaning the description gives, usually an amount
    /// from 0 to 1 or a signed amount from -1 to 1.
    Unitless,
}

impl Parameter {
    /// The unit of the parameter's value.
    #[must_use]
    pub const fn unit(self) -> ParameterUnit {
        match self {
            Self::Exposure => ParameterUnit::Ev,
            Self::Temperature => ParameterUnit::Kelvin,
            Self::DefringePurpleHueStart
            | Self::DefringePurpleHueEnd
            | Self::DefringeGreenHueStart
            | Self::DefringeGreenHueEnd => ParameterUnit::Degrees,
            Self::CaptureRadius => ParameterUnit::Pixels,
            Self::FalseColorSteps => ParameterUnit::Count,
            _ => ParameterUnit::Unitless,
        }
    }

    /// A one-sentence description of what the parameter does.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Temperature => {
                "White balance temperature the photo is corrected for: higher values make it warmer."
            }
            Self::Tint => "White balance tint: positive is more magenta, negative more green.",
            Self::Exposure => "Overall brightness change in stops.",
            Self::Contrast => "Tonal contrast around the midtones.",
            Self::Highlights => "Brightens or recovers the bright tones.",
            Self::Shadows => "Brightens or deepens the dark tones.",
            Self::Whites => "Moves the white point: the brightest tones.",
            Self::Blacks => "Moves the black point: the darkest tones.",
            Self::Texture => "Local contrast of fine detail; negative softens it.",
            Self::Clarity => "Local contrast of midtone structure; negative softens it.",
            Self::Dehaze => "Removes haze; negative adds it.",
            Self::Saturation => "Saturation of every color: 0 is black and white, 1 unchanged.",
            Self::Vibrance => "Saturation weighted toward the muted colors, sparing skin tones.",
            Self::HslHue(_) => {
                "Hue shift of one color mixer color: ±1 moves it 45° toward its neighbouring hues."
            }
            Self::HslSaturation(_) => "Saturation of one color mixer color.",
            Self::HslLuminance(_) => "Brightness of one color mixer color.",
            Self::BlackAndWhiteMix(_) => {
                "How bright one color becomes in black and white: positive lighter, negative \
                 darker; used only while black and white mode is on."
            }
            Self::GradingShadows(_) => "Strength of one RGB channel in the tint of the shadows.",
            Self::GradingMidtones(_) => "Strength of one RGB channel in the tint of the midtones.",
            Self::GradingHighlights(_) => {
                "Strength of one RGB channel in the tint of the highlights."
            }
            Self::HighlightClipThreshold => {
                "Level, relative to the sensor's white level, above which the Clip highlight \
                 method clips; used only when that method is selected."
            }
            Self::HighlightDetectionThreshold => {
                "Level, relative to the sensor's white level, above which the Opposed highlight \
                 method treats a sample as clipped; used only when that method is selected."
            }
            Self::ChromaNoiseReduction => "Strength of color noise reduction.",
            Self::LuminanceNoiseReduction => "Strength of luminance noise reduction.",
            Self::LuminanceDetail => {
                "How much fine texture luminance noise reduction keeps; needs luminance noise \
                 reduction above 0."
            }
            Self::NeuralDenoise => {
                "How much of the noise the neural demosaic removed stays removed: 1 all of it, \
                 0 none; used only with the neural demosaic."
            }
            Self::CaptureAmount => "Strength of capture sharpening; 0 switches it off.",
            Self::CaptureRadius => {
                "Size of the detail capture sharpening restores; needs an amount above 0."
            }
            Self::CaptureNoise => {
                "How much capture sharpening spares noisy flat areas; needs an amount above 0."
            }
            Self::FalseColorSteps => {
                "Passes of false-color (moiré) suppression; each removes more color from fine \
                 patterns."
            }
            Self::DefringePurpleAmount => "Strength of removing purple fringes along edges.",
            Self::DefringePurpleHueStart => {
                "Start of the hue range treated as purple fringing; the range spans 10° to 90°."
            }
            Self::DefringePurpleHueEnd => {
                "End of the hue range treated as purple fringing; the range spans 10° to 90°."
            }
            Self::DefringeGreenAmount => "Strength of removing green fringes along edges.",
            Self::DefringeGreenHueStart => {
                "Start of the hue range treated as green fringing; the range spans 10° to 90°."
            }
            Self::DefringeGreenHueEnd => {
                "End of the hue range treated as green fringing; the range spans 10° to 90°."
            }
            Self::VignetteAmount => {
                "Post-crop vignette: negative darkens the edges, positive brightens them."
            }
            Self::VignetteMidpoint => {
                "Where the vignette falloff is half way, from near the centre (0) to past the \
                 edges (1)."
            }
            Self::VignetteRoundness => {
                "Vignette shape: -1 a rounded rectangle, 0 an ellipse following the frame, \
                 1 a circle."
            }
            Self::VignetteFeather => "Width of the vignette falloff, from hard (0) to gradual (1).",
            Self::VignetteHighlights => "How much a darkening vignette spares bright areas.",
            Self::GrainAmount => "Strength of the film grain.",
            Self::GrainSize => "Size of the film grain, from finest (0) to coarsest (1).",
            Self::GrainRoughness => "Roughness of the film grain, from smooth (0) to rough (1).",
        }
    }
}
