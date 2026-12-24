//! What is known about the camera's color, apart from pixels: read by the RAW decoder, stored in
//! smart previews, and used by every stage that turns camera-native RGB into something else.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// White-balance multipliers for camera-native R, G, and B. Their overall
/// scale does not matter; only the ratios between channels are used.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WhiteBalanceGains {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
}

/// White-balance multipliers no image can be balanced with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("effective R, G, and B gains must be finite and positive")]
pub struct InvalidGains;

impl WhiteBalanceGains {
    #[must_use]
    pub const fn identity() -> Self {
        Self {
            red: 1.0,
            green: 1.0,
            blue: 1.0,
        }
    }

    pub fn apply(self, rgb: &mut [f32; 3]) {
        rgb[0] *= self.red;
        rgb[1] *= self.green;
        rgb[2] *= self.blue;
    }

    /// # Errors
    ///
    /// When a gain is not finite and positive.
    pub fn validate(self) -> Result<(), InvalidGains> {
        if [self.red, self.green, self.blue]
            .into_iter()
            .all(|value| value.is_finite() && value > 0.0)
        {
            Ok(())
        } else {
            Err(InvalidGains)
        }
    }
}

/// A camera calibration matrix identified by its reference illuminant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraColorMatrix {
    pub illuminant: String,
    pub values: Vec<f32>,
    /// Where the decoder obtained this matrix. This is part of color-source
    /// provenance, not a cosmetic description of the camera.
    #[serde(default)]
    pub origin: CameraMatrixOrigin,
}

/// Provenance of a matrix exposed by the RAW decoder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraMatrixOrigin {
    /// The matrix was read from DNG camera metadata.
    EmbeddedDng,
    /// The decoder supplied a camera-database calibration.
    #[default]
    DecoderDatabase,
    /// The matrix is the decoder's legacy XYZ-to-camera fallback rather than
    /// one of the color matrices it listed.
    LegacyDecoderFallback,
}

/// Compact camera facts retained after RAW metadata probing. It contains no
/// decoded pixels and is sufficient to resolve any supported recipe profile
/// for any white balance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraCalibration {
    pub make: String,
    pub model: String,
    pub clean_make: String,
    pub clean_model: String,
    /// The camera's as-shot white balance multipliers; `None` where the RAW has none.
    pub as_shot_white_balance: [Option<f32>; 4],
    pub xyz_to_camera: [[f32; 3]; 4],
    pub color_matrices: Vec<CameraColorMatrix>,
    /// How many stops brighter than its samples the photo is meant to open (`BaselineExposure`
    /// of a DNG). Resolving the camera color applies it as [`baseline_gain`].
    #[serde(default)]
    pub baseline_exposure: Option<f32>,
}

/// What developing multiplies a photo with a **Baseline exposure** of `stops` by.
///
/// Negative values are ignored. They need a curve that keeps white where it is: as a gain, they
/// would turn clipped highlights gray.
#[must_use]
pub fn baseline_gain(stops: Option<f32>) -> f32 {
    stops.unwrap_or(0.0).max(0.0).exp2()
}

impl CameraCalibration {
    /// Whether every number is finite. JSON has no other numbers, so only these can be stored.
    #[must_use]
    pub fn is_finite(&self) -> bool {
        self.as_shot_white_balance
            .iter()
            .flatten()
            .chain(&self.baseline_exposure)
            .chain(self.xyz_to_camera.iter().flatten())
            .chain(self.color_matrices.iter().flat_map(|matrix| &matrix.values))
            .all(|value| value.is_finite())
    }
}
