//! The camera color data a render needs, independent of the RAW decoder's types.

use serde::{Deserialize, Serialize};

/// What the pipeline needs to know about the camera to turn camera-native RGB into the working
/// space for any white balance. It mirrors `CameraCalibration` in `rohditor-core`, which this
/// crate cannot name because it must build without the RAW crates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraColor {
    pub make: String,
    pub model: String,
    pub clean_make: String,
    pub clean_model: String,
    /// The camera's as-shot white balance multipliers; `None` where the RAW has none.
    pub as_shot_white_balance: [Option<f32>; 4],
    pub xyz_to_camera: [[f32; 3]; 4],
    pub color_matrices: Vec<ColorMatrix>,
}

impl CameraColor {
    /// Whether every number is finite. JSON has no other numbers, so only these can be stored.
    pub(crate) fn is_finite(&self) -> bool {
        self.as_shot_white_balance
            .iter()
            .flatten()
            .chain(self.xyz_to_camera.iter().flatten())
            .chain(self.color_matrices.iter().flat_map(|matrix| &matrix.values))
            .all(|value| value.is_finite())
    }
}

/// A camera calibration matrix for one reference illuminant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorMatrix {
    pub illuminant: String,
    pub values: Vec<f32>,
    pub origin: ColorMatrixOrigin,
}

/// Where the RAW decoder found a [`ColorMatrix`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorMatrixOrigin {
    EmbeddedDng,
    DecoderDatabase,
    LegacyDecoderFallback,
}
