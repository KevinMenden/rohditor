//! How the copies of a photo are made and kept, so that the working set stays within its limit.

use std::mem::size_of;

use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;

use crate::PipelineError;
use crate::base_render::{LocalWork, dimension_overflow, validate_working_set, working_set_left};
use crate::cpu::{LocalStage, preview_dimensions, refine_peak_bytes};
use crate::pipeline::detail::{MeasuredNoise, filter_scratch_bytes};
use crate::pipeline::memory::{LocalWorkHeld, SpatialWork, highlight_scratch_bytes, live};
use crate::pipeline::{PreviewOptions, defringe};
use crate::plugin_stage::PluginSet;

/// Room for the parts of a render that its plan leaves out: the prepared masks, their tone tables
/// and the rows of every thread.
pub(super) const SMALL_PARTS_BYTES: usize = 16 * 1_024 * 1_024;

/// What is held while a copy or the base is developed. Every one of them starts from the same
/// demosaiced image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CopyPlan {
    /// Keeps the demosaiced image until the base takes it, and the finished copies as developed.
    KeepSource,
    /// Demosaics again for every copy and the base, and keeps the finished copies as 16-bit
    /// floats: slower and with rounded copies, for photos that do not fit otherwise.
    Compact,
    /// Develops the base first, refines any mask edges against it, and blends each copy into the
    /// base one at a time before dropping it. Only for exports without range masks.
    BlendInPlace,
}

