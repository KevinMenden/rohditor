//! Checked working-set estimates used before allocating processing buffers.

use super::prepare::DemosaicedBase;
use crate::cpu::preview_dimensions;
use crate::highlight::HighlightDiagnostics;
use crate::{OutputGeometry, PipelineError};
use rohditor_edit::HighlightMethod;
use rohditor_raw::RawFrame;
use std::mem::size_of;

/// Maximum estimated live CPU image buffers for one render operation.
pub const CPU_WORKING_SET_LIMIT_BYTES: usize = 2 * 1_024 * 1_024 * 1_024;

/// Deterministic buffer-size estimate; this is not an operating-system RSS reading.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryEstimate {
    pub decoded_raw_bytes: usize,
    pub normalized_mosaic_bytes: usize,
    pub highlight_scratch_bytes: usize,
    pub detail_scratch_bytes: usize,
    pub optics_output_bytes: usize,
    pub optics_scratch_bytes: usize,
    pub resample_intermediate_bytes: usize,
    pub linear_rgb_bytes: usize,
    /// Cropped, horizontal-pass and resized linear buffers of an export resize.
    pub export_resize_bytes: usize,
    pub display_rgb_bytes: usize,
    /// Prepared mask layers, their tone tables and per-thread alpha rows.
    pub local_adjustment_bytes: usize,
    pub estimated_peak_bytes: usize,
}

pub(super) fn estimated_highlight_scratch_bytes(
    method: HighlightMethod,
    diagnostics: HighlightDiagnostics,
    width: usize,
    height: usize,
) -> Result<usize, PipelineError> {
    let needs_scratch = match diagnostics {
        HighlightDiagnostics::Opposed(stats) if method == HighlightMethod::Opposed => {
            stats.suspected_clipped_sites > 0
        }
        _ => false,
    };
    if !needs_scratch {
        return Ok(0);
    }
    let scratch = match method {
        HighlightMethod::Opposed => rohditor_highlight::opposed_scratch_bytes,
        HighlightMethod::Off | HighlightMethod::Clip => unreachable!("scratch is not needed"),
    };
    scratch(width, height).ok_or_else(|| dimension_overflow(width, height))
}

pub(super) fn memory_estimate(
    base: &DemosaicedBase,
    display_sample_bytes: usize,
    output_geometry: OutputGeometry,
    final_dimensions: (usize, usize),
    output_sharpening: bool,
    local_adjustment_bytes: usize,
) -> Result<MemoryEstimate, PipelineError> {
    let width = base.image.width();
    let height = base.image.height();
    let pixels = width
        .checked_mul(height)
        .ok_or_else(|| dimension_overflow(width, height))?;
    let decoded_raw_bytes = base.decoded_raw_bytes;
    let normalized_mosaic_bytes = base.normalized_mosaic_bytes;
    let resample_intermediate_bytes = base.resample_intermediate_bytes;
    let linear_rgb_bytes = pixels
        .checked_mul(3)
        .and_then(|elements| elements.checked_mul(size_of::<f32>()))
        .ok_or_else(|| dimension_overflow(width, height))?;
    let (output_width, output_height) = final_dimensions;
    let export_resize_bytes = if final_dimensions == output_geometry.output_dimensions() {
        0
    } else {
        crate::export_resize::resize_bytes(output_geometry.output_dimensions(), final_dimensions)
            .ok_or_else(|| dimension_overflow(output_width, output_height))?
    };
    let output_pixels = output_width
        .checked_mul(output_height)
        .ok_or_else(|| dimension_overflow(output_width, output_height))?;
    let display_rgb_bytes = output_pixels
        .checked_mul(3)
        .and_then(|elements| elements.checked_mul(display_sample_bytes))
        .ok_or_else(|| dimension_overflow(width, height))?;
    // Sharpening holds a float-encoded copy and its planes next to the output.
    let output_sharpening_bytes = if output_sharpening {
        crate::cpu::sharpened_output_bytes(output_width, output_height)
            .ok_or_else(|| dimension_overflow(output_width, output_height))?
    } else {
        0
    };
    let output_peak = decoded_raw_bytes
        .checked_add(linear_rgb_bytes)
        .and_then(|bytes| bytes.checked_add(output_sharpening_bytes))
        .and_then(|bytes| bytes.checked_add(export_resize_bytes))
        .and_then(|bytes| bytes.checked_add(display_rgb_bytes))
        .and_then(|bytes| bytes.checked_add(local_adjustment_bytes))
        .ok_or_else(|| dimension_overflow(width, height))?;

    let estimate = MemoryEstimate {
        decoded_raw_bytes,
        normalized_mosaic_bytes,
        highlight_scratch_bytes: base.highlight_scratch_bytes,
        detail_scratch_bytes: base.detail_scratch_bytes,
        optics_output_bytes: base.optics_output_bytes,
        optics_scratch_bytes: base.optics_scratch_bytes,
        resample_intermediate_bytes,
        linear_rgb_bytes,
        export_resize_bytes,
        display_rgb_bytes,
        local_adjustment_bytes,
        estimated_peak_bytes: base.preparation_peak_bytes.max(output_peak),
    };
    validate_working_set(estimate.estimated_peak_bytes)?;
    Ok(estimate)
}

