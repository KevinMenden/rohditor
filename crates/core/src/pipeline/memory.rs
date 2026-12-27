//! Checked working-set estimates used before allocating processing buffers.

use super::prepare::DemosaicedBase;
use crate::base_render::{dimension_overflow, validate_working_set};
use crate::cpu::preview_dimensions;
use crate::highlight::HighlightDiagnostics;
use crate::{OutputGeometry, PipelineError};
use rohditor_edit::HighlightMethod;
use rohditor_raw::RawFrame;
use std::mem::size_of;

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

/// Scratch bytes of the highlight stage before its input is known: as if something were clipped.
pub(super) fn highlight_scratch_bytes(
    method: HighlightMethod,
    width: usize,
    height: usize,
) -> Result<usize, PipelineError> {
    match method {
        HighlightMethod::Opposed => rohditor_highlight::opposed_scratch_bytes(width, height)
            .ok_or_else(|| dimension_overflow(width, height)),
        HighlightMethod::Off | HighlightMethod::Clip => Ok(0),
    }
}

/// How long a render holds the mask layers' work (planes, local detail copies, presence scratch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LocalWorkHeld {
    /// An export drops it once the adjustments ran, before it makes the output buffers.
    UntilAdjusted,
    ThroughOutput,
}

pub(super) fn memory_estimate(
    base: &DemosaicedBase,
    display_sample_bytes: usize,
    output_geometry: OutputGeometry,
    final_dimensions: (usize, usize),
    output_sharpening: bool,
    local_adjustment_bytes: usize,
    local_work_held: LocalWorkHeld,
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
    let output_buffers = OutputBuffers {
        linear: linear_rgb_bytes,
        resize: export_resize_bytes,
        output_dimensions: final_dimensions,
        display: display_rgb_bytes,
        sharpening: output_sharpening,
    }
    .peak()?;
    let render_peak = match local_work_held {
        LocalWorkHeld::UntilAdjusted => {
            live(&[linear_rgb_bytes, local_adjustment_bytes])?.max(output_buffers)
        }
        LocalWorkHeld::ThroughOutput => live(&[local_adjustment_bytes, output_buffers])?,
    };
    let output_peak = live(&[decoded_raw_bytes, render_peak])?;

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
    validate_working_set(base_working_set_bytes(
        frame,
        highlight_method,
        optics_enabled,
    )?)
}

/// Peak bytes of developing the full-resolution base when no detail filter or defringe runs, so
/// optics makes a whole second image.
pub(super) fn base_working_set_bytes(
    frame: &RawFrame,
    highlight_method: HighlightMethod,
    optics_enabled: bool,
) -> Result<usize, PipelineError> {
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
    let highlight_scratch_bytes =
        highlight_scratch_bytes(highlight_method, frame.info.width, frame.info.height)?;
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
    decoded_raw_bytes
        .checked_add(image_peak.max(highlight_peak).max(optics_peak))
        .ok_or_else(|| dimension_overflow(frame.info.width, frame.info.height))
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
    let highlight_scratch_bytes =
        highlight_scratch_bytes(highlight_method, full_width, full_height)?;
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

/// What the spatial stage (optics, defringe, reduction) holds next to the image it works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SpatialWork {
    pub(super) bytes: usize,
    /// Optics corrects one color channel at a time, because a whole second image does not fit.
    pub(super) optics_by_channel: bool,
}

impl SpatialWork {
    /// For a `width` x `height` source when `available` bytes are left next to it. `reduces` is
    /// whether the result is smaller than the source.
    pub(super) fn plan(
        (width, height): (usize, usize),
        optics: bool,
        reduces: bool,
        defringe_scratch: usize,
        available: usize,
    ) -> Result<Self, PipelineError> {
        let overflow = || dimension_overflow(width, height);
        let plane = width
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(size_of::<f32>()))
            .ok_or_else(overflow)?;
        let image = plane.checked_mul(3).ok_or_else(overflow)?;
        let optics_scratch = width
            .checked_mul(6 * size_of::<f32>())
            .ok_or_else(overflow)?;
        let optics_by_channel = optics && live(&[image, optics_scratch])? > available;
        let optics_bytes = match (optics, optics_by_channel) {
            (false, _) => 0,
            (true, false) => live(&[image, optics_scratch])?,
            (true, true) => live(&[plane, optics_scratch])?,
        };
        // The passes of a reduction are at most as large as its source.
        let reduction = if reduces { image } else { 0 };
        Ok(Self {
            bytes: optics_bytes.max(defringe_scratch).max(reduction),
            optics_by_channel,
        })
    }
}

