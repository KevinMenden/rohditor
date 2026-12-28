//! Rendering an edit from a smart preview, without the RAW.

use rohditor_edit::{EditRecipe, LocalDetail};
use rohditor_image::{DisplayRgbImage, LinearRgbImage};
use rohditor_smartpreview::{SmartPreview, SmartPreviewMetadata};

use super::{
    LocalWork, apply_retouch, dimension_overflow, output_geometry, render_output,
    validate_working_set,
};
use crate::color::resolve_camera_color;
use crate::cpu::{
    RefinedMaskCache, apply_camera_color_transform_cancellable, apply_white_balance_cancellable,
    preview_dimensions,
};
use crate::loaded_assets::{LoadedAssets, LutSet};
use crate::resample::resize_area_borrowed_cancellable;
use crate::{AreaReductionPlan, CancellationToken, OutputGeometry, OutputPolicy, PipelineError};

/// Render `recipe` from a smart preview: white balance, camera color, retouching, adjustments and
/// output conversion, with the same stages as a preview from the RAW. The cropped photo's long
/// edge is about `max_long_edge`, or its size in the smart preview if that is smaller.
///
/// The settings that ran before the smart preview was stored are taken as they are in its pixels;
/// compare [`upstream_hash`](crate::upstream_hash) to know whether they are the recipe's. Noise
/// reduction, moiré suppression and sharpening of single mask layers need the full-size image,
/// so the render leaves them out, and the plugin edits too. The LUT is applied if it is in `luts`.
///
/// # Errors
///
/// Returns [`PipelineError`] when the recipe or the camera metadata is invalid, a buffer is too
/// large, or the render is cancelled.
pub fn render_from_smart_preview(
    preview: &SmartPreview,
    recipe: &EditRecipe,
    max_long_edge: usize,
    output_policy: OutputPolicy,
    luts: &LutSet,
    cancellation: &CancellationToken,
) -> Result<DisplayRgbImage<u8>, PipelineError> {
    cancellation.checkpoint()?;
    recipe.validate()?;
    let recipe = &without_local_detail(recipe);
    let metadata = preview.metadata();
    let color = resolve_camera_color(
        &metadata.camera,
        &recipe.color.camera_profile,
        recipe.color.white_balance,
    )?;

    let mut image = reduced(preview, recipe, max_long_edge, cancellation)?;
    apply_white_balance_cancellable(&mut image, color.white_balance_gains, cancellation)?;
    apply_camera_color_transform_cancellable(
        &mut image,
        &color.camera_color_transform(),
        cancellation,
    )?;
    let stored_bytes = size_of_val(preview.image().data());
    apply_retouch(&mut image, recipe, stored_bytes, cancellation)?;

    let geometry = output_geometry(&image, metadata.source_orientation, recipe)?;
    let assets = LoadedAssets {
        luts: luts.clone(),
        ..LoadedAssets::default()
    };
    let refined_masks = RefinedMaskCache::default();
    let local = LocalWork::prepare(
        &image,
        &[],
        &refined_masks,
        recipe,
        &assets.plugins,
        cancellation,
    )?;
    let (width, height) = geometry.output_dimensions();
    let held = [stored_bytes, size_of_val(image.data()), local.bytes()];
    let peak = (width.checked_mul(height).and_then(|n| n.checked_mul(3)))
        .and_then(|output| held.iter().try_fold(output, |sum, &n| sum.checked_add(n)))
        .ok_or_else(|| dimension_overflow(width, height))?;
    validate_working_set(peak)?;
    let rendered = render_output(
        &mut image,
        geometry,
        recipe,
        &local,
        &assets,
        output_policy,
        None,
        cancellation,
    )?;
    Ok(rendered.image)
}

/// Width and height of the upright, cropped photo at the full size of its smart preview, which is
/// the largest that [`render_from_smart_preview`] returns.
///
/// # Errors
///
/// Returns [`PipelineError`] when the recipe's geometry is invalid.
pub fn smart_preview_dimensions(
    preview: &SmartPreview,
    recipe: &EditRecipe,
) -> Result<(usize, usize), PipelineError> {
    let orientation = preview.metadata().source_orientation;
    Ok(output_geometry(preview.image(), orientation, recipe)?.output_dimensions())
}

/// Width by height of the upright, cropped photo, from the metadata of its smart preview alone. It
/// is there before any pixels are read, to lay out a page of photos.
///
/// # Errors
///
/// Returns [`PipelineError`] when the recipe's geometry is invalid.
pub fn smart_preview_aspect_ratio(
    metadata: &SmartPreviewMetadata,
    recipe: &EditRecipe,
) -> Result<f64, PipelineError> {
    let full = (metadata.source_width, metadata.source_height);
    let geometry = OutputGeometry::adjusted(full, metadata.source_orientation, &recipe.geometry)?;
    let (width, height) = geometry.output_dimensions();
    Ok(width as f64 / height as f64)
}

fn without_local_detail(recipe: &EditRecipe) -> EditRecipe {
    let mut recipe = recipe.clone();
    for layer in &mut recipe.local.layers {
        layer.settings.detail = LocalDetail::default();
    }
    recipe
}

/// The stored pixels, reduced so that the crop is about `max_long_edge` long.
fn reduced(
    preview: &SmartPreview,
    recipe: &EditRecipe,
    max_long_edge: usize,
    cancellation: &CancellationToken,
) -> Result<LinearRgbImage<f32>, PipelineError> {
    let image = preview.image();
    let size = (image.width(), image.height());
    let geometry = output_geometry(image, preview.metadata().source_orientation, recipe)?;
    let target = preview_dimensions(
        size.0,
        size.1,
        developed_long_edge(size, geometry, max_long_edge),
    )?;
    if target == size {
        return Ok(image.clone());
    }
    let plan = AreaReductionPlan::new(size.0, size.1, target.0, target.1)?;
    resize_area_borrowed_cancellable(image, &plan, cancellation)
}

/// The long edge of the whole developed frame at which its crop is `max_long_edge` long, so that
/// a tight crop does not become a tiny picture.
pub(crate) fn developed_long_edge(
    (width, height): (usize, usize),
    geometry: OutputGeometry,
    max_long_edge: usize,
) -> usize {
    let (output_width, output_height) = geometry.output_dimensions();
    let (developed, output) = (width.max(height), output_width.max(output_height));
    if output <= max_long_edge {
        return developed;
    }
    let scale = max_long_edge as f64 / output as f64;
    ((developed as f64 * scale) as usize).max(2)
}
