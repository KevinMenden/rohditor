// Recipe assembly remains the public edit-domain implementation.
use rohditor_camera_profile::MatrixCameraProfile;
use rohditor_image::Orientation;
use serde::de::Error as _;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

#[path = "geometry.rs"]
mod geometry;
#[path = "light.rs"]
mod light;
#[path = "optics.rs"]
mod optics;
#[path = "rendering.rs"]
mod rendering;

pub use geometry::{
    CROP_TOLERANCE_PIXELS, GeometryAdjustments, Keystone, NormalizedCropRect,
    STRAIGHTEN_LIMIT_DEGREES, TransformedCanvas, canonical_degrees, straighten_angle_for_line,
};
pub(crate) use light::sample_lut;
pub use light::{LIGHT_TONE_LUT_SIZE, LightToneLut, ToneSliders, tone_slider_at};
pub use optics::{LensCorrection, LensProfileSelection, OpticsAdjustments};
pub use rendering::{
    MatchedLook, ROHDITOR_MATCHED_PROCESS_VERSION, ROHDITOR_STANDARD_PROCESS_VERSION,
    RenderingAdjustments, RenderingProfileSelection,
};

use crate::{
    CaptureSharpening, ChannelCurves, Defringe, EffectsAdjustments, FalseColorSuppression,
    LocalAdjustments, NoiseReduction, PresenceAdjustments, ToneCurve,
};
use color_adjustments::*;
use color_settings::WhiteBalance;
use light_settings::*;
use profile_settings::CameraProfileSelection;
use raw_settings::*;

/// Validation errors for serialized, non-destructive edit recipes.
#[derive(Debug, Error, PartialEq, Eq)]
#[error("invalid edit recipe field {field}: {reason}")]
pub struct EditError {
    pub field: &'static str,
    pub reason: String,
}

/// Schema version of the current non-destructive edit recipe.
pub const EDIT_RECIPE_SCHEMA_VERSION: u32 = 24;
const LEGACY_EDIT_RECIPE_SCHEMA_VERSION: u32 = 1;
const PREVIOUS_EDIT_RECIPE_SCHEMA_VERSION: u32 = 2;
const PREVIOUS_RAW_EDIT_RECIPE_SCHEMA_VERSION: u32 = 3;
const PREVIOUS_HIGHLIGHT_EDIT_RECIPE_SCHEMA_VERSION: u32 = 4;
const PREVIOUS_LOCAL_RATIOS_EDIT_RECIPE_SCHEMA_VERSION: u32 = 5;
const PREVIOUS_OPPOSED_EDIT_RECIPE_SCHEMA_VERSION: u32 = 6;
const PREVIOUS_CAMERA_PROFILE_EDIT_RECIPE_SCHEMA_VERSION: u32 = 7;
const PREVIOUS_OPTICS_EDIT_RECIPE_SCHEMA_VERSION: u32 = 8;
const PREVIOUS_WHITE_BALANCE_EDIT_RECIPE_SCHEMA_VERSION: u32 = 9;
/// Schemas 10 to 23 load as they are, with fields added since at their defaults. Up to 19 the
/// tone curve was four offsets, and those curves are dropped to the identity; up to 20 mask
/// layers had no texture, clarity or dehaze; up to 21 there were no effects; up to 22 there was
/// no straighten angle; up to 23 there was no keystone correction.
const PREVIOUS_KEYSTONE_EDIT_RECIPE_SCHEMA_VERSION: u32 = 23;

/// Inclusive range and neutral value for one adjustment parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParameterRange {
    pub minimum: f32,
    pub maximum: f32,
    pub neutral: f32,
}

impl ParameterRange {
    #[must_use]
    pub fn contains(self, value: f32) -> bool {
        value.is_finite() && value >= self.minimum && value <= self.maximum
    }
}

/// The straighten slider: ±[`STRAIGHTEN_LIMIT_DEGREES`].
pub const STRAIGHTEN_RANGE: ParameterRange = ParameterRange {
    minimum: -(STRAIGHTEN_LIMIT_DEGREES as f32),
    maximum: STRAIGHTEN_LIMIT_DEGREES as f32,
    neutral: 0.0,
};

/// Each keystone amount, shown as -100 to 100.
pub const KEYSTONE_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};

pub const EXPOSURE_EV_RANGE: ParameterRange = ParameterRange {
    minimum: -5.0,
    maximum: 5.0,
    neutral: 0.0,
};
pub const CONTRAST_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const SATURATION_RANGE: ParameterRange = ParameterRange {
    minimum: 0.0,
    maximum: 2.0,
    neutral: 1.0,
};
pub const HIGHLIGHTS_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const SHADOWS_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const WHITES_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const BLACKS_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const VIBRANCE_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const WHITE_BALANCE_MULTIPLIER_RANGE: ParameterRange = ParameterRange {
    minimum: 0.25,
    maximum: 4.0,
    neutral: 1.0,
};
pub const TEMPERATURE_RANGE: ParameterRange = ParameterRange {
    minimum: 2_000.0,
    maximum: 25_000.0,
    neutral: 6_500.0,
};
pub const TINT_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const HIGHLIGHT_THRESHOLD_RANGE: ParameterRange = ParameterRange {
    minimum: 0.5,
    maximum: 1.5,
    neutral: 1.0,
};
pub const HSL_HUE_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const HSL_SATURATION_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const HSL_LUMINANCE_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};
pub const COLOR_GRADING_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};

pub const HSL_CHANNEL_COUNT: usize = 8;

pub(super) mod color_settings {
    use super::*;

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
}

/// Camera color transform selected for a recipe. Automatic is intentionally
/// the default and retains the decoder's existing matrix behavior.
pub(super) mod profile_settings {
    use super::*;

    #[derive(Debug, Clone, Default, PartialEq)]
    pub enum CameraProfileSelection {
        #[default]
        Automatic,
        Matrix(MatrixCameraProfile),
    }

