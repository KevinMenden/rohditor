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

pub(crate) fn preview_dimensions(
    width: usize,
    height: usize,
    max_long_edge: usize,
) -> Result<(usize, usize), PipelineError> {
    if width < 2 || height < 2 {
        return Err(invalid_dimensions(
            width,
            height,
            width,
            "preview development requires a crop of at least 2x2 pixels",
        ));
    }
    if max_long_edge < 2 {
        return Err(invalid_dimensions(
            width,
            height,
            width,
            "preview long edge must be at least 2 pixels",
        ));
    }
    let long_edge = width.max(height);
    if long_edge <= max_long_edge {
        return Ok((width, height));
    }

    let scale = |dimension: usize| -> Result<usize, PipelineError> {
        let numerator = dimension
            .checked_mul(max_long_edge)
            .and_then(|value| value.checked_add(long_edge / 2))
            .ok_or_else(|| {
                invalid_dimensions(width, height, width, "preview scale calculation overflowed")
            })?;
        Ok((numerator / long_edge).clamp(2, dimension))
    };
    Ok((scale(width)?, scale(height)?))
}
