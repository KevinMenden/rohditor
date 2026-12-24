//! The in-memory smart preview.

use rohditor_image::{CameraCalibration, LinearRgbImage, LinearRgbSpace, Orientation};
use serde::{Deserialize, Serialize};

use crate::SmartPreviewError;

/// The longest edge a smart preview may have, in pixels: the size of the desktop's fitted preview.
pub const MAX_LONG_EDGE: usize = 2560;

/// Everything a smart preview knows besides its pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmartPreviewMetadata {
    pub camera: CameraCalibration,
    /// How to turn the pixels upright; they are stored as the sensor saw them.
    pub source_orientation: Orientation,
    /// Width of the full-size image the preview was reduced from, before orientation.
    pub source_width: usize,
    /// Height of the full-size image the preview was reduced from, before orientation.
    pub source_height: usize,
    /// Identifies the camera profile the photo was developed with. Opaque to this crate.
    pub camera_profile_key: String,
    /// Names the demosaic the photo was developed with. The recipe does not hold it, so a reader
    /// needs it to compute the hash to compare with `upstream_hash`. Opaque to this crate.
    pub demosaic: String,
    /// Hash of the demosaic and the recipe sections that ran before this stage. When the photo's
    /// recipe hashes to something else, the smart preview is out of date. Opaque to this crate.
    pub upstream_hash: [u8; 32],
    /// The strength of the color noise reduction that an open photo without a saved edit starts
    /// with, which is in no sidecar. The first edit starts from it too. `None` when the photo had an
    /// edit, or when automatic noise reduction was off. Opaque to this crate.
    #[serde(default)]
    pub starting_chroma: Option<f32>,
}

/// A small developed copy of a photo in camera-native RGB, before white balance.
///
/// Its long edge is at most [`MAX_LONG_EDGE`], and all its numbers are finite.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartPreview {
    image: LinearRgbImage<f32>,
    metadata: SmartPreviewMetadata,
}

impl SmartPreview {
    /// # Errors
    ///
    /// When the image is too large or not camera-native RGB, a sample is not finite, the
    /// source dimensions are zero, or the camera color holds a number that is not finite.
    pub fn new(
        image: LinearRgbImage<f32>,
        metadata: SmartPreviewMetadata,
    ) -> Result<Self, SmartPreviewError> {
        check_dimensions(image.width(), image.height())?;
        if image.space() != LinearRgbSpace::CameraNative {
            return Err(invalid("the image is not camera-native RGB"));
        }
        if !image.data().iter().all(|sample| sample.is_finite()) {
            return Err(invalid("a sample is not finite"));
        }
        if metadata.source_width == 0 || metadata.source_height == 0 {
            return Err(invalid("the source dimensions are zero"));
        }
        if !metadata.camera.is_finite() {
            return Err(invalid("the camera color data is not finite"));
        }
        Ok(Self { image, metadata })
    }

    /// The same smart preview with another [`SmartPreviewMetadata::starting_chroma`].
    #[must_use]
    pub const fn with_starting_chroma(mut self, chroma: Option<f32>) -> Self {
        self.metadata.starting_chroma = chroma;
        self
    }

    #[must_use]
    pub const fn image(&self) -> &LinearRgbImage<f32> {
        &self.image
    }

    #[must_use]
    pub const fn metadata(&self) -> &SmartPreviewMetadata {
        &self.metadata
    }

    #[must_use]
    pub fn into_parts(self) -> (LinearRgbImage<f32>, SmartPreviewMetadata) {
        (self.image, self.metadata)
    }
}

/// Reject dimensions over the limit. Within it, `width * height * 6` bytes cannot overflow.
pub(crate) fn check_dimensions(width: usize, height: usize) -> Result<(), SmartPreviewError> {
    if width.max(height) > MAX_LONG_EDGE {
        return Err(SmartPreviewError::TooLarge { width, height });
    }
    Ok(())
}

const fn invalid(reason: &'static str) -> SmartPreviewError {
    SmartPreviewError::Invalid { reason }
}

#[cfg(all(test, feature = "encode"))]
mod tests {
    use rohditor_image::{LinearRgbImage, LinearRgbSpace};

    use super::{MAX_LONG_EDGE, SmartPreview};
    use crate::SmartPreviewError;
    use crate::test_support::metadata;

    fn image(width: usize, height: usize, sample: f32) -> LinearRgbImage<f32> {
        let data = vec![sample; width * height * 3];
        LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::CameraNative, data).unwrap()
    }

    #[test]
    fn the_long_edge_is_limited_in_both_directions() {
        for (width, height) in [(MAX_LONG_EDGE, 1), (1, MAX_LONG_EDGE)] {
            assert!(SmartPreview::new(image(width, height, 0.5), metadata()).is_ok());
        }
        for (width, height) in [(MAX_LONG_EDGE + 1, 1), (1, MAX_LONG_EDGE + 1)] {
            assert!(matches!(
                SmartPreview::new(image(width, height, 0.5), metadata()),
                Err(SmartPreviewError::TooLarge { .. })
            ));
        }
    }

    #[test]
    fn what_a_file_cannot_hold_is_rejected() {
        for sample in [f32::NAN, f32::INFINITY] {
            assert!(SmartPreview::new(image(2, 1, sample), metadata()).is_err());
        }
        let mut not_finite = metadata();
        not_finite.camera.color_matrices[0].values[3] = f32::NAN;
        assert!(SmartPreview::new(image(2, 1, 0.5), not_finite).is_err());

        let mut converted = image(2, 1, 0.5);
        converted.set_space(LinearRgbSpace::Rec2020D65);
        assert!(SmartPreview::new(converted, metadata()).is_err());
    }
}