fn has_range_masks(recipe: &EditRecipe) -> bool {
    recipe
        .local
        .layers
        .iter()
        .filter(|layer| layer.is_active())
        .any(|layer| {
            layer.components.iter().any(|component| {
                matches!(
                    component.shape,
                    rohditor_edit::MaskShape::Luminance(_) | rohditor_edit::MaskShape::Color(_)
                )
            })
        })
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
        local_work: LocalWorkHeld,
    ) -> Result<(Self, usize), PipelineError> {
        let (width, height) =
            preview_dimensions(frame.info.width, frame.info.height, options.max_long_edge)?;
        let output = match local_work {
            LocalWorkHeld::UntilAdjusted => 0,
            // Eight bits per channel, the only output that is made next to the mask layers' work.
            LocalWorkHeld::ThroughOutput => width.saturating_mul(height).saturating_mul(3),
        };
        let release_after_per_pixel = local_work == LocalWorkHeld::UntilAdjusted;
        let can_blend_in_place = release_after_per_pixel && !has_range_masks(recipe);
        let peak = |plan: Self, room| {
            let peak = plan.peak(
                frame,
                recipe,
                options,
                variants,
                plugins,
                room,
                release_after_per_pixel,
            )?;
            Ok((plan, peak))
        };
        // The room is an upper bound: a crop makes the output smaller. So a photo that only fits
        // without it still gets its try, and the render checks the exact sizes.
        let room = output.saturating_add(SMALL_PARTS_BYTES);
        let mut tries = vec![(Self::KeepSource, room), (Self::Compact, room)];
        if can_blend_in_place {
            tries.push((Self::BlendInPlace, room));
        }
        tries.push((Self::KeepSource, 0));
        tries.push((Self::Compact, 0));
        if can_blend_in_place {
            tries.push((Self::BlendInPlace, 0));
        }
        let last = tries.pop().expect("at least one plan");
        for (plan, room) in tries {
            match peak(plan, room) {
                Err(PipelineError::WorkingSetLimit { .. }) => {}
                chosen => return chosen,
            }
        }
        peak(last.0, last.1)
    }

    /// The highest live total of developing a photo without copies and running its adjustments, for
    /// an export.
    pub(super) fn peak_without_copies(
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        plugins: &PluginSet,
    ) -> Result<usize, PipelineError> {
        // The one plan that counts the demosaic itself. The others count a kept source for it.
        Self::Compact.peak(
            frame,
            recipe,
            options,
            &[],
            plugins,
            SMALL_PARTS_BYTES,
            true,
        )
    }

    /// The highest live total of all steps, including the render of the base and `render_room` next
    /// to it. Every copy is developed next to the RAW and the finished copies, the base next to the
    /// RAW and all copies. The stages choose their scratch by the memory left then.
    #[allow(clippy::too_many_arguments)]
    fn peak(
        self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        variants: &[EditRecipe],
        plugins: &PluginSet,
        render_room: usize,
        release_after_per_pixel: bool,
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
        let raw = size_of_val(&*frame.mosaic);

        // The noise is measured on the first demosaiced image, before there is any copy.
        let mut peak = 0;
        for recipe in variants.iter().chain([recipe]) {
            let noise = MeasuredNoise::scratch_bytes(recipe, width, height)?;
            peak = peak.max(live(&[raw, source, noise])?);
        }

        if self == Self::BlendInPlace {
            // Base is developed first with no copies held.
            peak = peak.max(live(&[
                raw,
                demosaic_bytes(recipe, options, width, height)?,
            ])?);
            let developing_base = live(&[raw, source])?;
            let available = working_set_left(developing_base);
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
            peak = peak.max(live(&[developing_base, scratch])?);

            // Edge refinement runs on the unmodified base before any copy is blended in.
            let refine_peak = refine_peak_bytes(recipe, target.0, target.1);
            peak = peak.max(live(&[raw, developed, refine_peak])?);

            // Each copy is developed one at a time next to the RAW, the base, and refined masks.
            let plane = target
                .0
                .checked_mul(target.1)
                .and_then(|pixels| pixels.checked_mul(size_of::<f32>()))
                .ok_or_else(overflow)?;
            let refined_count = recipe
                .local
                .layers
                .iter()
                .filter(|layer| layer.is_active() && layer.refine.is_active())
                .count();
            let refined_bytes = plane.checked_mul(refined_count).ok_or_else(overflow)?;
            let held = live(&[raw, planned_blend_held_bytes(developed, refined_bytes)?])?;
            for variant in variants {
                peak = peak.max(live(&[
                    held,
                    demosaic_bytes(variant, options, width, height)?,
                ])?);
                let developing = live(&[held, source])?;
                let available = working_set_left(developing);
                let spatial = SpatialWork::plan(
                    (width, height),
                    crate::optics::optics_enabled(&variant.optics),
                    target != (width, height),
                    defringe::scratch_bytes(variant, width, height, available)?,
                    available,
                )?;
                let scratch = filter_scratch_bytes(variant, width, height, available)?
                    .max(spatial.bytes)
                    .max(rohditor_retouch::scratch_bytes(
                        &variant.retouch.spots,
                        target.0,
                        target.1,
                    ));
                peak = peak.max(live(&[developing, scratch])?);
            }
            let render = LocalWork::planned_render_bytes(
                recipe,
                plugins,
                target,
                raw,
                0,
                release_after_per_pixel,
            );
            peak = peak.max(render.saturating_add(render_room));
            validate_working_set(peak)?;
            return Ok(peak);
        }

        let finished = match self {
            Self::KeepSource => developed,
            Self::Compact => developed / 2,
            Self::BlendInPlace => unreachable!("handled above"),
        };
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
        let render = LocalWork::planned_render_bytes(
            recipe,
            plugins,
            target,
            raw,
            copies,
            release_after_per_pixel,
        );
        peak = peak.max(render.saturating_add(render_room));
        validate_working_set(peak)?;
        Ok(peak)
    }
}

/// What [`CopyPlan::BlendInPlace`] plans to hold next to the RAW while it develops a copy: the
/// base image and the refined mask planes, with room for the stage's small parts.
pub(super) fn planned_blend_held_bytes(
    image_bytes: usize,
    refined_bytes: usize,
) -> Result<usize, PipelineError> {
    live(&[image_bytes, refined_bytes, SMALL_PARTS_BYTES])
}

/// What [`CopyPlan::BlendInPlace`] does hold there, once `stage` is prepared. The planes of
/// presence offsets are left out: they are only allocated when the adjustments run.
pub(super) fn blend_held_bytes(image_bytes: usize, stage: &LocalStage) -> usize {
    image_bytes.saturating_add(stage.bytes().saturating_sub(stage.presence_offsets_bytes()))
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
