//! Light-stage recipe settings.
//!
//! Exposure is scene-referred. The remaining Light controls are applied after
//! the selected base rendering and operate on its linear display-rendered result.

use serde::{Deserialize, Serialize};

use crate::{
    BLACKS_RANGE, CONTRAST_RANGE, ChannelCurves, EXPOSURE_EV_RANGE, EditError, HIGHLIGHTS_RANGE,
    SHADOWS_RANGE, ToneCurve, ToneSliders, WHITES_RANGE,
};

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
    /// The five tone sliders that feed [`crate::LightToneLut`].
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

    pub(crate) fn validate(&self) -> Result<(), EditError> {
        EXPOSURE_EV_RANGE.check("light.exposure_ev", self.exposure_ev)?;
        CONTRAST_RANGE.check("light.contrast", self.contrast)?;
        HIGHLIGHTS_RANGE.check("light.highlights", self.highlights)?;
        SHADOWS_RANGE.check("light.shadows", self.shadows)?;
        WHITES_RANGE.check("light.whites", self.whites)?;
        BLACKS_RANGE.check("light.blacks", self.blacks)?;
        self.tone_curve.validate()?;
        self.channel_curves.validate()
    }
}
