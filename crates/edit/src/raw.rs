//! Destructive RAW-stage highlight handling recipe settings.
//!
//! Clip is the default so the initial developed image has a useful treatment
//! for clipped highlights.

use serde::{Deserialize, Deserializer, Serialize};

use crate::{EditError, HIGHLIGHT_THRESHOLD_RANGE};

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

impl RawAdjustments {
    pub(crate) fn validate(self) -> Result<(), EditError> {
        HIGHLIGHT_THRESHOLD_RANGE.check(
            "raw.highlights.clip.threshold",
            self.highlights.clip.threshold,
        )?;
        HIGHLIGHT_THRESHOLD_RANGE.check(
            "raw.highlights.opposed.detection_threshold",
            self.highlights.opposed.detection_threshold,
        )
    }
}

pub(crate) fn legacy_raw_adjustments() -> RawAdjustments {
    RawAdjustments {
        highlights: HighlightAdjustments {
            method: HighlightMethod::Off,
            ..HighlightAdjustments::default()
        },
    }
}

const fn default_highlight_threshold() -> f32 {
    HIGHLIGHT_THRESHOLD_RANGE.neutral
}

const fn default_opposed_detection_threshold() -> f32 {
    HIGHLIGHT_THRESHOLD_RANGE.neutral
}
