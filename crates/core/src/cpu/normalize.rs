//! RAW layout validation and scene-linear mosaic normalization.

use rohditor_image::MosaicImage;
use rohditor_raw::{RawFileInfo, RawFrame};

use super::common::invalid_dimensions;
use crate::{CancellationToken, PipelineError, RawCropPolicy};

/// Validated sensor-development dimensions before user crop and orientation.
/// Backends can preflight resource limits without allocating a normalized image.
pub fn raw_crop_dimensions(
    info: &RawFileInfo,
    policy: RawCropPolicy,
) -> Result<(usize, usize), PipelineError> {
    crate::pipeline::sensor::raw_crop_dimensions(info, policy)
}

/// Crop the decoded sensor frame and normalize samples as `(sample-black)/(white-black)`.
///
/// Negative values and values above one are intentionally retained for later
/// highlight handling. Level patterns remain indexed in original sensor coordinates.
pub fn normalize_raw(
    frame: &RawFrame,
    crop_policy: RawCropPolicy,
) -> Result<MosaicImage<f32>, PipelineError> {
    normalize_raw_impl(frame, crop_policy, None, &CancellationToken::new())
}

/// Normalize a resolution-limited Bayer mosaic for interactive development.
///
/// Samples are selected on their original color-filter phase, so reducing the
/// mosaic never turns a red, green, or blue sensor site into a different CFA
/// color. The output preserves the crop aspect ratio and never exceeds
/// `max_long_edge` on its longest side.
pub fn normalize_raw_preview(
    frame: &RawFrame,
    crop_policy: RawCropPolicy,
    max_long_edge: usize,
) -> Result<MosaicImage<f32>, PipelineError> {
    normalize_raw_impl(
        frame,
        crop_policy,
        Some(max_long_edge),
        &CancellationToken::new(),
    )
}

fn normalize_raw_impl(
    frame: &RawFrame,
    crop_policy: RawCropPolicy,
    max_long_edge: Option<usize>,
    cancellation: &CancellationToken,
) -> Result<MosaicImage<f32>, PipelineError> {
    let contract = crate::pipeline::sensor::NormalizationContract::from_frame(frame, crop_policy)?;
    cancellation.checkpoint()?;

    let (output_width, output_height) = match max_long_edge {
        Some(max_long_edge) => preview_dimensions(
            contract.crop().dimensions().0,
            contract.crop().dimensions().1,
            max_long_edge,
        )?,
        None => contract.crop().dimensions(),
    };
    let span = tracing::info_span!(
        "cpu.normalize",
        source_width = frame.info.width,
        source_height = frame.info.height,
        output_width,
        output_height,
        preview = max_long_edge.is_some()
    );
    let _guard = span.enter();

    contract.normalize_preview(frame, (output_width, output_height), cancellation)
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