    impl Serialize for CameraProfileSelection {
        fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            let mut fields = serializer.serialize_struct("CameraProfileSelection", 2)?;
            match self {
                Self::Automatic => {
                    fields.serialize_field("mode", "automatic")?;
                    fields.serialize_field("profile", &Option::<&MatrixCameraProfile>::None)?;
                }
                Self::Matrix(profile) => {
                    fields.serialize_field("mode", "matrix")?;
                    fields.serialize_field("profile", profile)?;
                }
            }
            fields.end()
        }
    }

    impl<'de> Deserialize<'de> for CameraProfileSelection {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            #[derive(Deserialize)]
            struct Fields {
                mode: String,
                #[serde(default)]
                profile: Option<MatrixCameraProfile>,
            }

            let fields = Fields::deserialize(deserializer)?;
            match fields.mode.as_str() {
                "automatic" if fields.profile.is_none() => Ok(Self::Automatic),
                "matrix" => fields.profile.map(Self::Matrix).ok_or_else(|| {
                    D::Error::custom("matrix camera profile selection is missing profile")
                }),
                "automatic" => Err(D::Error::custom(
                    "automatic camera profile selection must not include a profile",
                )),
                other => Err(D::Error::custom(format!(
                    "unknown camera profile selection mode {other}"
                ))),
            }
        }
    }
}

