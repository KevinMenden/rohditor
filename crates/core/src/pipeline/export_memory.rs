//! What an export will hold in memory, known before anything is developed.

use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;
use std::mem::size_of;

use super::local_detail::planned_export_peak;
use super::memory::{OutputBuffers, base_working_set_bytes, live};
use super::render::CpuPipeline;
use super::types::{PreviewOptions, RenderOptions};
use crate::base_render::dimension_overflow;
use crate::export_resize::resize_bytes;
use crate::{ExportFormat, ExportSettings, OutputGeometry, PipelineError};

impl CpuPipeline {
    /// An upper bound of the image buffers that exporting `frame` as `settings` say holds at one
    /// time, in bytes. For callers that hold other images next to an export and want both within
    /// [`crate::CPU_WORKING_SET_LIMIT_BYTES`]. AI upscaling is not in it.
    ///
    /// # Errors
    ///
    /// Fails when the recipe or the dimensions are not valid, and with
    /// [`PipelineError::WorkingSetLimit`] when the photo does not fit even on its own.
    pub fn export_working_set_bytes(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        settings: &ExportSettings,
    ) -> Result<usize, PipelineError> {
        let (width, height) = (frame.info.width, frame.info.height);
        let base = base_working_set_bytes(
            frame,
            recipe.raw.highlights.method,
            crate::optics::optics_enabled(&recipe.optics),
        )?;
        let full_size = PreviewOptions {
            render: options,
            max_long_edge: width.max(height),
        };
        let developing = planned_export_peak(self, frame, recipe, full_size)?;
        let output = output_peak(frame, recipe, options, settings)?;
        // The base of a gain-map export is held while its second rendition is developed.
        let held = match settings.format {
            ExportFormat::GainMapJpeg { .. } => samples(width, height, size_of::<u8>())?,
            _ => 0,
        };
        live(&[base.max(developing).max(output), held])
    }
}

/// Peak bytes from the adjusted image to the output samples, next to the RAW.
fn output_peak(
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: RenderOptions,
    settings: &ExportSettings,
) -> Result<usize, PipelineError> {
    let cropped = OutputGeometry::of_photo(&frame.info, options.raw_crop_policy, &recipe.geometry)?
        .output_dimensions();
    let target = settings.size.resolve(cropped.0, cropped.1);
    let resize = if target == cropped {
        0
    } else {
        resize_bytes(cropped, target).ok_or_else(|| dimension_overflow(target.0, target.1))?
    };
    let sample_bytes = match settings.format {
        // The extended-range rendition stays in floats.
        ExportFormat::GainMapJpeg { .. } => size_of::<f32>(),
        _ => settings.format.bit_depth().bytes_per_sample(),
    };
    let output = OutputBuffers {
        linear: samples(frame.info.width, frame.info.height, size_of::<f32>())?,
        resize,
        output_dimensions: target,
        display: samples(target.0, target.1, sample_bytes)?,
        sharpening: settings.sharpening.is_some(),
    };
    live(&[size_of_val(&*frame.mosaic), output.peak()?])
}

/// Bytes of a `width` x `height` RGB image.
fn samples(width: usize, height: usize, sample_bytes: usize) -> Result<usize, PipelineError> {
    (width.checked_mul(height))
        .and_then(|pixels| pixels.checked_mul(3 * sample_bytes))
        .ok_or_else(|| dimension_overflow(width, height))
}
