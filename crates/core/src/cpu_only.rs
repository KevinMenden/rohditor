//! Stages without a GPU implementation.
//!
//! This is the one list GPU executors and frontends consult. A recipe that
//! needs a CPU-only stage is routed to the CPU pipeline *by choice*: it is not
//! a GPU failure, so it must never tear down the GPU or switch it off for the
//! rest of the session. Add a stage here when it lands on the CPU first, and
//! remove it when its GPU port does.

use rohditor_edit::{EditRecipe, LutLook};
use rohditor_mask::reads_coverage_plane;

/// Most brush and raster mask components the GPU color pass takes. Each is a coverage plane as large as the
/// fit preview (17 MiB reserved at the default size, with its upload staging), so many more
/// could exhaust the GPU budget, which ends GPU rendering for the session. They render on the
/// CPU instead.
const GPU_MAX_PLANE_COMPONENTS: usize = 16;

/// Why `recipe` has to run on the CPU, or `None` if every stage has a GPU path.
/// A stage that lands on the CPU first is listed here until its port.
#[must_use]
pub fn cpu_only_stage_reason(recipe: &EditRecipe) -> Option<&'static str> {
    // A **Plugin** runs as Wasm on the CPU, whether or not it is installed here: the GPU never
    // gets to render a recipe with a switched-on plugin edit, so it cannot drop one silently.
    if recipe.plugins.iter().any(|edit| edit.enabled) {
        return Some("plugin adjustments are not available on the GPU");
    }
    // Like a plugin, whether or not the LUT is installed.
    if recipe.lut.as_ref().is_some_and(LutLook::is_active) {
        return Some("LUTs are not available on the GPU");
    }
    if !crate::local_detail_variants(recipe).is_empty() {
        return Some("local noise reduction, moiré and sharpening are not available on the GPU");
    }
    if recipe
        .local
        .layers
        .iter()
        .any(|layer| layer.is_active() && layer.refine.is_active())
    {
        return Some("edge refinement of masks is not available on the GPU");
    }
    if recipe.presence.is_active() || recipe.local.has_presence() {
        return Some("texture, clarity and dehaze are not available on the GPU");
    }
    let planes = recipe
        .local
        .layers
        .iter()
        .filter(|layer| layer.is_active())
        .flat_map(|layer| &layer.components)
        .filter(|component| reads_coverage_plane(&component.shape))
        .count();
    (planes > GPU_MAX_PLANE_COMPONENTS)
        .then_some("more than 16 brush and raster mask components are not available on the GPU")
}

#[cfg(test)]
mod tests {
    use rohditor_edit::{
        BrushMask, LocalSettings, MaskComponent, MaskLayer, MaskMode, MaskPoint, MaskShape,
        PluginEdit, RasterMask, RetouchMode, RetouchSpot,
    };

    use super::*;

    #[test]
    fn global_stages_all_have_a_gpu_path() {
        let mut recipe = EditRecipe::default();
        recipe.false_color.steps = 1;
        recipe.noise_reduction.chroma = 0.3;
        recipe.defringe.green_amount = 0.2;
        recipe.retouch.spots.push(RetouchSpot {
            mode: RetouchMode::Heal,
            points: vec![MaskPoint { x: 0.3, y: 0.6 }],
            radius: 0.02,
            feather: 0.5,
            opacity: 1.0,
            source_offset: MaskPoint { x: 0.1, y: 0.0 },
        });
        assert_eq!(cpu_only_stage_reason(&recipe), None);
    }

    #[test]
    fn local_detail_runs_on_the_cpu_only_when_it_changes_something() {
        let mut recipe = recipe_with_brushes(1);
        recipe.local.layers[0].settings.detail.luminance_noise = 0.5;
        assert!(cpu_only_stage_reason(&recipe).is_some());
        // Taking away noise reduction the global settings don't have is no work at all.
        recipe.local.layers[0].settings.detail.luminance_noise = -0.5;
        assert_eq!(cpu_only_stage_reason(&recipe), None);
    }

    #[test]
    fn plugin_edits_run_on_the_cpu_only_while_switched_on() {
        let mut recipe = EditRecipe::default();
        recipe.plugins.push(PluginEdit {
            instance_id: "mix".to_owned(),
            plugin_id: "acme.mixer".to_owned(),
            contribution: "mixer".to_owned(),
            plugin_version: "1.0.0".to_owned(),
            enabled: true,
            params: Default::default(),
        });
        assert!(cpu_only_stage_reason(&recipe).is_some_and(|r| r.contains("plugin")));
        recipe.plugins[0].enabled = false;
        assert_eq!(cpu_only_stage_reason(&recipe), None);
    }

