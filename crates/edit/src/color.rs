//! Color-stage recipe settings.

use serde::{Deserialize, Serialize};

use crate::{
    COLOR_GRADING_RANGE, CameraProfileSelection, EditError, HSL_HUE_RANGE, HSL_LUMINANCE_RANGE,
    HSL_SATURATION_RANGE, SATURATION_RANGE, TEMPERATURE_RANGE, TINT_RANGE, VIBRANCE_RANGE,
    WHITE_BALANCE_MULTIPLIER_RANGE,
};

pub const HSL_CHANNEL_COUNT: usize = 8;

/// White-balance selection for a RAW recipe. Manual multipliers are relative
/// to the decoder's As Shot gains. Temperature is camera-calibrated, while
/// Tint is an offset around the As Shot locus position.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum WhiteBalance {
    AsShot,
    ManualMultipliers { red: f32, green: f32, blue: f32 },
    TemperatureTint { temperature: f32, tint: f32 },
}

impl Default for WhiteBalance {
    fn default() -> Self {
        Self::TemperatureTint {
            temperature: TEMPERATURE_RANGE.neutral,
            tint: TINT_RANGE.neutral,
        }
    }
}

impl WhiteBalance {
    pub(crate) fn validate(self) -> Result<(), EditError> {
        match self {
            Self::AsShot => Ok(()),
            Self::ManualMultipliers { red, green, blue } => {
                WHITE_BALANCE_MULTIPLIER_RANGE.check("color.white_balance.red", red)?;
                WHITE_BALANCE_MULTIPLIER_RANGE.check("color.white_balance.green", green)?;
                WHITE_BALANCE_MULTIPLIER_RANGE.check("color.white_balance.blue", blue)
            }
            Self::TemperatureTint { temperature, tint } => {
                TEMPERATURE_RANGE.check("color.white_balance.temperature", temperature)?;
                TINT_RANGE.check("color.white_balance.tint", tint)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HslChannelAdjustments {
    #[serde(default)]
    pub hue: f32,
    #[serde(default)]
    pub saturation: f32,
    #[serde(default)]
    pub luminance: f32,
}

impl Default for HslChannelAdjustments {
    fn default() -> Self {
        Self {
            hue: HSL_HUE_RANGE.neutral,
            saturation: HSL_SATURATION_RANGE.neutral,
            luminance: HSL_LUMINANCE_RANGE.neutral,
        }
    }
}

impl HslChannelAdjustments {
    /// Whether all three controls on this color band are neutral zero.
    #[must_use]
    pub fn is_neutral(self) -> bool {
        self.hue == 0.0 && self.saturation == 0.0 && self.luminance == 0.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HslAdjustments {
    #[serde(default = "default_hsl_channels")]
    pub channels: [HslChannelAdjustments; HSL_CHANNEL_COUNT],
}

impl Default for HslAdjustments {
    fn default() -> Self {
        Self {
            channels: default_hsl_channels(),
        }
    }
}

impl HslAdjustments {
    /// Whether every HSL channel is neutral zero.
    #[must_use]
    pub fn is_neutral(&self) -> bool {
        self.channels.iter().all(|channel| channel.is_neutral())
    }
}

/// Three-way scene-linear RGB tint strengths. Each group is a chroma tint
/// applied with a luminance-preserving positive multiplier; it is deliberately
/// not a lift/gamma/gain or color-wheel grade.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ColorGradingAdjustments {
    #[serde(default)]
    pub shadows: [f32; 3],
    #[serde(default)]
    pub midtones: [f32; 3],
    #[serde(default)]
    pub highlights: [f32; 3],
}

impl Default for ColorGradingAdjustments {
    fn default() -> Self {
        Self {
            shadows: [COLOR_GRADING_RANGE.neutral; 3],
            midtones: [COLOR_GRADING_RANGE.neutral; 3],
            highlights: [COLOR_GRADING_RANGE.neutral; 3],
        }
    }
}

impl ColorGradingAdjustments {
    /// Whether shadows, midtones and highlights grading are all neutral zero.
    #[must_use]
    pub fn is_neutral(self) -> bool {
        self.shadows == [0.0; 3] && self.midtones == [0.0; 3] && self.highlights == [0.0; 3]
    }
}

/// Global color controls. White balance remains upstream of the camera matrix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorAdjustments {
    #[serde(default)]
    pub camera_profile: CameraProfileSelection,
    #[serde(default)]
    pub white_balance: WhiteBalance,
    #[serde(default = "neutral_saturation")]
    pub saturation: f32,
    #[serde(default)]
    pub vibrance: f32,
    #[serde(default)]
    pub hsl: HslAdjustments,
    #[serde(default)]
    pub grading: ColorGradingAdjustments,
}

impl Default for ColorAdjustments {
    fn default() -> Self {
        Self {
            camera_profile: CameraProfileSelection::Automatic,
            white_balance: WhiteBalance::default(),
            saturation: SATURATION_RANGE.neutral,
            vibrance: VIBRANCE_RANGE.neutral,
            hsl: HslAdjustments::default(),
            grading: ColorGradingAdjustments::default(),
        }
    }
}

impl ColorAdjustments {
    pub(crate) fn validate(&self) -> Result<(), EditError> {
        if let CameraProfileSelection::Matrix(profile) = &self.camera_profile {
            profile.validate().map_err(|error| EditError {
                field: "color.camera_profile",
                reason: error.to_string(),
            })?;
        }
        SATURATION_RANGE.check("color.saturation", self.saturation)?;
        VIBRANCE_RANGE.check("color.vibrance", self.vibrance)?;
        for channel in self.hsl.channels {
            HSL_HUE_RANGE.check("color.hsl.hue", channel.hue)?;
            HSL_SATURATION_RANGE.check("color.hsl.saturation", channel.saturation)?;
            HSL_LUMINANCE_RANGE.check("color.hsl.luminance", channel.luminance)?;
        }
        for grade in [
            self.grading.shadows,
            self.grading.midtones,
            self.grading.highlights,
        ] {
            for value in grade {
                COLOR_GRADING_RANGE.check("color.grading", value)?;
            }
        }
        self.white_balance.validate()
    }
}

const fn neutral_saturation() -> f32 {
    SATURATION_RANGE.neutral
}

fn default_hsl_channels() -> [HslChannelAdjustments; HSL_CHANNEL_COUNT] {
    [HslChannelAdjustments::default(); HSL_CHANNEL_COUNT]
}
