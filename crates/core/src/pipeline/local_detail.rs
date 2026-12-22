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
use super::prepare::{DemosaicedBase, prepare_demosaiced_preview_owned};
use super::types::PreviewOptions;
use crate::base_render::{LocalDetailImage, dimension_overflow, validate_working_set};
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
/// demosaic. The copies are made first, so the base can consume the camera source in place.
pub(super) fn prepare_base(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: PreviewOptions,
    variants: &[DetailSettings],
    cancellation: &CancellationToken,
) -> Result<DemosaicedBase, PipelineError> {
    let peak = validate_peak(frame, recipe, options, variants)?;
    let source = prepare_camera_source(pipeline, frame, recipe, options, false, cancellation)?;
    let optics = pipeline.optics_service().map(AsRef::as_ref);

    let copies_started = Instant::now();
    let mut images = Vec::with_capacity(variants.len());
    for &settings in variants {
        let variant = recipe.with_detail_settings(settings);
        let captured = source
            .clone()
            .with_recipe(&variant, options)?
            .capture_cpu(cancellation)?;
        let reconstructed = complete_camera_source(optics, captured, cancellation)?;
        images.push(LocalDetailImage::new(prepare_demosaiced_preview_owned(
            reconstructed,
            &variant,
            cancellation,
        )?));
    }
    let local_detail = copies_started.elapsed();

    let captured = source.capture_cpu(cancellation)?;
    let reconstructed = complete_camera_source(optics, captured, cancellation)?;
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

/// Checks the working set before anything is allocated, since the stages only see their own
/// buffers: the finished copies stay alive while the next one is developed.
///
/// At the peak, the last copy is being developed: the other copies at output size, the camera
/// source, its working copy, and either the detail scratch or the optics output. Developing the
/// base afterwards needs no more: it consumes the source in place, so it trades the source for
/// one more finished image, which `preview_dimensions` never makes larger than the source.
fn validate_peak(
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: PreviewOptions,
    variants: &[DetailSettings],
) -> Result<usize, PipelineError> {
    let (width, height) = (frame.info.width, frame.info.height);
    let overflow = || dimension_overflow(width, height);
    let image_bytes =
        |width: usize, height: usize| width.checked_mul(height)?.checked_mul(3 * size_of::<f32>());
    let (target_width, target_height) = preview_dimensions(width, height, options.max_long_edge)?;
    let source = image_bytes(width, height).ok_or_else(overflow)?;
    let finished = image_bytes(target_width, target_height).ok_or_else(overflow)?;
    debug_assert!(finished <= source, "the peak below relies on this");

    let mut scratch = source; // The optics output, at least as large as the source.
    for recipe in std::iter::once(recipe.clone())
        .chain(variants.iter().map(|s| recipe.with_detail_settings(*s)))
    {
        super::detail::validate_working_set(frame, &recipe)?;
        scratch = scratch.max(super::detail::scratch_bytes(&recipe, width, height)?);
        scratch = scratch.max(super::defringe::scratch_bytes(&recipe, width, height)?);
    }
    let raw = frame
        .mosaic
        .len()
        .checked_mul(size_of::<u16>())
        .ok_or_else(overflow)?;
    let peak = finished
        .checked_mul(variants.len().saturating_sub(1))
        .and_then(|bytes| bytes.checked_add(source.checked_mul(2)?))
        .and_then(|bytes| bytes.checked_add(scratch))
        .and_then(|bytes| bytes.checked_add(raw))
        .ok_or_else(overflow)?;
    validate_working_set(peak)?;
    Ok(peak)
}