    #[test]
    fn a_lut_runs_on_the_cpu_only_while_its_amount_is_above_zero() {
        let mut recipe = EditRecipe {
            lut: Some(LutLook {
                name: "Film".to_owned(),
                content_hash: "0".repeat(64),
                amount: 0.5,
            }),
            ..EditRecipe::default()
        };
        assert!(cpu_only_stage_reason(&recipe).is_some_and(|r| r.contains("LUT")));
        recipe.lut.as_mut().expect("set above").amount = 0.0;
        assert_eq!(cpu_only_stage_reason(&recipe), None);
    }

    #[test]
    fn presence_runs_on_the_cpu_only_when_a_slider_is_set() {
        let mut recipe = EditRecipe::default();
        assert_eq!(cpu_only_stage_reason(&recipe), None);
        recipe.presence.dehaze = -0.2;
        assert!(cpu_only_stage_reason(&recipe).is_some());
    }

    #[test]
    fn local_presence_runs_on_the_cpu_only_for_an_active_layer() {
        let mut recipe = recipe_with_brushes(1);
        recipe.local.layers[0].settings.presence.clarity = 0.4;
        assert!(cpu_only_stage_reason(&recipe).is_some_and(|r| r.contains("clarity")));
        recipe.local.layers[0].enabled = false;
        assert_eq!(cpu_only_stage_reason(&recipe), None);
    }

    #[test]
    fn edge_refinement_runs_on_the_cpu_only_for_an_active_layer() {
        let mut recipe = recipe_with_brushes(1);
        assert_eq!(cpu_only_stage_reason(&recipe), None);
        recipe.local.layers[0].refine.strength = 0.7;
        assert!(cpu_only_stage_reason(&recipe).is_some_and(|r| r.contains("edge refinement")));
        // A layer that is switched off does no work.
        recipe.local.layers[0].enabled = false;
        assert_eq!(cpu_only_stage_reason(&recipe), None);
    }

    fn recipe_with_brushes(count: usize) -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.local.layers.push(MaskLayer {
            refine: Default::default(),
            id: 0,
            name: "Painted".to_owned(),
            enabled: true,
            opacity: 1.0,
            components: vec![
                MaskComponent {
                    mode: MaskMode::Add,
                    invert: false,
                    shape: MaskShape::Brush(BrushMask::default()),
                };
                count
            ],
            settings: LocalSettings {
                exposure_ev: 0.5,
                ..LocalSettings::default()
            },
        });
        recipe
    }

    #[test]
    fn masks_have_a_gpu_path_until_brushes_would_exhaust_it() {
        let mut recipe = recipe_with_brushes(GPU_MAX_PLANE_COMPONENTS);
        assert_eq!(cpu_only_stage_reason(&recipe), None);
        recipe
            .local
            .layers
            .push(recipe_with_brushes(1).local.layers.remove(0));
        let reason = cpu_only_stage_reason(&recipe).expect("one brush over the limit");
        // A `&'static str` cannot format the constant, so hold the two together here.
        assert!(
            reason.contains(&format!("more than {GPU_MAX_PLANE_COMPONENTS} ")),
            "{reason}"
        );
        // Only active layers need planes.
        recipe.local.layers[1].enabled = false;
        assert_eq!(cpu_only_stage_reason(&recipe), None);
    }

    #[test]
    fn raster_masks_count_towards_the_plane_limit_like_brushes() {
        let component = |shape| MaskComponent {
            mode: MaskMode::Add,
            invert: false,
            shape,
        };
        let raster = || MaskShape::Raster(RasterMask::new(1, 1, vec![255]).expect("test fixture"));
        let half = GPU_MAX_PLANE_COMPONENTS / 2;
        let mut recipe = recipe_with_brushes(half);
        recipe.local.layers[0]
            .components
            .extend((0..half).map(|_| component(raster())));
        // Exactly at the limit with both kinds mixed.
        assert_eq!(cpu_only_stage_reason(&recipe), None);
        recipe.local.layers[0].components.push(component(raster()));
        assert!(cpu_only_stage_reason(&recipe).is_some());
    }
}
