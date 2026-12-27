//! Local noise reduction, moiré suppression and sharpening.
//!
//! These filters reach over a neighbourhood at source resolution, before optics, whereas masks
//! live in the developed frame and range masks read pixels only known after development. So the
//! blend is not done where the filters run. Instead the whole image is developed again per
//! distinct setting (detail stage, optics, defringe, reduction, color conversion), and the
//! adjustment stage blends that copy in per layer with `p = mix(p, copy, alpha)`, using the alpha
//! it computes anyway. This needs no inverse optics map, leaves range masks as they are, and an
//! edit of a mask's shape only repeats the blend.

use std::sync::Arc;
use std::time::Instant;

use rayon::prelude::*;
use rohditor_edit::{DetailSettings, EditRecipe};
use rohditor_raw::RawFrame;

use super::camera_source::{complete_camera_source, prepare_camera_source};
use super::memory::LocalWorkHeld;
use super::prepare::{DemosaicedBase, prepare_demosaiced_preview_owned};
use super::types::PreviewOptions;
use crate::base_render::{
    LocalDetailImage, images_bytes, local_detail_variant_index, local_detail_variants,
};
use crate::cpu::{LocalStage, RefineSource, RowAlphas};
use crate::{CancellationToken, CpuPipeline, PipelineError};

mod plan;
use plan::{CopyPlan, blend_held_bytes};

impl LocalDetailImage {
    /// Wraps a base developed for `recipe.with_detail_settings(settings)`.
    #[must_use]
    pub fn new(base: DemosaicedBase) -> Self {
        Self::from_parts(base.detail, base.image)
    }
}

/// Develops the base of `recipe` together with one copy per entry of `variants`, within the
/// working-set limit (see [`CopyPlan`]).
pub(super) fn prepare_base(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: PreviewOptions,
    variants: &[DetailSettings],
    local_work: LocalWorkHeld,
    cancellation: &CancellationToken,
) -> Result<DemosaicedBase, PipelineError> {
    recipe.validate()?;
    let variants = variant_recipes(recipe, variants);
    let (plan, peak) = CopyPlan::choose(
        frame,
        recipe,
        options,
        &variants,
        &pipeline.assets.plugins,
        local_work,
    )?;
    let mut base = if plan == CopyPlan::BlendInPlace {
        develop_blend_in_place(pipeline, frame, recipe, options, &variants, cancellation)?
    } else {
        develop(
            pipeline,
            frame,
            recipe,
            options,
            &variants,
            plan,
            cancellation,
        )?
    };
    base.preparation_peak_bytes = base.preparation_peak_bytes.max(peak);
    Ok(base)
}

/// The highest live total of developing `frame` for an export and running its adjustments, known
/// before anything is allocated. The output step is not in it.
pub(super) fn planned_export_peak(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: PreviewOptions,
) -> Result<usize, PipelineError> {
    let plugins = &pipeline.assets.plugins;
    let variants = variant_recipes(recipe, &local_detail_variants(recipe));
    if variants.is_empty() {
        return CopyPlan::peak_without_copies(frame, recipe, options, plugins);
    }
    let held = LocalWorkHeld::UntilAdjusted;
    CopyPlan::choose(frame, recipe, options, &variants, plugins, held).map(|(_, peak)| peak)
}

/// The recipe every copy of `variants` is developed with.
fn variant_recipes(recipe: &EditRecipe, variants: &[DetailSettings]) -> Vec<EditRecipe> {
    variants
        .iter()
        .map(|settings| recipe.with_detail_settings(*settings))
        .collect()
}

