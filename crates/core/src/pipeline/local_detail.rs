//! Local noise reduction, moiré suppression and sharpening.
//!
//! These filters reach over a neighbourhood at source resolution, before optics, whereas masks
//! live in the developed frame and range masks read pixels only known after development. So the
//! blend is not done where the filters run. Instead the whole image is developed again per
//! distinct setting (detail stage, optics, defringe, reduction, color conversion), and the
//! adjustment stage blends that copy in per layer with `p = mix(p, copy, alpha)`, using the alpha
//! it computes anyway. This needs no inverse optics map, leaves range masks as they are, and an
//! edit of a mask's shape only repeats the blend.

use std::mem::size_of;
use std::time::Instant;

use rohditor_edit::{DetailSettings, EditRecipe};
use rohditor_raw::RawFrame;

use super::camera_source::{complete_camera_source, prepare_camera_source};
use super::detail::MeasuredNoise;
use super::memory::SpatialWork;
use super::prepare::{DemosaicedBase, prepare_demosaiced_preview_owned};
use super::types::PreviewOptions;
use crate::base_render::{
    LocalDetailImage, dimension_overflow, images_bytes, validate_working_set, working_set_left,
};
use crate::cpu::preview_dimensions;
use crate::{CancellationToken, CpuPipeline, PipelineError};

impl LocalDetailImage {
    /// Wraps a base developed for `recipe.with_detail_settings(settings)`.
    #[must_use]
    pub fn new(base: DemosaicedBase) -> Self {
        Self::from_parts(base.detail, base.image)
    }
}

/// Develops the base of `recipe` together with one copy per entry of `variants`, sharing one
/// demosaic and one noise measurement. The copies are made first, so the base can consume the
/// camera source in place.
pub(super) fn prepare_base(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: PreviewOptions,
    variants: &[DetailSettings],
    cancellation: &CancellationToken,
) -> Result<DemosaicedBase, PipelineError> {
    recipe.validate()?;
    let variants: Vec<EditRecipe> = variants
        .iter()
        .map(|settings| recipe.with_detail_settings(*settings))
        .collect();
    let peak = validate_peak(frame, recipe, options, &variants)?;
    let source = prepare_camera_source(pipeline, frame, recipe, options, false, cancellation)?;
    let optics = pipeline.optics_service().map(AsRef::as_ref);

    let copies_started = Instant::now();
    let measures_noise = variants
        .iter()
        .chain([recipe])
        .any(|recipe| recipe.noise_reduction.is_active());
    if measures_noise {
        // Kept in the source, so that it is measured before there is any copy.
        source.noise_profiles(cancellation)?;
    }
    let mut images = Vec::with_capacity(variants.len());
    for variant in &variants {
        let finished = images_bytes(&images);
        let captured = source
            .clone()
            .with_recipe(variant, options)?
            .capture_cpu_beside(finished, cancellation)?;
        let held = finished.saturating_add(captured.bytes_held_by(&source));
        let reconstructed = complete_camera_source(optics, captured, held, cancellation)?;
        images.push(LocalDetailImage::new(prepare_demosaiced_preview_owned(
            reconstructed,
            variant,
            cancellation,
        )?));
    }
    let local_detail = copies_started.elapsed();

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
    base.preparation_peak_bytes = base.preparation_peak_bytes.max(peak);
    base.local_detail = images;
    Ok(base)
}

/// Checks the working set before anything is allocated, and returns its peak: a photo that does
/// not fit should not fail only after the first copies.
///
/// Every copy is developed next to the RAW, the finished copies and the camera source, the base
/// next to the RAW and all copies. The stages choose their scratch by the memory left then.
fn validate_peak(
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: PreviewOptions,
    variants: &[EditRecipe],
) -> Result<usize, PipelineError> {
    let (width, height) = (frame.info.width, frame.info.height);
    let overflow = || dimension_overflow(width, height);
    let image_bytes =
        |width: usize, height: usize| width.checked_mul(height)?.checked_mul(3 * size_of::<f32>());
    let target = preview_dimensions(width, height, options.max_long_edge)?;
    let source = image_bytes(width, height).ok_or_else(overflow)?;
    let finished = image_bytes(target.0, target.1).ok_or_else(overflow)?;
    let raw = size_of_val(&*frame.mosaic);

    let mut peak = 0;
    for (copies, (recipe, keeps_source)) in variants
        .iter()
        .map(|variant| (variant, true))
        .chain([(recipe, false)])
        .enumerate()
    {
        // The image being developed, next to what is kept.
        let live = finished
            .checked_mul(copies)
            .and_then(|bytes| bytes.checked_add(source))
            .and_then(|bytes| bytes.checked_add(if keeps_source { source } else { 0 }))
            .and_then(|bytes| bytes.checked_add(raw))
            .ok_or_else(overflow)?;
        let available = working_set_left(live);
        let spatial = SpatialWork::plan(
            (width, height),
            crate::optics::optics_enabled(&recipe.optics),
            target != (width, height),
            super::defringe::scratch_bytes(recipe, width, height, available)?,
            available,
        )?;
        let scratch = super::detail::filter_scratch_bytes(recipe, width, height, available)?
            .max(spatial.bytes)
            .max(rohditor_retouch::scratch_bytes(
                &recipe.retouch.spots,
                target.0,
                target.1,
            ));
        // The noise is measured on the camera source, before there is any copy.
        let noise = MeasuredNoise::scratch_bytes(recipe, width, height)?;
        let measuring = raw.saturating_add(source).saturating_add(noise);
        peak = peak.max(live.saturating_add(scratch)).max(measuring);
    }
    validate_working_set(peak)?;
    Ok(peak)
}

#[cfg(test)]
mod tests;