pub(super) fn validate_base_working_set(
    frame: &RawFrame,
    highlight_method: HighlightMethod,
    optics_enabled: bool,
) -> Result<(), PipelineError> {
    let full_pixels = frame
        .info
        .width
        .checked_mul(frame.info.height)
        .ok_or_else(|| dimension_overflow(frame.info.width, frame.info.height))?;
    let decoded_raw_bytes = frame
        .mosaic
        .len()
        .checked_mul(size_of::<u16>())
        .ok_or_else(|| dimension_overflow(frame.info.width, frame.info.height))?;
    let normalized_bytes = full_pixels
        .checked_mul(size_of::<f32>())
        .ok_or_else(|| dimension_overflow(frame.info.width, frame.info.height))?;
    let linear_bytes = full_pixels
        .checked_mul(3 * size_of::<f32>())
        .ok_or_else(|| dimension_overflow(frame.info.width, frame.info.height))?;
    let highlight_scratch_bytes = match highlight_method {
        HighlightMethod::Opposed => {
            rohditor_highlight::opposed_scratch_bytes(frame.info.width, frame.info.height)
                .ok_or_else(|| dimension_overflow(frame.info.width, frame.info.height))?
        }
        HighlightMethod::Off | HighlightMethod::Clip => 0,
    };
    let highlight_peak = normalized_bytes
        .checked_add(highlight_scratch_bytes)
        .ok_or_else(|| dimension_overflow(frame.info.width, frame.info.height))?;
    let image_peak = normalized_bytes
        .checked_add(linear_bytes)
        .ok_or_else(|| dimension_overflow(frame.info.width, frame.info.height))?;
    let optics_scratch_bytes = if optics_enabled {
        frame
            .info
            .width
            .checked_mul(6)
            .and_then(|elements| elements.checked_mul(size_of::<f32>()))
            .ok_or_else(|| dimension_overflow(frame.info.width, frame.info.height))?
    } else {
        0
    };
    let optics_peak = linear_bytes
        .checked_add(linear_bytes)
        .and_then(|bytes| bytes.checked_add(optics_scratch_bytes))
        .ok_or_else(|| dimension_overflow(frame.info.width, frame.info.height))?;
    let working_bytes = decoded_raw_bytes
        .checked_add(image_peak.max(highlight_peak).max(optics_peak))
        .ok_or_else(|| dimension_overflow(frame.info.width, frame.info.height))?;
    validate_working_set(working_bytes)
}

pub(super) fn validate_preview_working_set(
    frame: &RawFrame,
    max_long_edge: usize,
    highlight_method: HighlightMethod,
    optics_enabled: bool,
) -> Result<(), PipelineError> {
    let full_width = frame.info.width;
    let full_height = frame.info.height;
    let full_pixels = full_width
        .checked_mul(full_height)
        .ok_or_else(|| dimension_overflow(full_width, full_height))?;
    let decoded_raw_bytes = frame
        .mosaic
        .len()
        .checked_mul(size_of::<u16>())
        .ok_or_else(|| dimension_overflow(full_width, full_height))?;
    let normalized_bytes = full_pixels
        .checked_mul(size_of::<f32>())
        .ok_or_else(|| dimension_overflow(full_width, full_height))?;
    let full_linear_bytes = full_pixels
        .checked_mul(3 * size_of::<f32>())
        .ok_or_else(|| dimension_overflow(full_width, full_height))?;
    let (target_width, _) = preview_dimensions(full_width, full_height, max_long_edge)?;
    let intermediate_bytes = target_width
        .checked_mul(full_height)
        .and_then(|pixels| pixels.checked_mul(3 * size_of::<f32>()))
        .ok_or_else(|| dimension_overflow(target_width, full_height))?;
    let highlight_scratch_bytes = match highlight_method {
        HighlightMethod::Opposed => {
            rohditor_highlight::opposed_scratch_bytes(full_width, full_height)
                .ok_or_else(|| dimension_overflow(full_width, full_height))?
        }
        HighlightMethod::Off | HighlightMethod::Clip => 0,
    };
    let demosaic_peak = normalized_bytes
        .checked_add(full_linear_bytes)
        .ok_or_else(|| dimension_overflow(full_width, full_height))?;
    let highlight_peak = normalized_bytes
        .checked_add(highlight_scratch_bytes)
        .ok_or_else(|| dimension_overflow(full_width, full_height))?;
    let optics_scratch_bytes = if optics_enabled {
        full_width
            .checked_mul(6)
            .and_then(|elements| elements.checked_mul(size_of::<f32>()))
            .ok_or_else(|| dimension_overflow(full_width, full_height))?
    } else {
        0
    };
    let optics_peak = full_linear_bytes
        .checked_add(full_linear_bytes)
        .and_then(|bytes| bytes.checked_add(optics_scratch_bytes))
        .ok_or_else(|| dimension_overflow(full_width, full_height))?;
    let horizontal_peak = full_linear_bytes
        .checked_add(intermediate_bytes)
        .ok_or_else(|| dimension_overflow(full_width, full_height))?;
    let conservative_peak = decoded_raw_bytes
        .checked_add(
            demosaic_peak
                .max(highlight_peak)
                .max(optics_peak)
                .max(horizontal_peak),
        )
        .ok_or_else(|| dimension_overflow(full_width, full_height))?;
    validate_working_set(conservative_peak)
}

