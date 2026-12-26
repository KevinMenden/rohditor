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

use rohditor_edit::{DetailSettings, EditRecipe};
use rohditor_raw::RawFrame;

use super::camera_source::{complete_camera_source, prepare_camera_source};
use super::memory::LocalWorkHeld;
use super::prepare::{DemosaicedBase, prepare_demosaiced_preview_owned};
use super::types::PreviewOptions;
use crate::base_render::{LocalDetailImage, images_bytes};
use crate::{CancellationToken, CpuPipeline, PipelineError};

mod plan;
use plan::CopyPlan;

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
    let variants: Vec<EditRecipe> = variants
        .iter()
        .map(|settings| recipe.with_detail_settings(*settings))
        .collect();
    let (plan, peak) = CopyPlan::choose(
        frame,
        recipe,
        options,
        &variants,
        &pipeline.assets.plugins,
        local_work,
    )?;
    let mut base = develop(
        pipeline,
        frame,
        recipe,
        options,
        &variants,
        plan,
        cancellation,
    )?;
    base.preparation_peak_bytes = base.preparation_peak_bytes.max(peak);
    Ok(base)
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
        CopyPlan::Compact => started,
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

#[cfg(test)]
mod tests;
