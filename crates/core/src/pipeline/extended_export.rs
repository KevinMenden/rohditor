//! Full-resolution extended-range (HDR) rendition of a recipe.
//!
//! A second render of the same recipe, next to [`CpuPipeline::render_export`]: the same base,
//! geometry and resize, with the adjustment stage developing [`Rendition::Extended`]. The result
//! stays linear and unquantized, relative to diffuse white (1.0) and at most `headroom`.

use super::memory::{LocalWorkHeld, MemoryEstimate, memory_estimate};
use super::prepare::prepare_base;
use super::render::CpuPipeline;
use super::timings::StageTimings;
use super::types::RenderOptions;
use crate::base_render::output_geometry;
use crate::cpu::{
    Rendition, apply_effects, apply_per_pixel_adjustments, apply_post_per_pixel_adjustments,
    render_extended_linear_with_geometry,
};
use crate::export_resize::resize_for_export;
use crate::highlight::HighlightDiagnostics;
use crate::{CancellationToken, GamutMappingDiagnostics, OutputSize, PipelineError};
use rohditor_edit::EditRecipe;
use rohditor_image::{ExtendedLinearRgbImage, RgbPrimaries};
use rohditor_optics::OpticsProvenance;
use rohditor_raw::RawFrame;
use std::mem::size_of;
use std::time::Instant;

/// An extended-range rendition and its processing diagnostics.
#[derive(Debug)]
pub struct ExtendedRenderResult {
    pub image: ExtendedLinearRgbImage<f32>,
    pub timings: StageTimings,
    pub highlight_diagnostics: HighlightDiagnostics,
    pub detail: Option<crate::DetailProvenance>,
    pub output_gamut_diagnostics: GamutMappingDiagnostics,
    pub optics_provenance: Option<OpticsProvenance>,
    pub memory: MemoryEstimate,
}

impl CpuPipeline {
    /// Render the extended-range rendition of `recipe` at full resolution, in linear `primaries`
    /// up to `headroom`.
    ///
    /// Pixels whose channels are all below [`crate::HDR_SHOULDER_KNEE`] after the base rendering
    /// match the SDR [`Self::render_export`] of the same recipe; highlights above it rise toward
    /// `headroom` instead of 1.0. Output sharpening is not applied: it works on SDR-encoded
    /// values.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::render_export`], and when `headroom` is not finite or below 1.0.
    pub fn render_extended_export(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        primaries: RgbPrimaries,
        headroom: f32,
        size: OutputSize,
    ) -> Result<ExtendedRenderResult, PipelineError> {
        // Rejected before the expensive base preparation.
        crate::rendering::validate_headroom(headroom)?;
        let total_started = Instant::now();
        let cancellation = CancellationToken::new();
        let mut base = prepare_base(
            self,
            frame,
            recipe,
            options,
            LocalWorkHeld::UntilAdjusted,
            &CancellationToken::new(),
        )?;
        let geometry = output_geometry(&base.image, base.source_orientation, recipe)?;
        let (output_width, output_height) = geometry.output_dimensions();
        let target = size.resolve(output_width, output_height);
        let local = base.local_work(recipe, &self.assets.plugins, &cancellation)?;
        let memory = memory_estimate(
            &base,
            size_of::<f32>(),
            geometry,
            target,
            false,
            local.until_adjusted_bytes(),
            LocalWorkHeld::UntilAdjusted,
        )?;
        let adjustments_started = Instant::now();
        let local_presence = apply_per_pixel_adjustments(
            &mut base.image,
            recipe,
            local.stage.as_ref(),
            Rendition::Extended { headroom },
            &self.assets,
            &cancellation,
        )?;
        base.release_local_work(local);
        apply_post_per_pixel_adjustments(
            &mut base.image,
            recipe,
            local_presence.as_ref(),
            &self.assets,
            &cancellation,
        )?;
        drop(local_presence);
        base.timings.adjustments = adjustments_started.elapsed();

        let output_started = Instant::now();
        let (mut source, mut geometry) =
            resize_for_export(base.image, geometry, target, &cancellation)?;
        // Effects follow the output, so they run on the resized image.
        apply_effects(&mut source, &mut geometry, &recipe.effects, &cancellation)?;
        let (image, output_gamut_diagnostics) = render_extended_linear_with_geometry(
            &source,
            geometry,
            primaries,
            headroom,
            options.output_policy,
            &cancellation,
        )?;
        base.timings.output_conversion = output_started.elapsed();
        base.timings.total = total_started.elapsed();

        Ok(ExtendedRenderResult {
            image,
            timings: base.timings,
            highlight_diagnostics: base.highlight_diagnostics,
            detail: base.detail,
            output_gamut_diagnostics,
            optics_provenance: base.optics_provenance,
            memory,
        })
    }
}
