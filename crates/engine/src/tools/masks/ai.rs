//! Recipe edits for AI masks: a layer made from a segmentation model's raster, and a
//! re-detection that swaps the raster of an existing one.
//!
//! These are plain recipe transforms like the rest of the Masks tool. Nothing here runs a model;
//! `OpenDocument` calls them when a result arrives, so one result is one undo step.

use rohditor_edit::{AiMaskKind, EditRecipe, MAX_MASK_LAYERS, MaskShape, RasterMask};

use super::MaskLimit;
use super::edit::{Placement, add_component, raster_count, set_raster, shape_mut};

/// Whether a new AI mask layer still fits in `recipe`, so a request can be refused before a model
/// runs for a mask that could not be added. Re-detecting an existing mask needs no room.
///
/// # Errors
/// The limit that would stop [`add_ai_mask`].
pub fn ai_mask_room(recipe: &EditRecipe) -> Result<(), MaskLimit> {
    if recipe.local.layers.len() >= MAX_MASK_LAYERS {
        Err(MaskLimit::Layers)
    } else if raster_count(recipe) >= rohditor_edit::MAX_RASTER_MASKS {
        Err(MaskLimit::RasterMasks)
    } else {
        Ok(())
    }
}

/// `raster` as a new layer named after its kind (or "Raster mask" without one), with neutral
/// sliders and edge refinement off. Returns the recipe and the id of the new layer.
///
/// # Errors
/// [`MaskLimit::Layers`] or [`MaskLimit::RasterMasks`]; the recipe is not changed then.
pub fn add_ai_mask(
    recipe: &EditRecipe,
    raster: RasterMask,
) -> Result<(EditRecipe, u32), MaskLimit> {
    let name = raster.source.map_or("Raster mask", AiMaskKind::label);
    let (mut next, placement) = add_component(recipe, None, MaskShape::Raster(raster))?;
    if let Some(layer) = next.local.layer_mut(placement.layer) {
        name.clone_into(&mut layer.name);
    }
    Ok((next, placement.layer))
}

/// Swaps the raster of component `component` of layer `layer` for `raster`, keeping everything
/// else of the layer: its name, sliders, edge refinement and other components. `None` when that
/// component is gone or no longer a raster, which means the user changed it meanwhile.
#[must_use]
pub fn replace_ai_mask(
    recipe: &EditRecipe,
    layer: u32,
    component: usize,
    raster: RasterMask,
) -> Option<EditRecipe> {
    let at = Placement { layer, component };
    let mut next = recipe.clone();
    set_raster(shape_mut(&mut next, at)?, raster)?;
    Some(next)
}

#[cfg(test)]
mod tests {
    use rohditor_edit::{LinearGradient, MAX_RASTER_MASKS, MaskPoint};

    use super::*;

    /// 3x2 with distinct values.
    fn raster(kind: AiMaskKind) -> RasterMask {
        RasterMask::new(3, 2, vec![0, 50, 100, 150, 200, 255])
            .expect("fixture")
            .with_source(kind)
    }

    fn gradient() -> MaskShape {
        MaskShape::Linear(LinearGradient {
            start: MaskPoint { x: 0.1, y: 0.1 },
            end: MaskPoint { x: 0.9, y: 0.9 },
        })
    }

    #[test]
    fn a_new_layer_is_named_by_its_kind_valid_and_unrefined() {
        let (recipe, id) =
            add_ai_mask(&EditRecipe::default(), raster(AiMaskKind::Sky)).expect("room");
        let layer = recipe.local.layer(id).expect("the new layer");
        assert_eq!(layer.name, "Sky");
        assert!(layer.enabled);
        assert!(!layer.refine.is_active(), "Refine edges starts off");
        assert_eq!(layer.components.len(), 1);
        assert!(
            matches!(&layer.components[0].shape, MaskShape::Raster(r) if r.source == Some(AiMaskKind::Sky))
        );
        assert!(recipe.validate().is_ok());

        // A second one joins as its own layer, numbered past the first.
        let (two, second) = add_ai_mask(&recipe, raster(AiMaskKind::Subject)).expect("room");
        assert_ne!(second, id);
        assert_eq!(two.local.layer(second).expect("layer").name, "Subject");
        assert!(two.validate().is_ok());
    }

    #[test]
    fn the_ninth_raster_and_the_thirty_third_layer_are_refused_without_changing_the_recipe() {
        let mut recipe = EditRecipe::default();
        for _ in 0..MAX_RASTER_MASKS {
            recipe = add_ai_mask(&recipe, raster(AiMaskKind::Subject))
                .expect("room")
                .0;
        }
        assert_eq!(ai_mask_room(&recipe), Err(MaskLimit::RasterMasks));
        let before = recipe.clone();
        assert_eq!(
            add_ai_mask(&recipe, raster(AiMaskKind::Sky)).err(),
            Some(MaskLimit::RasterMasks)
        );
        assert_eq!(recipe, before);
        assert!(recipe.validate().is_ok());

        // Layers full of gradients leave no room for another layer, whatever its kind.
        let mut crowded = EditRecipe::default();
        for _ in 0..MAX_MASK_LAYERS {
            crowded = add_component(&crowded, None, gradient()).expect("room").0;
        }
        assert_eq!(ai_mask_room(&crowded), Err(MaskLimit::Layers));
        assert_eq!(
            add_ai_mask(&crowded, raster(AiMaskKind::Sky)).err(),
            Some(MaskLimit::Layers)
        );
    }

    #[test]
    fn replacing_a_raster_keeps_the_sliders_and_refinement_of_the_layer() {
        let (mut recipe, id) =
            add_ai_mask(&EditRecipe::default(), raster(AiMaskKind::Subject)).expect("room");
        let layer = recipe.local.layer_mut(id).expect("layer");
        layer.settings.exposure_ev = 0.7;
        layer.refine.strength = 0.5;
        layer.opacity = 0.4;
        "My subject".clone_into(&mut layer.name);
        layer.components[0].invert = true;

        let fresh = RasterMask::new(2, 1, vec![9, 10])
            .expect("fixture")
            .with_source(AiMaskKind::Subject);
        let next = replace_ai_mask(&recipe, id, 0, fresh.clone()).expect("replaced");
        let layer = next.local.layer(id).expect("layer");
        assert!(matches!(&layer.components[0].shape, MaskShape::Raster(r) if *r == fresh));
        assert_eq!(layer.name, "My subject");
        assert_eq!(layer.settings.exposure_ev, 0.7);
        assert_eq!(layer.refine.strength, 0.5);
        assert_eq!(layer.opacity, 0.4);
        assert!(layer.components[0].invert);
        assert!(next.validate().is_ok());
    }

    #[test]
    fn replacing_something_that_is_gone_or_not_a_raster_does_nothing() {
        let (recipe, id) =
            add_ai_mask(&EditRecipe::default(), raster(AiMaskKind::Sky)).expect("room");
        assert!(replace_ai_mask(&recipe, id + 1, 0, raster(AiMaskKind::Sky)).is_none());
        assert!(replace_ai_mask(&recipe, id, 1, raster(AiMaskKind::Sky)).is_none());
        let (recipe, at) = add_component(&recipe, Some(id), gradient()).expect("room");
        assert!(replace_ai_mask(&recipe, id, at.component, raster(AiMaskKind::Sky)).is_none());
    }
}