pub(super) struct PreviewPreparationInputs {
    pub(super) decoded_raw_bytes: usize,
    pub(super) normalized_mosaic_bytes: usize,
    pub(super) full_linear_bytes: usize,
    pub(super) highlight_scratch_bytes: usize,
    pub(super) optics_output_bytes: usize,
    pub(super) optics_scratch_bytes: usize,
    pub(super) resample_intermediate_bytes: usize,
    pub(super) reduced_linear_bytes: usize,
    pub(super) unchanged_dimensions: bool,
}

pub(super) fn preview_preparation_peak(
    inputs: PreviewPreparationInputs,
) -> Result<usize, PipelineError> {
    let PreviewPreparationInputs {
        decoded_raw_bytes,
        normalized_mosaic_bytes,
        full_linear_bytes,
        highlight_scratch_bytes,
        optics_output_bytes,
        optics_scratch_bytes,
        resample_intermediate_bytes,
        reduced_linear_bytes,
        unchanged_dimensions,
    } = inputs;
    let demosaic_peak = decoded_raw_bytes
        .checked_add(normalized_mosaic_bytes)
        .and_then(|bytes| bytes.checked_add(full_linear_bytes));
    let highlight_peak = decoded_raw_bytes
        .checked_add(normalized_mosaic_bytes)
        .and_then(|bytes| bytes.checked_add(highlight_scratch_bytes));
    let horizontal_peak = decoded_raw_bytes
        .checked_add(full_linear_bytes)
        .and_then(|bytes| bytes.checked_add(optics_output_bytes))
        .and_then(|bytes| bytes.checked_add(optics_scratch_bytes))
        .and_then(|bytes| bytes.checked_add(resample_intermediate_bytes));
    let optics_peak = decoded_raw_bytes
        .checked_add(full_linear_bytes)
        .and_then(|bytes| bytes.checked_add(optics_output_bytes))
        .and_then(|bytes| bytes.checked_add(optics_scratch_bytes));
    let vertical_peak = decoded_raw_bytes
        .checked_add(resample_intermediate_bytes)
        .and_then(|bytes| bytes.checked_add(reduced_linear_bytes));
    let demosaic_peak = demosaic_peak
        .ok_or_else(|| dimension_overflow(0, 0))?
        .max(highlight_peak.ok_or_else(|| dimension_overflow(0, 0))?)
        .max(optics_peak.ok_or_else(|| dimension_overflow(0, 0))?);
    let peak = if unchanged_dimensions {
        demosaic_peak
    } else {
        let horizontal_peak = horizontal_peak.ok_or_else(|| dimension_overflow(0, 0))?;
        let vertical_peak = vertical_peak.ok_or_else(|| dimension_overflow(0, 0))?;
        demosaic_peak.max(horizontal_peak).max(vertical_peak)
    };
    Ok(peak)
}

pub(super) fn validate_working_set(estimated_bytes: usize) -> Result<(), PipelineError> {
    if estimated_bytes <= CPU_WORKING_SET_LIMIT_BYTES {
        Ok(())
    } else {
        Err(PipelineError::WorkingSetLimit {
            estimated_bytes,
            max_bytes: CPU_WORKING_SET_LIMIT_BYTES,
        })
    }
}

pub(super) fn dimension_overflow(width: usize, height: usize) -> PipelineError {
    PipelineError::InvalidDimensions {
        width,
        height,
        row_stride: width,
        reason: "memory-size calculation overflowed".to_owned(),
    }
}
