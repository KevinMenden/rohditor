//! Preview-resolution headroom indicator map rendered from a cached preview base.
//!
//! Runs the extended-range adjustment stage ([`Rendition::Extended`]) on the same
//! [`DemosaicedBase`] and [`OutputGeometry`] as [`CpuPipeline::render_preview_from_base`], then
//! maps each pixel through [`DisplayOutputTransform`] and records how many stops above diffuse
//! white it reaches without keeping a full-resolution float buffer.

use std::mem::size_of;

use rayon::prelude::*;
use rohditor_edit::EditRecipe;
use rohditor_image::RgbPrimaries;

use super::memory::{LocalWorkHeld, memory_estimate};
use super::prepare::{CpuPreviewWorkspace, DemosaicedBase, validate_base_recipe};
use super::render::CpuPipeline;
use crate::OutputPolicy;
use crate::analysis::encode_headroom_pixel;
use crate::base_render::output_geometry;
use crate::base_render::{dimension_overflow, validate_working_set};
use crate::color::DisplayOutputTransform;
use crate::cpu::{Rendition, apply_adjustments_with_local, apply_effects};
use crate::{CancellationToken, HeadroomMap, PipelineError};

impl CpuPipeline {
    /// Compute the [`HeadroomMap`] of `recipe` from a cached preview `base`, showing which
    /// preview pixels exceed diffuse white under a `headroom_stops` extended-range rendition.
    ///
    /// Uses the exact same orientation, crop, and output gamut policy as the displayed preview,
    /// reusing `workspace` so no extra full-preview float buffer is kept between calls.
    ///
    /// # Errors
    ///
    /// Returns [`PipelineError`] when `headroom_stops` is not finite and positive, when the recipe
    /// or geometry is invalid or does not match `base`, when the working set exceeds the limit, on
    /// allocation failure, or when `cancellation` fires.
    #[allow(clippy::too_many_arguments)]
    pub fn render_headroom_overlay_from_base(
        &self,
        base: &DemosaicedBase,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        primaries: RgbPrimaries,
        headroom_stops: f32,
        workspace: &mut CpuPreviewWorkspace,
        cancellation: &CancellationToken,
    ) -> Result<HeadroomMap, PipelineError> {
        let headroom = headroom_stops.exp2();
        if headroom_stops.is_nan() || headroom_stops <= 0.0 {
            return Err(PipelineError::InvalidHeadroom { headroom });
        }
        crate::rendering::validate_headroom(headroom)?;
        let span = tracing::info_span!(
            "cpu.headroom_overlay",
            width = base.image.width(),
            height = base.image.height(),
            headroom_stops
        );
        let _guard = span.enter();
        cancellation.checkpoint()?;
        validate_base_recipe(base, recipe)?;
        let retained_base_bytes = base
            .image
            .data()
            .len()
            .checked_mul(size_of::<f32>())
            .ok_or_else(|| dimension_overflow(base.image.width(), base.image.height()))?;
        let mut geometry = output_geometry(base.image(), base.source_orientation, recipe)?;
        let local = base.local_work(recipe, &self.assets.plugins, cancellation)?;
        let mut memory = memory_estimate(
            base,
            size_of::<u8>(),
            geometry,
            geometry.output_dimensions(),
            false,
            local.bytes(),
            LocalWorkHeld::ThroughOutput,
        )?;
        let retained_peak = base
            .decoded_raw_bytes
            .checked_add(retained_base_bytes)
            .and_then(|bytes| bytes.checked_add(retained_base_bytes))
            .and_then(|bytes| bytes.checked_add(memory.display_rgb_bytes))
            .and_then(|bytes| bytes.checked_add(memory.local_adjustment_bytes))
            .ok_or_else(|| dimension_overflow(base.image.width(), base.image.height()))?;
        memory.estimated_peak_bytes = memory.estimated_peak_bytes.max(retained_peak);
        validate_working_set(memory.estimated_peak_bytes)?;

        let working = workspace.reset_from(base);
        cancellation.checkpoint()?;
        apply_adjustments_with_local(
            working,
            recipe,
            local.stage.as_ref(),
            Rendition::Extended { headroom },
            &self.assets,
            cancellation,
        )?;
        apply_effects(working, &mut geometry, &recipe.effects, cancellation)?;

        let (output_width, output_height) = geometry.output_dimensions();
        let pixel_count = output_width
            .checked_mul(output_height)
            .ok_or_else(|| dimension_overflow(output_width, output_height))?;
        let mut data = Vec::new();
        data.try_reserve_exact(pixel_count)
            .map_err(|_| PipelineError::Allocation {
                elements: pixel_count,
            })?;
        data.resize(pixel_count, 0);

        let transform = DisplayOutputTransform::new(primaries);
        data.par_chunks_mut(output_width).enumerate().try_for_each(
            |(output_y, row)| -> Result<(), PipelineError> {
                cancellation.checkpoint()?;
                for (output_x, pixel) in row.iter_mut().enumerate() {
                    let source = geometry.sample_rgb(
                        working.data(),
                        working.row_stride(),
                        output_x,
                        output_y,
                    );
                    let mapped =
                        transform.map([source[0], source[1], source[2]], output_policy, headroom);
                    *pixel = encode_headroom_pixel(mapped.linear_rgb, headroom_stops);
                }
                Ok(())
            },
        )?;

        HeadroomMap::new(output_width, output_height, headroom_stops, data)
    }
}