/// Destructive RAW-stage highlight handling. Clip is the default so the
/// initial developed image has a useful treatment for clipped highlights.
pub(super) mod raw_settings {
    use super::*;

    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum HighlightMethod {
        #[default]
        Clip,
        Off,
        Opposed,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    pub struct ClipAdjustments {
        #[serde(default = "default_highlight_threshold")]
        pub threshold: f32,
    }

    impl Default for ClipAdjustments {
        fn default() -> Self {
            Self {
                threshold: HIGHLIGHT_THRESHOLD_RANGE.neutral,
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    pub struct OpposedAdjustments {
        #[serde(default = "default_opposed_detection_threshold")]
        pub detection_threshold: f32,
    }

    impl Default for OpposedAdjustments {
        fn default() -> Self {
            Self {
                detection_threshold: HIGHLIGHT_THRESHOLD_RANGE.neutral,
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Serialize)]
    pub struct HighlightAdjustments {
        #[serde(default)]
        pub method: HighlightMethod,
        #[serde(default)]
        pub clip: ClipAdjustments,
        #[serde(default)]
        pub opposed: OpposedAdjustments,
    }

    impl Default for HighlightAdjustments {
        fn default() -> Self {
            Self {
                method: HighlightMethod::Clip,
                clip: ClipAdjustments::default(),
                opposed: OpposedAdjustments::default(),
            }
        }
    }

    /// Highlight method as recorded in serialized recipes. `local_ratios` was
    /// removed in schema 19 (superseded by Opposed); old sidecars keep
    /// loading it and map onto `Opposed`, mirroring how schema 4 stored
    /// Clip's threshold directly.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum WireHighlightMethod {
        #[default]
        Clip,
        Off,
        LocalRatios,
        Opposed,
    }

    /// Removed in schema 19; kept only to carry an old recipe's active
    /// detection threshold into Opposed.
    #[derive(Deserialize)]
    struct LegacyLocalRatioAdjustments {
        #[serde(default = "default_highlight_threshold")]
        detection_threshold: f32,
    }

    #[derive(Deserialize)]
    struct HighlightAdjustmentsFields {
        #[serde(default)]
        method: WireHighlightMethod,
        #[serde(default)]
        clip: Option<ClipAdjustments>,
        #[serde(default)]
        local_ratios: Option<LegacyLocalRatioAdjustments>,
        #[serde(default)]
        opposed: Option<OpposedAdjustments>,
        // Schema version 4 stored Clip's threshold directly on this object.
        #[serde(default, rename = "threshold")]
        legacy_threshold: Option<f32>,
    }

    impl<'de> Deserialize<'de> for HighlightAdjustments {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            let fields = HighlightAdjustmentsFields::deserialize(deserializer)?;
            let mut clip = fields.clip.unwrap_or_default();
            if let Some(threshold) = fields.legacy_threshold {
                clip.threshold = threshold;
            }
            let method = match fields.method {
                WireHighlightMethod::Clip => HighlightMethod::Clip,
                WireHighlightMethod::Off => HighlightMethod::Off,
                WireHighlightMethod::LocalRatios | WireHighlightMethod::Opposed => {
                    HighlightMethod::Opposed
                }
            };
            let mut opposed = fields.opposed.unwrap_or_default();
            if fields.method == WireHighlightMethod::LocalRatios {
                // The removed method was the active one, so its detection
                // threshold is the value the user actually set.
                if let Some(local_ratios) = fields.local_ratios {
                    opposed.detection_threshold = local_ratios.detection_threshold;
                }
            }
            Ok(Self {
                method,
                clip,
                opposed,
            })
        }
    }

    #[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
    pub struct RawAdjustments {
        #[serde(default)]
        pub highlights: HighlightAdjustments,
    }
}

/// Exposure is scene-referred. The remaining Light controls are applied after
/// the selected base rendering and operate on its linear display-rendered result.
pub(super) mod light_settings {
    use super::*;

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct LightAdjustments {
        #[serde(default)]
        pub exposure_ev: f32,
        #[serde(default)]
        pub contrast: f32,
        #[serde(default)]
        pub highlights: f32,
        #[serde(default)]
        pub shadows: f32,
        #[serde(default)]
        pub whites: f32,
        #[serde(default)]
        pub blacks: f32,
        #[serde(default)]
        pub tone_curve: ToneCurve,
        /// Per-channel curves, applied right after `tone_curve`.
        #[serde(default)]
        pub channel_curves: ChannelCurves,
    }

    impl Default for LightAdjustments {
        fn default() -> Self {
            Self {
                exposure_ev: EXPOSURE_EV_RANGE.neutral,
                contrast: CONTRAST_RANGE.neutral,
                highlights: HIGHLIGHTS_RANGE.neutral,
                shadows: SHADOWS_RANGE.neutral,
                whites: WHITES_RANGE.neutral,
                blacks: BLACKS_RANGE.neutral,
                tone_curve: ToneCurve::default(),
                channel_curves: ChannelCurves::default(),
            }
        }
    }

    impl LightAdjustments {
        /// The five tone sliders that feed [`LightToneLut`].
        #[must_use]
        pub const fn tone_sliders(&self) -> ToneSliders {
            ToneSliders {
                contrast: self.contrast,
                highlights: self.highlights,
                shadows: self.shadows,
                whites: self.whites,
                blacks: self.blacks,
            }
        }
    }
}

pub(super) mod color_adjustments {
    use super::*;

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
}

/// Serializable, non-destructive global edits.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EditRecipe {
    pub schema_version: u32,
    #[serde(default)]
    pub raw: RawAdjustments,
    #[serde(default)]
    pub optics: OpticsAdjustments,
    pub rendering: RenderingAdjustments,
    pub false_color: FalseColorSuppression,
    pub noise_reduction: NoiseReduction,
    pub capture_sharpening: CaptureSharpening,
    /// Applied after optics (see the spatial stage), not in the detail stage.
    pub defringe: Defringe,
    pub light: LightAdjustments,
    pub color: ColorAdjustments,
    /// Texture, clarity and dehaze: spatial, applied after every other adjustment.
    #[serde(default)]
    pub presence: PresenceAdjustments,
    /// Post-crop vignette and grain: in output coordinates, after every other adjustment.
    #[serde(default)]
    pub effects: EffectsAdjustments,
    pub geometry: GeometryAdjustments,
    /// Mask layers applied on top of the global adjustments.
    #[serde(default)]
    pub local: LocalAdjustments,
}

impl Default for EditRecipe {
    fn default() -> Self {
        Self {
            schema_version: EDIT_RECIPE_SCHEMA_VERSION,
            raw: RawAdjustments::default(),
            optics: OpticsAdjustments::default(),
            rendering: RenderingAdjustments::default(),
            false_color: FalseColorSuppression::default(),
            noise_reduction: NoiseReduction::default(),
            capture_sharpening: CaptureSharpening::default(),
            defringe: Defringe::default(),
            light: LightAdjustments::default(),
            color: ColorAdjustments::default(),
            presence: PresenceAdjustments::default(),
            effects: EffectsAdjustments::default(),
            geometry: GeometryAdjustments::default(),
            local: LocalAdjustments::default(),
        }
    }
}

impl EditRecipe {
    pub fn validate(&self) -> Result<(), EditError> {
        if self.schema_version != EDIT_RECIPE_SCHEMA_VERSION {
            return Err(EditError {
                field: "schema_version",
                reason: format!(
                    "version {} is not supported; expected {}",
                    self.schema_version, EDIT_RECIPE_SCHEMA_VERSION
                ),
            });
        }
        self.rendering.validate()?;
        self.false_color.validate()?;
        self.noise_reduction.validate()?;
        self.capture_sharpening.validate()?;
        self.defringe.validate()?;
        self.presence.validate()?;
        self.effects.validate()?;
        if let LensProfileSelection::Lensfun { profile_id } = &self.optics.profile {
            if profile_id.trim().is_empty() {
                return Err(EditError {
                    field: "optics.profile.profile_id",
                    reason: "profile ID must not be empty".to_owned(),
                });
            }
            if profile_id.len() > 256 {
                return Err(EditError {
                    field: "optics.profile.profile_id",
                    reason: "profile ID is limited to 256 bytes".to_owned(),
                });
            }
        }
        if let CameraProfileSelection::Matrix(profile) = &self.color.camera_profile {
            profile.validate().map_err(|error| EditError {
                field: "color.camera_profile",
                reason: error.to_string(),
            })?;
        }
        validate_parameter(
            "raw.highlights.clip.threshold",
            self.raw.highlights.clip.threshold,
            HIGHLIGHT_THRESHOLD_RANGE,
        )?;
        validate_parameter(
            "raw.highlights.opposed.detection_threshold",
            self.raw.highlights.opposed.detection_threshold,
            HIGHLIGHT_THRESHOLD_RANGE,
        )?;
        validate_parameter(
            "light.exposure_ev",
            self.light.exposure_ev,
            EXPOSURE_EV_RANGE,
        )?;
        validate_parameter("light.contrast", self.light.contrast, CONTRAST_RANGE)?;
        validate_parameter("light.highlights", self.light.highlights, HIGHLIGHTS_RANGE)?;
        validate_parameter("light.shadows", self.light.shadows, SHADOWS_RANGE)?;
        validate_parameter("light.whites", self.light.whites, WHITES_RANGE)?;
        validate_parameter("light.blacks", self.light.blacks, BLACKS_RANGE)?;
        self.light.tone_curve.validate()?;
        self.light.channel_curves.validate()?;
        validate_parameter("color.saturation", self.color.saturation, SATURATION_RANGE)?;
        validate_parameter("color.vibrance", self.color.vibrance, VIBRANCE_RANGE)?;
        for channel in self.color.hsl.channels {
            validate_parameter("color.hsl.hue", channel.hue, HSL_HUE_RANGE)?;
            validate_parameter(
                "color.hsl.saturation",
                channel.saturation,
                HSL_SATURATION_RANGE,
            )?;
            validate_parameter(
                "color.hsl.luminance",
                channel.luminance,
                HSL_LUMINANCE_RANGE,
            )?;
        }
        for grade in [
            self.color.grading.shadows,
            self.color.grading.midtones,
            self.color.grading.highlights,
        ] {
            for value in grade {
                validate_parameter("color.grading", value, COLOR_GRADING_RANGE)?;
            }
        }
        if let WhiteBalance::ManualMultipliers { red, green, blue } = self.color.white_balance {
            for (field, value) in [
                ("color.white_balance.red", red),
                ("color.white_balance.green", green),
                ("color.white_balance.blue", blue),
            ] {
                validate_parameter(field, value, WHITE_BALANCE_MULTIPLIER_RANGE)?;
            }
        }
        if let WhiteBalance::TemperatureTint { temperature, tint } = self.color.white_balance {
            validate_parameter(
                "color.white_balance.temperature",
                temperature,
                TEMPERATURE_RANGE,
            )?;
            validate_parameter("color.white_balance.tint", tint, TINT_RANGE)?;
        }
        if self.geometry.orientation_override == Some(Orientation::Unknown) {
            return Err(EditError {
                field: "geometry.orientation_override",
                reason: "unknown is metadata state, not a usable override".to_owned(),
            });
        }
        self.geometry.validate()?;
        self.local.validate()?;
        Ok(())
    }
}

#[derive(Deserialize)]
struct RecipeFields {
    schema_version: u32,
    #[serde(default)]
    raw: RawAdjustments,
    #[serde(default)]
    optics: OpticsAdjustments,
    #[serde(default)]
    rendering: Option<RenderingAdjustments>,
    #[serde(default)]
    false_color: FalseColorSuppression,
    #[serde(default)]
    noise_reduction: NoiseReduction,
    #[serde(default)]
    capture_sharpening: CaptureSharpening,
    #[serde(default)]
    defringe: Defringe,
    #[serde(default)]
    light: LightAdjustments,
    #[serde(default)]
    color: ColorAdjustments,
    #[serde(default)]
    presence: PresenceAdjustments,
    #[serde(default)]
    effects: EffectsAdjustments,
    #[serde(default)]
    geometry: GeometryAdjustments,
    #[serde(default)]
    local: LocalAdjustments,
    // v1 fields are accepted only to migrate old sidecars/recipes.
    #[serde(default, alias = "white_balance")]
    legacy_white_balance: Option<WhiteBalance>,
    #[serde(default, alias = "exposure_ev")]
    legacy_exposure_ev: Option<f32>,
    #[serde(default, alias = "contrast")]
    legacy_contrast: Option<f32>,
    #[serde(default, alias = "saturation")]
    legacy_saturation: Option<f32>,
    #[serde(default, alias = "orientation_override")]
    legacy_orientation_override: Option<Orientation>,
}

impl<'de> Deserialize<'de> for EditRecipe {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let fields = RecipeFields::deserialize(deserializer)?;
        let recipe = if fields.schema_version == LEGACY_EDIT_RECIPE_SCHEMA_VERSION {
            let mut light = fields.light;
            light.exposure_ev = fields.legacy_exposure_ev.unwrap_or(light.exposure_ev);
            light.contrast = fields.legacy_contrast.unwrap_or(light.contrast);
            let mut color = fields.color;
            color.white_balance = fields.legacy_white_balance.unwrap_or(color.white_balance);
            color.saturation = fields.legacy_saturation.unwrap_or(color.saturation);
            Self {
                schema_version: EDIT_RECIPE_SCHEMA_VERSION,
                raw: legacy_raw_adjustments(),
                optics: OpticsAdjustments::default(),
                rendering: RenderingAdjustments::NEUTRAL,
                false_color: FalseColorSuppression::default(),
                noise_reduction: NoiseReduction::default(),
                capture_sharpening: CaptureSharpening::default(),
                defringe: Defringe::default(),
                light,
                color,
                presence: PresenceAdjustments::default(),
                effects: EffectsAdjustments::default(),
                geometry: GeometryAdjustments {
                    orientation_override: fields.legacy_orientation_override,
                    keystone: Keystone::NEUTRAL,
                    straighten_degrees: 0.0,
                    crop: None,
                },
                local: LocalAdjustments::default(),
            }
        } else if matches!(
            fields.schema_version,
            PREVIOUS_EDIT_RECIPE_SCHEMA_VERSION | PREVIOUS_RAW_EDIT_RECIPE_SCHEMA_VERSION
        ) {
            Self {
                schema_version: EDIT_RECIPE_SCHEMA_VERSION,
                raw: legacy_raw_adjustments(),
                optics: OpticsAdjustments::default(),
                rendering: RenderingAdjustments::NEUTRAL,
                false_color: FalseColorSuppression::default(),
                noise_reduction: NoiseReduction::default(),
                capture_sharpening: CaptureSharpening::default(),
                defringe: Defringe::default(),
                light: fields.light,
                color: fields.color,
                presence: PresenceAdjustments::default(),
                effects: EffectsAdjustments::default(),
                geometry: fields.geometry,
                local: LocalAdjustments::default(),
            }
        } else if matches!(
            fields.schema_version,
            PREVIOUS_HIGHLIGHT_EDIT_RECIPE_SCHEMA_VERSION
                | PREVIOUS_LOCAL_RATIOS_EDIT_RECIPE_SCHEMA_VERSION
                | PREVIOUS_OPPOSED_EDIT_RECIPE_SCHEMA_VERSION
        ) {
            Self {
                schema_version: EDIT_RECIPE_SCHEMA_VERSION,
                raw: fields.raw,
                optics: OpticsAdjustments::default(),
                rendering: RenderingAdjustments::NEUTRAL,
                false_color: FalseColorSuppression::default(),
                noise_reduction: NoiseReduction::default(),
                capture_sharpening: CaptureSharpening::default(),
                defringe: Defringe::default(),
                light: fields.light,
                color: fields.color,
                presence: PresenceAdjustments::default(),
                effects: EffectsAdjustments::default(),
                geometry: fields.geometry,
                local: LocalAdjustments::default(),
            }
        } else if matches!(
            fields.schema_version,
            PREVIOUS_CAMERA_PROFILE_EDIT_RECIPE_SCHEMA_VERSION
                | PREVIOUS_OPTICS_EDIT_RECIPE_SCHEMA_VERSION
        ) {
            Self {
                schema_version: EDIT_RECIPE_SCHEMA_VERSION,
                raw: fields.raw,
                optics: fields.optics,
                rendering: RenderingAdjustments::NEUTRAL,
                false_color: FalseColorSuppression::default(),
                noise_reduction: NoiseReduction::default(),
                capture_sharpening: CaptureSharpening::default(),
                defringe: Defringe::default(),
                light: fields.light,
                color: fields.color,
                presence: PresenceAdjustments::default(),
                effects: EffectsAdjustments::default(),
                geometry: fields.geometry,
                local: LocalAdjustments::default(),
            }
        } else if fields.schema_version == PREVIOUS_WHITE_BALANCE_EDIT_RECIPE_SCHEMA_VERSION {
            if matches!(
                fields.color.white_balance,
                WhiteBalance::TemperatureTint { .. }
            ) {
                return Err(D::Error::custom(
                    "schema 9 Temperature/Tint values used relative white-balance semantics and cannot be migrated without the source RAW",
                ));
            }
            Self {
                schema_version: EDIT_RECIPE_SCHEMA_VERSION,
                raw: fields.raw,
                optics: fields.optics,
                rendering: fields.rendering.unwrap_or_default(),
                false_color: FalseColorSuppression::default(),
                noise_reduction: NoiseReduction::default(),
                capture_sharpening: CaptureSharpening::default(),
                defringe: Defringe::default(),
                light: fields.light,
                color: fields.color,
                presence: PresenceAdjustments::default(),
                effects: EffectsAdjustments::default(),
                geometry: fields.geometry,
                local: LocalAdjustments::default(),
            }
        } else {
            Self {
                schema_version: if matches!(
                    fields.schema_version,
                    10..=PREVIOUS_KEYSTONE_EDIT_RECIPE_SCHEMA_VERSION
                ) {
                    EDIT_RECIPE_SCHEMA_VERSION
                } else {
                    fields.schema_version
                },
                raw: fields.raw,
                optics: fields.optics,
                rendering: fields.rendering.unwrap_or_default(),
                false_color: fields.false_color,
                noise_reduction: fields.noise_reduction,
                capture_sharpening: fields.capture_sharpening,
                defringe: fields.defringe,
                light: fields.light,
                color: fields.color,
                presence: fields.presence,
                effects: fields.effects,
                geometry: fields.geometry,
                local: fields.local,
            }
        };
        recipe.validate().map_err(D::Error::custom)?;
        Ok(recipe)
    }
}

const fn neutral_saturation() -> f32 {
    SATURATION_RANGE.neutral
}

const fn default_highlight_threshold() -> f32 {
    HIGHLIGHT_THRESHOLD_RANGE.neutral
}

const fn default_opposed_detection_threshold() -> f32 {
    HIGHLIGHT_THRESHOLD_RANGE.neutral
}

fn legacy_raw_adjustments() -> RawAdjustments {
    RawAdjustments {
        highlights: HighlightAdjustments {
            method: HighlightMethod::Off,
            ..HighlightAdjustments::default()
        },
    }
}

fn default_hsl_channels() -> [HslChannelAdjustments; HSL_CHANNEL_COUNT] {
    [HslChannelAdjustments::default(); HSL_CHANNEL_COUNT]
}

fn validate_parameter(
    field: &'static str,
    value: f32,
    range: ParameterRange,
) -> Result<(), EditError> {
    if range.contains(value) {
        Ok(())
    } else {
        Err(EditError {
            field,
            reason: format!(
                "{value} is outside the inclusive range {}..={}",
                range.minimum, range.maximum
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CameraProfileSelection, EDIT_RECIPE_SCHEMA_VERSION, EditRecipe, HIGHLIGHT_THRESHOLD_RANGE,
        HighlightMethod, LensProfileSelection, NormalizedCropRect,
        ROHDITOR_STANDARD_PROCESS_VERSION, RenderingAdjustments, RenderingProfileSelection,
        TEMPERATURE_RANGE, TINT_RANGE, WhiteBalance,
    };

    #[test]
    fn default_recipe_uses_standard_with_neutral_visible_controls() {
        let recipe = EditRecipe::default();
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(
            recipe.rendering.profile,
            RenderingProfileSelection::RohditorStandard {
                process_version: ROHDITOR_STANDARD_PROCESS_VERSION,
            }
        );
        assert_eq!(
            recipe.color.white_balance,
            WhiteBalance::TemperatureTint {
                temperature: TEMPERATURE_RANGE.neutral,
                tint: TINT_RANGE.neutral,
            }
        );
        assert_eq!(recipe.light.exposure_ev, 0.0);
        assert_eq!(recipe.light.contrast, 0.0);
        assert_eq!(recipe.color.saturation, 1.0);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Clip);
        assert_eq!(
            recipe.raw.highlights.clip.threshold,
            HIGHLIGHT_THRESHOLD_RANGE.neutral
        );
        assert_eq!(
            recipe.raw.highlights.opposed.detection_threshold,
            HIGHLIGHT_THRESHOLD_RANGE.neutral
        );
        assert!(recipe.validate().is_ok());
    }

    #[test]
    fn deserialization_rejects_unknown_schema_versions() {
        let json = format!(
            r#"{{
            "schema_version": {},
            "light": {{}},
            "color": {{}},
            "geometry": {{}}
        }}"#,
            EDIT_RECIPE_SCHEMA_VERSION + 1
        );
        assert!(serde_json::from_str::<EditRecipe>(&json).is_err());
    }

    #[test]
    fn rendering_profiles_round_trip_and_unknown_process_versions_are_rejected() {
        for profile in [
            RenderingProfileSelection::RohditorNeutral,
            RenderingProfileSelection::RohditorStandard {
                process_version: ROHDITOR_STANDARD_PROCESS_VERSION,
            },
            RenderingProfileSelection::MATCHED,
        ] {
            let mut recipe = EditRecipe::default();
            recipe.rendering.profile = profile;
            let json = serde_json::to_string(&recipe).expect("serialize rendering profile");
            match profile {
                RenderingProfileSelection::RohditorNeutral => {
                    assert!(json.contains(r#""profile":"rohditor_neutral""#));
                }
                RenderingProfileSelection::RohditorStandard { process_version } => {
                    assert!(json.contains(r#""profile":"rohditor_standard""#));
                    assert!(json.contains(&format!(r#""process_version":{process_version}"#)));
                }
                RenderingProfileSelection::RohditorMatched { process_version } => {
                    assert!(json.contains(r#""profile":"rohditor_matched""#));
                    assert!(json.contains(&format!(r#""process_version":{process_version}"#)));
                }
            }
            let round_trip =
                serde_json::from_str::<EditRecipe>(&json).expect("deserialize rendering profile");
            assert_eq!(round_trip.rendering.profile, profile);
        }

        let mut recipe = EditRecipe::default();
        recipe.rendering.profile = RenderingProfileSelection::RohditorStandard {
            process_version: ROHDITOR_STANDARD_PROCESS_VERSION + 1,
        };
        let error = recipe
            .validate()
            .expect_err("future process version must fail");
        assert_eq!(error.field, "rendering.profile.process_version");
    }

    #[test]
    fn camera_tone_round_trips_and_is_validated_with_the_recipe() {
        let mut recipe = EditRecipe::default();
        recipe.rendering.profile = RenderingProfileSelection::MATCHED;
        recipe.rendering.camera_tone = Some(crate::CameraTone {
            knots: vec![[0.0, 0.0], [0.3, 0.45], [1.0, 1.0]],
        });
        recipe.rendering.camera_chroma = Some(crate::CameraChroma {
            gains: [1.1; crate::CAMERA_CHROMA_KNOTS],
        });
        let json = serde_json::to_string(&recipe).expect("serialize camera tone");
        let round_trip = serde_json::from_str::<EditRecipe>(&json).expect("deserialize");
        assert_eq!(round_trip.rendering, recipe.rendering);

        // Recipes without a fitted tone omit the field entirely.
        let plain = serde_json::to_string(&EditRecipe::default()).expect("serialize default");
        assert!(!plain.contains("camera_tone"));

        recipe.rendering.camera_tone = Some(crate::CameraTone {
            knots: vec![[0.0, 0.0], [0.6, 0.4], [0.5, 0.5], [1.0, 1.0]],
        });
        let error = recipe.validate().expect_err("unordered knots are invalid");
        assert_eq!(error.field, "rendering.camera_tone.knots");
    }

    #[test]
    fn current_missing_rendering_defaults_to_standard_and_old_versions_migrate_to_neutral() {
        let current = r#"{
            "schema_version": 10,
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let current = serde_json::from_str::<EditRecipe>(current).expect("current default fields");
        assert_eq!(
            current.rendering.profile,
            RenderingProfileSelection::STANDARD
        );

        for schema_version in 1..=8 {
            let json = if schema_version == 1 {
                format!(r#"{{"schema_version":{schema_version}}}"#)
            } else {
                format!(
                    r#"{{"schema_version":{schema_version},"light":{{}},"color":{{}},"geometry":{{}}}}"#
                )
            };
            let migrated = serde_json::from_str::<EditRecipe>(&json)
                .unwrap_or_else(|error| panic!("schema {schema_version} should migrate: {error}"));
            assert_eq!(
                migrated.rendering,
                RenderingAdjustments::NEUTRAL,
                "schema {schema_version}"
            );
        }

        let v9_as_shot = r#"{
            "schema_version": 9,
            "light": {},
            "color": { "white_balance": { "mode": "as_shot" } },
            "geometry": {}
        }"#;
        let migrated = serde_json::from_str::<EditRecipe>(v9_as_shot)
            .expect("schema 9 As Shot should migrate");
        assert_eq!(migrated.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(migrated.color.white_balance, WhiteBalance::AsShot);

        let v9_manual = r#"{
            "schema_version": 9,
            "light": {},
            "color": { "white_balance": {
                "mode": "manual_multipliers", "red": 1.1, "green": 0.9, "blue": 1.2
            } },
            "geometry": {}
        }"#;
        let migrated = serde_json::from_str::<EditRecipe>(v9_manual)
            .expect("schema 9 manual white balance should migrate");
        assert_eq!(
            migrated.color.white_balance,
            WhiteBalance::ManualMultipliers {
                red: 1.1,
                green: 0.9,
                blue: 1.2,
            }
        );

        let v9_temperature_tint = r#"{
            "schema_version": 9,
            "light": {},
            "color": { "white_balance": {
                "mode": "temperature_tint", "temperature": 6500.0, "tint": 0.0
            } },
            "geometry": {}
        }"#;
        assert!(serde_json::from_str::<EditRecipe>(v9_temperature_tint).is_err());
    }

    #[test]
    fn camera_profile_selection_round_trips_without_a_path() {
        let json = serde_json::to_string(&EditRecipe::default()).expect("serialize recipe");
        assert!(json.contains("\"camera_profile\""));
        let recipe: EditRecipe = serde_json::from_str(&json).expect("deserialize recipe");
        assert_eq!(
            recipe.color.camera_profile,
            CameraProfileSelection::Automatic
        );
    }

    #[test]
    fn missing_highlight_fields_receive_the_current_defaults() {
        let json = r#"{
            "schema_version": 10,
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("current default fields");
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Clip);
        assert_eq!(recipe.color.white_balance, WhiteBalance::default());
        assert_eq!(recipe.raw.highlights.clip.threshold, 1.0);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 1.0);
    }

    #[test]
    fn version_seven_recipe_migrates_with_an_automatic_camera_profile() {
        let json = r#"{
            "schema_version": 7,
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v7 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(
            recipe.color.camera_profile,
            CameraProfileSelection::Automatic
        );
    }

    #[test]
    fn deserialization_rejects_unknown_highlight_methods() {
        let json = r#"{
            "schema_version": 4,
            "raw": { "highlights": { "method": "guided_laplacian", "threshold": 1.0 } },
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        assert!(serde_json::from_str::<EditRecipe>(json).is_err());
    }

    #[test]
    fn legacy_recipe_is_migrated_into_current_groups() {
        let json = r#"{
            "schema_version": 1,
            "white_balance": { "mode": "as_shot" },
            "exposure_ev": 1.0,
            "contrast": -0.25,
            "saturation": 1.25,
            "orientation_override": null
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v1 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.light.exposure_ev, 1.0);
        assert_eq!(recipe.color.saturation, 1.25);
    }

    #[test]
    fn version_two_recipe_migrates_with_a_neutral_crop() {
        let json = r#"{
            "schema_version": 2,
            "light": {},
            "color": {},
            "geometry": { "orientation_override": null }
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v2 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.geometry.crop, None);
    }

    #[test]
    fn version_three_recipe_migrates_with_highlight_clipping_off() {
        let json = r#"{
            "schema_version": 3,
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v3 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Off);
        assert_eq!(recipe.raw.highlights.clip.threshold, 1.0);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 1.0);
    }

    #[test]
    fn crop_round_trips_and_is_validated() {
        let mut recipe = EditRecipe::default();
        recipe.geometry.crop = Some(NormalizedCropRect {
            left: 0.1,
            top: 0.2,
            right: 0.9,
            bottom: 0.8,
        });
        let round_trip = serde_json::from_str::<EditRecipe>(
            &serde_json::to_string(&recipe).expect("serialize recipe"),
        )
        .expect("deserialize recipe");
        assert_eq!(round_trip, recipe);
        recipe.geometry.crop = Some(NormalizedCropRect {
            left: 1.0,
            top: 0.0,
            right: 0.5,
            bottom: 1.0,
        });
        assert!(recipe.validate().is_err());
    }

    #[test]
    fn recipe_ranges_reject_non_finite_and_out_of_range_values() {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = f32::NAN;
        assert!(recipe.validate().is_err());
        recipe.light.exposure_ev = 0.0;
        recipe.color.white_balance = WhiteBalance::ManualMultipliers {
            red: 0.1,
            green: 1.0,
            blue: 1.0,
        };
        assert!(recipe.validate().is_err());

        recipe.color.white_balance = WhiteBalance::AsShot;
        recipe.raw.highlights.clip.threshold = f32::INFINITY;
        assert!(recipe.validate().is_err());
        recipe.raw.highlights.clip.threshold = 2.0;
        assert!(recipe.validate().is_err());

        recipe.raw.highlights.clip.threshold = 1.0;
        recipe.raw.highlights.opposed.detection_threshold = 2.0;
        assert!(recipe.validate().is_err());
    }

    #[test]
    fn version_four_clip_threshold_migrates_without_loss() {
        let json = r#"{
            "schema_version": 4,
            "raw": { "highlights": { "method": "clip", "threshold": 1.23 } },
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v4 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Clip);
        assert_eq!(recipe.raw.highlights.clip.threshold, 1.23);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 1.0);
    }

    #[test]
    fn version_five_recipe_migrates_local_ratios_to_opposed() {
        let json = r#"{
            "schema_version": 5,
            "raw": {
                "highlights": {
                    "method": "local_ratios",
                    "local_ratios": { "detection_threshold": 0.74 }
                }
            },
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v5 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.74);
    }

    /// Highlights object of a schema-18 recipe serialized at base `069d827`
    /// (LocalRatios active at 0.72), pinned verbatim for the schema-19
    /// migration (issue #67).
    const SCHEMA_18_LR_DEFAULT_HIGHLIGHTS: &str = r#"{"method":"local_ratios","clip":{"threshold":1.0},"local_ratios":{"detection_threshold":0.72},"opposed":{"detection_threshold":1.0}}"#;

    /// Same base fixture with a dormant edited Opposed threshold (0.83).
    const SCHEMA_18_LR_BOTH_HIGHLIGHTS: &str = r#"{"method":"local_ratios","clip":{"threshold":1.0},"local_ratios":{"detection_threshold":0.72},"opposed":{"detection_threshold":0.83}}"#;

    fn parse_with_highlights(
        schema_version: u32,
        highlights: &str,
    ) -> Result<EditRecipe, serde_json::Error> {
        serde_json::from_str(&format!(
            r#"{{"schema_version":{schema_version},"raw":{{"highlights":{highlights}}}}}"#
        ))
    }

    #[test]
    fn schema_eighteen_local_ratios_recipe_migrates_to_opposed() {
        let recipe = parse_with_highlights(18, SCHEMA_18_LR_DEFAULT_HIGHLIGHTS)
            .expect("schema-18 LocalRatios recipe must keep loading");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.72);
        assert_eq!(recipe.raw.highlights.clip.threshold, 1.0);
        // Re-serialization drops the removed token and round-trips stable.
        let json = serde_json::to_string(&recipe).expect("serialize migrated recipe");
        assert!(
            !json.contains("local_ratios"),
            "migrated recipe must not contain the removed token: {json}"
        );
        let round_trip = serde_json::from_str::<EditRecipe>(&json).expect("round-trip");
        assert_eq!(round_trip, recipe);
    }

    #[test]
    fn active_local_ratios_threshold_wins_over_dormant_opposed() {
        // The active LocalRatios threshold carries into Opposed even when an
        // Opposed block exists: the stored LocalRatios value was the user's
        // active slider, so a dormant Opposed value for such a recipe never
        // took effect and is replaced — the lr-both base fixture pins 0.72.
        let recipe =
            parse_with_highlights(18, SCHEMA_18_LR_BOTH_HIGHLIGHTS).expect("lr-both fixture");
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.72);
        let recipe = parse_with_highlights(
            18,
            r#"{"method":"local_ratios","local_ratios":{"detection_threshold":0.9},"opposed":{"detection_threshold":0.7}}"#,
        )
        .expect("adversarial lr-both");
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.9);
    }

