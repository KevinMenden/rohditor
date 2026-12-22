use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::{CameraTone, EditError};

/// Numerical contract of the Rohditor Standard rendering. Version 3 has the
/// brightness of a typical camera JPEG; 2 applied a darker curve to RGB, and 1 applied that
/// curve to luminance.
pub const ROHDITOR_STANDARD_PROCESS_VERSION: u16 = 3;

/// Numerical contract of the camera-matched rendering (fitted tone curve). Version 2 applies the
/// curve like Standard 2 and takes no color from the camera JPEG.
pub const ROHDITOR_MATCHED_PROCESS_VERSION: u16 = 2;

/// Fixed base rendering applied after camera color conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "profile", rename_all = "snake_case")]
pub enum RenderingProfileSelection {
    RohditorNeutral,
    RohditorStandard {
        process_version: u16,
    },
    /// Base tone fitted per photo to the camera's embedded JPEG. The fitted
    /// tone lives in [`RenderingAdjustments`]; without one a static typical
    /// camera tone is used.
    RohditorMatched {
        process_version: u16,
    },
}

impl RenderingProfileSelection {
    /// Identity base rendering used by migrated recipes and reference tests.
    pub const NEUTRAL: Self = Self::RohditorNeutral;

    /// Current Rohditor Standard rendering.
    pub const STANDARD: Self = Self::RohditorStandard {
        process_version: ROHDITOR_STANDARD_PROCESS_VERSION,
    };

    /// Current camera-matched rendering.
    pub const MATCHED: Self = Self::RohditorMatched {
        process_version: ROHDITOR_MATCHED_PROCESS_VERSION,
    };

    pub(crate) fn validate(self) -> Result<(), EditError> {
        let (expected, process_version) = match self {
            Self::RohditorNeutral => return Ok(()),
            Self::RohditorStandard { process_version } => {
                (ROHDITOR_STANDARD_PROCESS_VERSION, process_version)
            }
            Self::RohditorMatched { process_version } => {
                (ROHDITOR_MATCHED_PROCESS_VERSION, process_version)
            }
        };
        if process_version == expected {
            return Ok(());
        }
        Err(EditError {
            field: "rendering.profile.process_version",
            reason: format!(
                "{} process version {process_version} is not supported; expected {expected}",
                self.display_name()
            ),
        })
    }

    /// The same profile with its current process version, for recipes saved before it changed.
    pub(crate) const fn with_current_process_version(self) -> Self {
        match self {
            Self::RohditorNeutral => Self::NEUTRAL,
            Self::RohditorStandard { .. } => Self::STANDARD,
            Self::RohditorMatched { .. } => Self::MATCHED,
        }
    }

    /// Stable user-facing name, excluding the serialized process version.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::RohditorNeutral => "Rohditor Neutral",
            Self::RohditorStandard { .. } => "Rohditor Standard",
            Self::RohditorMatched { .. } => "Rohditor Matched",
        }
    }

    /// Process version for diagnostics and cache identity.
    #[must_use]
    pub const fn process_version(self) -> Option<u16> {
        match self {
            Self::RohditorNeutral => None,
            Self::RohditorStandard { process_version }
            | Self::RohditorMatched { process_version } => Some(process_version),
        }
    }
}

impl Default for RenderingProfileSelection {
    fn default() -> Self {
        Self::STANDARD
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RenderingAdjustments {
    #[serde(default)]
    pub profile: RenderingProfileSelection,
    /// Fitted camera tone, consumed only by the Matched profile. It is stored
    /// in the recipe so rendering is deterministic and never re-fits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_tone: Option<CameraTone>,
}

impl RenderingAdjustments {
    /// Rendering group whose base transform is an exact identity.
    pub const NEUTRAL: Self = Self {
        profile: RenderingProfileSelection::NEUTRAL,
        camera_tone: None,
    };

    pub(crate) fn validate(&self) -> Result<(), EditError> {
        self.profile.validate()?;
        if let Some(tone) = &self.camera_tone {
            tone.validate()?;
        }
        Ok(())
    }

    /// The tone the Matched profile renders with, or `None` for the other
    /// profiles, which ignore a stored fit. Without a fitted tone it is the
    /// static fallback.
    #[must_use]
    pub fn matched_tone(&self) -> Option<Cow<'_, CameraTone>> {
        matches!(
            self.profile,
            RenderingProfileSelection::RohditorMatched { .. }
        )
        .then(|| match &self.camera_tone {
            Some(tone) => Cow::Borrowed(tone),
            None => Cow::Owned(CameraTone::static_fallback()),
        })
    }
}