/// Develops the copies, then the base, which can so consume the camera source in place. They
/// share one noise measurement.
fn develop(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: PreviewOptions,
    variants: &[EditRecipe],
    plan: CopyPlan,
    cancellation: &CancellationToken,
) -> Result<DemosaicedBase, PipelineError> {
    let demosaic = || prepare_camera_source(pipeline, frame, recipe, options, false, cancellation);
    let optics = pipeline.optics_service().map(AsRef::as_ref);

    let started = Instant::now();
    let source = demosaic()?;
    let copies_started = match plan {
        CopyPlan::KeepSource => Instant::now(),
        // The first copy uses this image up, so making it is work for the copies.
        CopyPlan::Compact | CopyPlan::BlendInPlace => started,
    };
    let measures_noise = variants
        .iter()
        .chain([recipe])
        .any(|recipe| recipe.noise_reduction.is_active());
    if measures_noise {
        // Kept in the source, so that it is measured before there is any copy.
        source.noise_profiles(cancellation)?;
    }
    let noise = source.noise_slot();
    let demosaic_again = || demosaic().map(|source| source.with_noise(Arc::clone(&noise)));

    let mut kept = Some(source);
    let mut images = Vec::with_capacity(variants.len());
    for variant in variants {
        let source = kept.take().map_or_else(demosaic_again, Ok)?;
        if plan == CopyPlan::KeepSource {
            kept = Some(source.clone());
        }
        let finished = images_bytes(&images);
        let captured = source
            .with_recipe(variant, options)?
            .capture_cpu_beside(finished, cancellation)?;
        let source_bytes = kept
            .as_ref()
            .map_or(0, |source| captured.bytes_held_by(source));
        let held = finished.saturating_add(source_bytes);
        let reconstructed = complete_camera_source(optics, captured, held, cancellation)?;
        let image = LocalDetailImage::new(prepare_demosaiced_preview_owned(
            reconstructed,
            variant,
            cancellation,
        )?);
        images.push(match plan {
            CopyPlan::KeepSource => image,
            CopyPlan::Compact => image.into_f16()?,
            CopyPlan::BlendInPlace => unreachable!("handled by develop_blend_in_place"),
        });
    }
    let local_detail = copies_started.elapsed();

    let source = kept.take().map_or_else(demosaic_again, Ok)?;
    let finished = images_bytes(&images);
    let captured = source.capture_cpu_beside(finished, cancellation)?;
    let reconstructed = complete_camera_source(optics, captured, finished, cancellation)?;
    let preparation = reconstructed.timings;
    let mut base = prepare_demosaiced_preview_owned(reconstructed, recipe, cancellation)?;
    let color_conversion = base.timings.color_conversion;
    let retouch = base.timings.retouch;
    base.timings = preparation;
    base.timings.color_conversion = color_conversion;
    base.timings.retouch = retouch;
    base.timings.local_detail = local_detail;
    base.timings.total += color_conversion + retouch + local_detail;
    base.local_detail = images;
    Ok(base)
}