/// Full-resolution buffers alive while a RAW frame is developed to linear
/// RGB, in bytes. Both preparations (the full-resolution base and the preview
/// reconstruction) size their working-set peak from it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct DevelopmentBuffers {
    pub(super) decoded_raw: usize,
    pub(super) normalized_mosaic: usize,
    pub(super) highlight_scratch: usize,
    /// One full-resolution linear RGB image.
    pub(super) linear: usize,
    pub(super) optics_output: usize,
    pub(super) optics_scratch: usize,
    /// Scratch of the in-place stages on the linear image: capture detail
    /// and, on the preview path, defringe. They run one after another.
    pub(super) detail_scratch: usize,
}

impl DevelopmentBuffers {
    /// The highest live total from normalization through the in-place stages.
    /// The decoded RAW stays alive throughout; the normalized mosaic is freed
    /// after the demosaic.
    pub(super) fn peak(&self) -> Result<usize, PipelineError> {
        let Self {
            decoded_raw,
            normalized_mosaic,
            highlight_scratch,
            linear,
            optics_output,
            optics_scratch,
            detail_scratch,
        } = *self;
        Ok(live(&[decoded_raw, normalized_mosaic, highlight_scratch])?
            .max(live(&[decoded_raw, normalized_mosaic, linear])?)
            .max(live(&[decoded_raw, linear, optics_output, optics_scratch])?)
            .max(live(&[decoded_raw, linear, detail_scratch])?))
    }

    /// The peak of the full-resolution base. Unlike [`Self::peak`], it counts
    /// the normalized mosaic as alive during optics, although the base path
    /// frees it after the demosaic as well. The base has always been sized
    /// this way; the over-estimate is kept so the working-set limit admits
    /// exactly the same frames.
    pub(super) fn base_peak(&self) -> Result<usize, PipelineError> {
        let conservative_optics = live(&[
            self.decoded_raw,
            self.normalized_mosaic,
            self.linear,
            self.optics_output,
            self.optics_scratch,
        ])?;
        Ok(self.peak()?.max(conservative_optics))
    }

    /// The peak of reducing the linear image to a preview: a horizontal pass
    /// into `intermediate` bytes while the optics buffers are still alive,
    /// then a vertical pass into `reduced` bytes.
    pub(super) fn reduction_peak(
        &self,
        intermediate: usize,
        reduced: usize,
    ) -> Result<usize, PipelineError> {
        let horizontal = live(&[
            self.decoded_raw,
            self.linear,
            self.optics_output,
            self.optics_scratch,
            intermediate,
        ])?;
        let vertical = live(&[self.decoded_raw, intermediate, reduced])?;
        Ok(horizontal.max(vertical))
    }
}

/// Buffers of the output step, from the adjusted linear image to the display samples, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OutputBuffers {
    /// The adjusted linear image.
    pub(super) linear: usize,
    /// What a resize needs next to `linear`; 0 without one.
    pub(super) resize: usize,
    pub(super) output_dimensions: (usize, usize),
    /// The output samples.
    pub(super) display: usize,
    /// Output sharpening, which needs the output as encoded floats first.
    pub(super) sharpening: bool,
}

impl OutputBuffers {
    /// The highest live total of the steps, each of which frees what the next one does not need:
    /// the resize frees the linear image, and encoding for sharpening frees its source.
    pub(super) fn peak(&self) -> Result<usize, PipelineError> {
        let (width, height) = self.output_dimensions;
        let overflow = || dimension_overflow(width, height);
        let output_floats = width
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(3 * size_of::<f32>()))
            .ok_or_else(overflow)?;
        let source = if self.resize == 0 {
            self.linear
        } else {
            output_floats
        };
        let encoding = if self.sharpening {
            let planes = rohditor_detail::output_sharpen_scratch_bytes(width, height)
                .ok_or_else(overflow)?;
            live(&[source, output_floats])?.max(live(&[output_floats, planes.max(self.display)])?)
        } else {
            live(&[source, self.display])?
        };
        Ok(live(&[self.linear, self.resize])?.max(encoding))
    }
}

/// The total size of buffers alive at the same time.
pub(super) fn live(buffers: &[usize]) -> Result<usize, PipelineError> {
    buffers
        .iter()
        .try_fold(0_usize, |total, &bytes| total.checked_add(bytes))
        .ok_or_else(|| dimension_overflow(0, 0))
}

#[cfg(test)]
mod tests {
    use super::{DevelopmentBuffers, OutputBuffers};
    use crate::export_resize::resize_bytes;
    use crate::{CPU_WORKING_SET_LIMIT_BYTES, PipelineError};

