//! The Masks tool's overlay of one layer, measured on a cached preview base.
//!
//! The overlay itself is drawn by `cpu::mask_overlay`; this is the entry point that has the base,
//! so an edge-refined layer shows the same refined plane the base's renders use (and cache).

use rohditor_edit::EditRecipe;

use super::prepare::DemosaicedBase;
use crate::base_render::validate_working_set;
use crate::cpu::{MaskAlphaImage, refine_layer_peak_bytes, render_mask_overlay_from_image};
use crate::{CancellationToken, PipelineError};

/// The overlay of layer `layer_id` measured on `base`, which layers with luminance or color
/// range components or edge refinement need. Works for every layer.
///
/// The overlay has the size of the base, oriented and cropped as in a render, and shows the
/// layer at full strength. An edge-refined layer shows its refined shape: the plane a render of
/// `base` cached for it, or a new one that is cached for the next render. `Ok(None)` when the
/// recipe has no such layer.
///
/// # Errors
/// An invalid recipe or geometry, refining beyond the CPU working-set limit, an allocation
/// failure, or `cancellation`.
pub fn render_mask_overlay_from_base(
    base: &DemosaicedBase,
    recipe: &EditRecipe,
    layer_id: u32,
    cancellation: &CancellationToken,
) -> Result<Option<MaskAlphaImage>, PipelineError> {
    let refined = recipe
        .local
        .layer(layer_id)
        .is_some_and(|layer| layer.refine.is_active());
    if refined {
        let peak = refine_layer_peak_bytes(base.image.width(), base.image.height());
        validate_working_set(base.buffer_bytes().saturating_add(peak))?;
    }
    render_mask_overlay_from_image(
        &base.image,
        base.source_orientation,
        recipe,
        layer_id,
        &base.refined_masks,
        cancellation,
    )
}