    #[test]
    fn default_local_ratios_threshold_still_wins_over_edited_opposed() {
        // The default-clobber sub-case, pinned both directions: an untouched
        // LocalRatios slider (default 1.0) still carries into Opposed and
        // replaces a dormant edited Opposed value, because only the active
        // slider was ever in effect.
        let recipe = parse_with_highlights(
            18,
            r#"{"method":"local_ratios","local_ratios":{"detection_threshold":1.0},"opposed":{"detection_threshold":0.7}}"#,
        )
        .expect("lr default + edited opposed");
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 1.0);
    }

    #[test]
    fn schema_eighteen_clip_control_is_unaffected_by_the_migration() {
        let recipe = parse_with_highlights(
            18,
            r#"{"method":"clip","clip":{"threshold":1.0},"local_ratios":{"detection_threshold":1.0},"opposed":{"detection_threshold":1.0}}"#,
        )
        .expect("clip control");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Clip);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 1.0);
    }

    #[test]
    fn local_ratios_without_subobject_defaults_to_neutral() {
        let recipe = parse_with_highlights(18, r#"{"method":"local_ratios"}"#).expect("bare lr");
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
        assert_eq!(
            recipe.raw.highlights.opposed.detection_threshold,
            HIGHLIGHT_THRESHOLD_RANGE.neutral
        );
    }

    #[test]
    fn missing_local_ratios_block_falls_back_to_the_opposed_threshold() {
        // The removed method's sidecar block is optional on read, so the
        // migration silently keeps what the Opposed block records. Without
        // either block the neutral default applies — that bare case is
        // pinned by `local_ratios_without_subobject_defaults_to_neutral`.
        let recipe = parse_with_highlights(
            18,
            r#"{"method":"local_ratios","opposed":{"detection_threshold":0.75}}"#,
        )
        .expect("lr method without its block");
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.75);
    }

    #[test]
    fn highlights_without_method_still_default_to_clip() {
        // The wire `method` keeps its serde default: a missing method loads
        // as Clip, like the typed default before the alias existed.
        let recipe = parse_with_highlights(18, "{}").expect("empty highlights");
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Clip);
    }

    #[test]
    fn opposed_method_ignores_stale_local_ratios_object() {
        let recipe = parse_with_highlights(
            18,
            r#"{"method":"opposed","opposed":{"detection_threshold":0.8},"local_ratios":{"detection_threshold":0.5}}"#,
        )
        .expect("opposed + stale lr object");
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.8);
        let json = serde_json::to_string(&recipe).expect("serialize");
        assert!(!json.contains("local_ratios"));
    }

    #[test]
    fn ladder_versions_migrate_local_ratios_uniformly() {
        // Every ladder-accepted version that can carry
        // `"method": "local_ratios"` (5..=18) routes through the same
        // version-agnostic wire alias. `as_shot` white balance avoids the
        // pre-existing schema-9 relative-WB refusal, which is unrelated to
        // this migration.
        for schema_version in [5u32, 6, 7, 8, 9, 12, 17, 18] {
            let json = format!(
                r#"{{"schema_version":{schema_version},
                    "raw": {{"highlights":
                        {{"method":"local_ratios","local_ratios":{{"detection_threshold":0.66}}}}
                    }},
                    "color": {{"white_balance": {{"mode": "as_shot"}}}}
                }}"#
            );
            let recipe = serde_json::from_str::<EditRecipe>(&json)
                .unwrap_or_else(|error| panic!("schema {schema_version} must load: {error}"));
            assert_eq!(
                recipe.raw.highlights.method,
                HighlightMethod::Opposed,
                "schema {schema_version}"
            );
            assert_eq!(
                recipe.raw.highlights.opposed.detection_threshold, 0.66,
                "schema {schema_version}"
            );
            assert_eq!(
                recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION,
                "schema {schema_version}"
            );
        }
    }

    #[test]
    fn future_schema_version_is_rejected_with_a_clear_message() {
        // A build from before this change reads schema-19 output and rejects
        // it cleanly ("version 19 is not supported; expected 18" — verified
        // by running the base build against migrated bytes), so the schema
        // number protects both reader directions.
        let json = format!(
            r#"{{"schema_version": {}, "raw": {{ "highlights": {{ "method": "opposed" }} }}}}"#,
            EDIT_RECIPE_SCHEMA_VERSION + 1
        );
        let error =
            serde_json::from_str::<EditRecipe>(&json).expect_err("future schema must be rejected");
        let message = error.to_string();
        assert!(
            message.contains(&format!("version {}", EDIT_RECIPE_SCHEMA_VERSION + 1))
                && message.contains(&format!("expected {EDIT_RECIPE_SCHEMA_VERSION}")),
            "{message}"
        );
    }

    /// Exact mirror of `engine/persistence.rs::ProjectFile` (the sidecar
    /// wrapper). The wrapper itself never bumps `format_version` for recipe
    /// schema changes; migration lives inside `EditRecipe::deserialize`.
    #[derive(Debug, serde::Serialize, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ProjectFileMirror {
        format_version: u32,
        recipe: EditRecipe,
    }

    fn sidecar(highlights: &str) -> String {
        format!(
            r#"{{"format_version":1,"recipe":{{"schema_version":18,"raw":{{"highlights":{highlights}}}}}}}"#
        )
    }

    #[test]
    fn sidecar_wrapper_migrates_local_ratios_and_double_save_is_byte_stable() {
        let wire = sidecar(SCHEMA_18_LR_DEFAULT_HIGHLIGHTS);
        let first: ProjectFileMirror = serde_json::from_str(&wire).expect("LR sidecar must load");
        assert_eq!(first.format_version, 1);
        assert_eq!(first.recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(first.recipe.raw.highlights.method, HighlightMethod::Opposed);
        assert_eq!(
            first.recipe.raw.highlights.opposed.detection_threshold,
            0.72
        );

        let saved = serde_json::to_string(&first).expect("save");
        assert!(
            !saved.contains("local_ratios"),
            "migrated save must not contain the removed token: {saved}"
        );
        let second: ProjectFileMirror = serde_json::from_str(&saved).expect("reload");
        assert_eq!(second.recipe, first.recipe);
        let saved_again = serde_json::to_string(&second).expect("re-save");
        assert_eq!(saved, saved_again, "double save must be byte-stable");
    }

    #[test]
    fn version_six_recipe_migrates_highlights_and_optics_off() {
        let json = r#"{
            "schema_version": 6,
            "raw": { "highlights": { "method": "opposed" } },
            "optics": {
                "profile": { "mode": "automatic" },
                "distortion": false,
                "vignetting": false,
                "chromatic_aberration": false
            },
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v6 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.optics.profile, LensProfileSelection::Off);
        assert!(recipe.optics.distortion);
        assert!(recipe.optics.vignetting);
        assert!(recipe.optics.chromatic_aberration);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
    }

    #[test]
    fn optics_defaults_are_off_but_component_choices_are_enabled() {
        let recipe = EditRecipe::default();
        assert_eq!(recipe.optics.profile, super::LensProfileSelection::Off);
        assert!(recipe.optics.distortion);
        assert!(recipe.optics.vignetting);
        assert!(recipe.optics.chromatic_aberration);
    }

    #[test]
    fn optics_profile_id_is_bounded_and_opaque() {
        let mut recipe = EditRecipe::default();
        recipe.optics.profile = super::LensProfileSelection::Lensfun {
            profile_id: "  ".to_owned(),
        };
        assert!(recipe.validate().is_err());
        recipe.optics.profile = super::LensProfileSelection::Lensfun {
            profile_id: "camera|lens|mount/with punctuation".to_owned(),
        };
        assert!(recipe.validate().is_ok());
        recipe.optics.profile = super::LensProfileSelection::Lensfun {
            profile_id: "x".repeat(257),
        };
        assert!(recipe.validate().is_err());
    }

    #[test]
    fn switching_methods_does_not_copy_thresholds() {
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights.clip.threshold = 1.3;
        recipe.raw.highlights.opposed.detection_threshold = 0.8;
        recipe.raw.highlights.method = HighlightMethod::Opposed;
        assert_eq!(recipe.raw.highlights.clip.threshold, 1.3);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.8);
        recipe.raw.highlights.method = HighlightMethod::Clip;
        assert_eq!(recipe.raw.highlights.clip.threshold, 1.3);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.8);
    }

    #[test]
    fn neutral_checks_report_every_single_field_change() {
        use super::{ColorGradingAdjustments, HslAdjustments, LightAdjustments, ToneSliders};

        assert!(ToneSliders::default().is_neutral());
        assert!(LightAdjustments::default().tone_sliders().is_neutral());
        for set in [
            |sliders: &mut ToneSliders| sliders.contrast = 0.15,
            |sliders: &mut ToneSliders| sliders.highlights = -0.25,
            |sliders: &mut ToneSliders| sliders.shadows = 0.2,
            |sliders: &mut ToneSliders| sliders.whites = -0.1,
            |sliders: &mut ToneSliders| sliders.blacks = 0.05,
        ] {
            let mut sliders = ToneSliders::default();
            set(&mut sliders);
            assert!(!sliders.is_neutral(), "{sliders:?}");
        }

        // Asymmetric single-channel HSL changes: every band and every control.
        assert!(HslAdjustments::default().is_neutral());
        for band in 0..super::HSL_CHANNEL_COUNT {
            for set in [
                |ch: &mut super::HslChannelAdjustments| ch.hue = -0.1,
                |ch: &mut super::HslChannelAdjustments| ch.saturation = 0.2,
                |ch: &mut super::HslChannelAdjustments| ch.luminance = -0.3,
            ] {
                let mut hsl = HslAdjustments::default();
                set(&mut hsl.channels[band]);
                assert!(!hsl.is_neutral(), "band {band}: {hsl:?}");
            }
        }

        // Single-tone, single-channel color grading changes.
        assert!(ColorGradingAdjustments::default().is_neutral());
        for channel in 0..3 {
            for set in [
                |g: &mut ColorGradingAdjustments, c| g.shadows[c] = 0.2,
                |g: &mut ColorGradingAdjustments, c| g.midtones[c] = -0.15,
                |g: &mut ColorGradingAdjustments, c| g.highlights[c] = 0.3,
            ] {
                let mut grading = ColorGradingAdjustments::default();
                set(&mut grading, channel);
                assert!(!grading.is_neutral(), "channel {channel}: {grading:?}");
            }
        }
    }
}