/// Develops the base first, refines any mask edges against the unmodified base, then develops
/// each local detail variant one at a time and blends it into the base before dropping it.
fn develop_blend_in_place(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: PreviewOptions,
    variants: &[EditRecipe],
    cancellation: &CancellationToken,
) -> Result<DemosaicedBase, PipelineError> {
    let demosaic = || prepare_camera_source(pipeline, frame, recipe, options, false, cancellation);
    let optics = pipeline.optics_service().map(AsRef::as_ref);

    let source = demosaic()?;
    let measures_noise = variants
        .iter()
        .chain([recipe])
        .any(|recipe| recipe.noise_reduction.is_active());
    if measures_noise {
        source.noise_profiles(cancellation)?;
    }
    let noise = source.noise_slot();
    let demosaic_again = || demosaic().map(|source| source.with_noise(Arc::clone(&noise)));

    let captured = source.capture_cpu_beside(0, cancellation)?;
    let reconstructed = complete_camera_source(optics, captured, 0, cancellation)?;
    let preparation = reconstructed.timings;
    let mut base = prepare_demosaiced_preview_owned(reconstructed, recipe, cancellation)?;
    let color_conversion = base.timings.color_conversion;
    let retouch = base.timings.retouch;
    base.timings = preparation;
    base.timings.color_conversion = color_conversion;
    base.timings.retouch = retouch;
    base.timings.total += color_conversion + retouch;

    let copies_started = Instant::now();
    let (width, height) = (base.image.width(), base.image.height());
    let refine = RefineSource::new(&base.image, recipe, &base.refined_masks, cancellation);
    let stage = LocalStage::prepare(recipe, width, height, &|_| None, Some(&refine))?
        .expect("variants is non-empty so recipe has active layers");
    refine.finish();

    let layer_variants: Vec<(usize, usize)> = recipe
        .local
        .layers
        .iter()
        .filter(|layer| layer.is_active())
        .enumerate()
        .filter_map(|(layer_index, layer)| {
            local_detail_variant_index(recipe, layer).map(|var_index| (layer_index, var_index))
        })
        .collect();

    // Pass 0: weight the unmodified base pixels by their surviving share.
    let stride = base.image.row_stride();
    let width_samples = width * 3;
    let variant_count = variants.len();
    base.image
        .data_mut()
        .par_chunks_mut(stride)
        .enumerate()
        .try_for_each_init(
            || (RowAlphas::default(), vec![0.0_f32; variant_count]),
            |(alphas, weights), (y, row)| -> Result<(), PipelineError> {
                cancellation.checkpoint()?;
                stage.evaluate_row(y, &[], |_| {}, alphas);
                for (x, pixel) in row[..width_samples]
                    .as_chunks_mut::<3>()
                    .0
                    .iter_mut()
                    .enumerate()
                {
                    let w_base = blend_weights(&stage, alphas, x, &layer_variants, weights);
                    if w_base == 0.0 {
                        *pixel = [0.0; 3];
                    } else if w_base != 1.0 {
                        for value in pixel.iter_mut() {
                            *value *= w_base;
                        }
                    }
                }
                Ok(())
            },
        )?;

    // Passes 1..=N: develop one variant at a time and accumulate its weighted contribution.
    let held = blend_held_bytes(size_of_val(base.image.data()), &stage);
    for (var_index, variant) in variants.iter().enumerate() {
        let source = demosaic_again()?;
        let captured = source
            .with_recipe(variant, options)?
            .capture_cpu_beside(held, cancellation)?;
        let reconstructed = complete_camera_source(optics, captured, held, cancellation)?;
        let copy = prepare_demosaiced_preview_owned(reconstructed, variant, cancellation)?;
        let copy_stride = copy.image.row_stride();
        base.image
            .data_mut()
            .par_chunks_mut(stride)
            .zip(copy.image.data().par_chunks(copy_stride))
            .enumerate()
            .try_for_each_init(
                || (RowAlphas::default(), vec![0.0_f32; variant_count]),
                |(alphas, weights), (y, (row, copy_row))| -> Result<(), PipelineError> {
                    cancellation.checkpoint()?;
                    stage.evaluate_row(y, &[], |_| {}, alphas);
                    let pixels = row[..width_samples].as_chunks_mut::<3>().0.iter_mut();
                    let copy_pixels = copy_row[..width_samples].as_chunks::<3>().0.iter();
                    for (x, (pixel, copy_pixel)) in pixels.zip(copy_pixels).enumerate() {
                        let _ = blend_weights(&stage, alphas, x, &layer_variants, weights);
                        let weight = weights[var_index];
                        if weight > 0.0 && copy_pixel.iter().all(|value| value.is_finite()) {
                            for (value, &copy_value) in pixel.iter_mut().zip(copy_pixel) {
                                *value += weight * copy_value;
                            }
                        }
                    }
                    Ok(())
                },
            )?;
        drop(copy);
    }

    let local_detail = copies_started.elapsed();
    base.timings.local_detail = local_detail;
    base.timings.total += local_detail;
    base.local_detail = Vec::new();
    Ok(base)
}

/// Computes the effective linear blend weights of the base (returned) and each local detail
/// variant (`variant_weights`) at column `x`, matching sequential `p += a * (copy - p)` order.
#[inline]
fn blend_weights(
    stage: &LocalStage,
    alphas: &RowAlphas,
    x: usize,
    layer_variants: &[(usize, usize)],
    variant_weights: &mut [f32],
) -> f32 {
    let mut w_base = 1.0_f32;
    variant_weights.fill(0.0);
    for &(layer_index, var_index) in layer_variants {
        let alpha = stage.alpha_at(alphas, layer_index, x);
        if alpha.is_nan() || alpha <= 0.0 {
            continue;
        }
        if alpha >= 1.0 {
            w_base = 0.0;
            variant_weights.fill(0.0);
            variant_weights[var_index] = 1.0;
        } else {
            let keep = 1.0 - alpha;
            w_base *= keep;
            for weight in variant_weights.iter_mut() {
                *weight *= keep;
            }
            variant_weights[var_index] += alpha;
        }
    }
    w_base
}

#[cfg(test)]
mod tests;
