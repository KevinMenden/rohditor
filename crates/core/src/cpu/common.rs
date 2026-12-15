//! Shared CPU stage helpers.

use rohditor_color::REC2020_LUMINANCE;
use rohditor_image::{LinearRgbImage, LinearRgbSpace};

use crate::PipelineError;

pub(super) fn require_space(
    image: &LinearRgbImage<f32>,
    expected: LinearRgbSpace,
) -> Result<(), PipelineError> {
    if image.space() == expected {
        Ok(())
    } else {
        Err(PipelineError::WrongImageState {
            expected: expected.description(),
            actual: image.space().description(),
        })
    }
}

pub(super) fn invalid_dimensions(
    width: usize,
    height: usize,
    row_stride: usize,
    reason: &str,
) -> PipelineError {
    PipelineError::InvalidDimensions {
        width,
        height,
        row_stride,
        reason: reason.to_owned(),
    }
}

#[inline(always)]
pub(in crate::cpu) fn luminance(pixel: &[f32]) -> f32 {
    pixel[0] * REC2020_LUMINANCE[0]
        + pixel[1] * REC2020_LUMINANCE[1]
        + pixel[2] * REC2020_LUMINANCE[2]
}