    // A 6000x4000 frame: u16 RAW, f32 mosaic, f32 RGB, reduced to 3000x2000.
    const RAW: usize = 6_000 * 4_000 * 2;
    const MOSAIC: usize = 6_000 * 4_000 * 4;
    const LINEAR: usize = 6_000 * 4_000 * 12;
    const INTERMEDIATE: usize = 3_000 * 4_000 * 12;
    const REDUCED: usize = 3_000 * 2_000 * 12;

    fn buffers(highlight: usize, optics: (usize, usize), detail: usize) -> DevelopmentBuffers {
        DevelopmentBuffers {
            decoded_raw: RAW,
            normalized_mosaic: MOSAIC,
            highlight_scratch: highlight,
            linear: LINEAR,
            optics_output: optics.0,
            optics_scratch: optics.1,
            detail_scratch: detail,
        }
    }

    // The expected numbers are the ones the base and preview preparations
    // computed before they shared `DevelopmentBuffers`.
    #[test]
    fn peaks_of_a_6000_by_4000_frame_with_optics() -> Result<(), PipelineError> {
        let buffers = buffers(0, (LINEAR, 24_000_000), 0);
        assert_eq!(buffers.base_peak()?, 744_000_000);
        assert_eq!(buffers.peak()?, 648_000_000);
        let reduction = buffers.reduction_peak(INTERMEDIATE, REDUCED)?;
        assert_eq!(buffers.peak()?.max(reduction), 792_000_000);
        Ok(())
    }

    #[test]
    fn peaks_of_a_6000_by_4000_frame_with_highlight_and_detail_scratch() -> Result<(), PipelineError>
    {
        let buffers = buffers(600_000_000, (0, 0), 500_000_000);
        assert_eq!(buffers.base_peak()?, 836_000_000);
        assert_eq!(buffers.peak()?, 836_000_000);
        let reduction = buffers.reduction_peak(INTERMEDIATE, REDUCED)?;
        assert_eq!(reduction, 480_000_000);
        Ok(())
    }

    #[test]
    fn peaks_report_overflow_instead_of_wrapping() {
        let buffers = buffers(usize::MAX, (0, 0), 0);
        assert!(buffers.peak().is_err());
        assert!(buffers.base_peak().is_err());
    }

    /// Output of an uncropped `width` x `height` photo resized to `output`, with 16-bit samples.
    fn output(
        (width, height): (usize, usize),
        output: (usize, usize),
        sharpening: bool,
    ) -> OutputBuffers {
        let resize = if output == (width, height) {
            0
        } else {
            resize_bytes((width, height), output).expect("test sizes do not overflow")
        };
        OutputBuffers {
            linear: width * height * 12,
            resize,
            output_dimensions: output,
            display: output.0 * output.1 * 6,
            sharpening,
        }
    }

    #[test]
    fn a_sharpened_export_holds_two_float_images_at_most() -> Result<(), PipelineError> {
        // 48 MP: 576 MB linear next to 576 MB encoded, then the encoded image next to its planes.
        let size = (8_000, 6_000);
        assert_eq!(output(size, size, true).peak()?, 1_152_000_000);
        assert_eq!(output(size, size, false).peak()?, 864_000_000);
        // 61 MP with its RAW fits too.
        let (width, height) = (9_504, 6_336);
        let peak = output((width, height), (width, height), true).peak()?;
        assert!(width * height * 2 + peak <= CPU_WORKING_SET_LIMIT_BYTES);
        Ok(())
    }

    #[test]
    fn sharpening_a_resized_export_needs_no_more_than_the_resize() -> Result<(), PipelineError> {
        // The linear image, its copy, the horizontal pass and the result.
        let resized = 576_000_000 + 576_000_000 + 288_000_000 + 144_000_000;
        for sharpening in [false, true] {
            let buffers = output((8_000, 6_000), (4_000, 3_000), sharpening);
            assert_eq!(buffers.peak()?, resized);
        }
        Ok(())
    }

    #[test]
    fn a_cropped_export_holds_the_whole_image_while_it_encodes() -> Result<(), PipelineError> {
        // A crop of 48 MP to 4000x3000 without a resize.
        let cropped = OutputBuffers {
            linear: 8_000 * 6_000 * 12,
            resize: 0,
            output_dimensions: (4_000, 3_000),
            display: 4_000 * 3_000 * 6,
            sharpening: true,
        };
        assert_eq!(cropped.peak()?, 576_000_000 + 144_000_000);
        Ok(())
    }
}
