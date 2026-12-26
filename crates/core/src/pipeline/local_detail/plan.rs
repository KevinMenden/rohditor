//! How the copies of a photo are made and kept, so that the working set stays within its limit.

use std::mem::size_of;

use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;

use crate::PipelineError;
use crate::base_render::{LocalWork, dimension_overflow, validate_working_set, working_set_left};
use crate::cpu::preview_dimensions;
use crate::pipeline::detail::{MeasuredNoise, filter_scratch_bytes};
use crate::pipeline::memory::{SpatialWork, highlight_scratch_bytes, live};
use crate::pipeline::{PreviewOptions, defringe};
use crate::plugin_stage::PluginSet;

/// What is held while a copy or the base is developed. Every one of them starts from the same
/// demosaiced image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CopyPlan {
    /// Keeps the demosaiced image until the base takes it, and the finished copies as developed.
    KeepSource,
    /// Demosaics again for every copy and the base, and keeps the finished copies as 16-bit
    /// floats: slower and with rounded copies, for photos that do not fit otherwise.
    Compact,
}

impl CopyPlan {
    /// The first plan that fits, and its peak in bytes. Checked before anything is allocated: a
    /// photo that does not fit should not fail only after the first copies.
    pub(super) fn choose(
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        variants: &[EditRecipe],
        plugins: &PluginSet,
    ) -> Result<(Self, usize), PipelineError> {
        let peak = |plan: Self| Ok((plan, plan.peak(frame, recipe, options, variants, plugins)?));
        match peak(Self::KeepSource) {
            Err(PipelineError::WorkingSetLimit { .. }) => peak(Self::Compact),
            chosen => chosen,
        }
    }

    /// The highest live total of all steps, the render of the base included. Every copy is developed next to the RAW and the
    /// finished copies, the base next to the RAW and all copies. The stages choose their scratch
    /// by the memory left then.
    fn peak(
        self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        variants: &[EditRecipe],
        plugins: &PluginSet,
    ) -> Result<usize, PipelineError> {
        let (width, height) = (frame.info.width, frame.info.height);
        let overflow = || dimension_overflow(width, height);
        let image = |width: usize, height: usize| {
            (width.checked_mul(height))
                .and_then(|pixels| pixels.checked_mul(3 * size_of::<f32>()))
                .ok_or_else(overflow)
        };
        let target = preview_dimensions(width, height, options.max_long_edge)?;
        let source = image(width, height)?;
        let developed = image(target.0, target.1)?;
        let finished = match self {
            Self::KeepSource => developed,
            Self::Compact => developed / 2,
        };
        let raw = size_of_val(&*frame.mosaic);

        // The noise is measured on the first demosaiced image, before there is any copy.
        let mut peak = 0;
        for recipe in variants.iter().chain([recipe]) {
            let noise = MeasuredNoise::scratch_bytes(recipe, width, height)?;
            peak = peak.max(live(&[raw, source, noise])?);
        }
        for (copies, (recipe, is_copy)) in (variants.iter().map(|variant| (variant, true)))
            .chain([(recipe, false)])
            .enumerate()
        {
            let copies = finished.checked_mul(copies).ok_or_else(overflow)?;
            let kept_source = match self {
                Self::KeepSource if is_copy => source,
                _ => 0,
            };
            let held = live(&[raw, copies, kept_source])?;
            if self == Self::Compact {
                peak = peak.max(live(&[
                    held,
                    demosaic_bytes(recipe, options, width, height)?,
                ])?);
                if is_copy {
                    // Rounding a copy, next to its result.
                    peak = peak.max(live(&[held, developed, finished])?);
                }
            }
            // The image being developed, next to what is kept.
            let developing = live(&[held, source])?;
            let available = working_set_left(developing);
            let spatial = SpatialWork::plan(
                (width, height),
                crate::optics::optics_enabled(&recipe.optics),
                target != (width, height),
                defringe::scratch_bytes(recipe, width, height, available)?,
                available,
            )?;
            let scratch = filter_scratch_bytes(recipe, width, height, available)?
                .max(spatial.bytes)
                .max(rohditor_retouch::scratch_bytes(
                    &recipe.retouch.spots,
                    target.0,
                    target.1,
                ));
            peak = peak.max(live(&[developing, scratch])?);
        }
        let copies = finished.checked_mul(variants.len()).ok_or_else(overflow)?;
        let render = LocalWork::planned_render_bytes(recipe, plugins, target, raw, copies);
        peak = peak.max(render);
        validate_working_set(peak)?;
        Ok(peak)
    }
}

/// Peak bytes of developing the RAW up to the demosaiced image, without the RAW itself.
fn demosaic_bytes(
    recipe: &EditRecipe,
    options: PreviewOptions,
    width: usize,
    height: usize,
) -> Result<usize, PipelineError> {
    // The neural demosaic returns the grain it removed as a second image, to put some back.
    let keeps_grain =
        options.render.demosaic == DemosaicAlgorithm::Neural && recipe.noise_reduction.neural < 1.0;
    let images = if keeps_grain { 2 } else { 1 };
    let mosaic = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(size_of::<f32>()));
    let highlights = highlight_scratch_bytes(recipe.raw.highlights.method, width, height)?;
    mosaic
        .and_then(|mosaic| {
            let demosaiced = mosaic.checked_mul(3 * images)?;
            mosaic.checked_add(demosaiced.max(highlights))
        })
        .ok_or_else(|| dimension_overflow(width, height))
}
