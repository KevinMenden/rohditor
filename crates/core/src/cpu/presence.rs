//! Texture, clarity and dehaze: the spatial stage after the per-pixel adjustments.
//!
//! The filters live in `rohditor_detail`; this module maps the recipe onto them for the
//! Rec.2020 working space and translates their errors. Mask layers vary the amounts across the
//! frame through [`PresenceOffsets`]; see `local_presence`.

use rohditor_color::REC2020_LUMINANCE;
use rohditor_detail::{
    DetailError, LocalPresence, Presence, apply_presence, presence_scratch_bytes,
};
use rohditor_edit::{EditRecipe, PresenceAdjustments};
use rohditor_image::LinearRgbImage;

use super::local_stage::PresenceOffsets;
use crate::{CancellationToken, PipelineError};

/// Run the presence sliders of `recipe` over the adjusted image, offset per pixel by `local`.
/// A no-op when the global sliders are neutral and no mask layer has presence.
pub(super) fn apply_recipe_presence(
    image: &mut LinearRgbImage<f32>,
    recipe: &EditRecipe,
    local: Option<&PresenceOffsets>,
    cancellation: &CancellationToken,
) -> Result<(), PipelineError> {
    if !recipe.presence.is_active() && local.is_none() {
        return Ok(());
    }
    let span = tracing::info_span!(
        "cpu.presence",
        texture = recipe.presence.texture,
        clarity = recipe.presence.clarity,
        dehaze = recipe.presence.dehaze,
        local = local.is_some()
    );
    let _guard = span.enter();
    let PresenceAdjustments {
        texture,
        clarity,
        dehaze,
    } = recipe.presence;
    apply_presence(
        image,
        Presence {
            texture,
            clarity,
            dehaze,
        },
        local.map_or_else(LocalPresence::default, PresenceOffsets::as_local),
        REC2020_LUMINANCE,
        &|| cancellation.is_cancelled(),
    )
    .map_err(|error| match error {
        DetailError::Cancelled => PipelineError::Cancelled,
        other => PipelineError::InvalidRecipe {
            field: "presence",
            reason: other.to_string(),
        },
    })
}

/// Extra bytes the presence stage holds while it runs; 0 when it has nothing to do. The planes
/// of local offsets are counted by the local stage.
pub(crate) fn presence_stage_bytes(recipe: &EditRecipe, width: usize, height: usize) -> usize {
    if recipe.presence.is_active() || recipe.local.has_presence() {
        presence_scratch_bytes(width, height).unwrap_or(usize::MAX)
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use rohditor_image::{LinearRgbImage, LinearRgbSpace};

    use super::*;
    use crate::apply_adjustments;

    /// Fine two-tone checkerboard: texture has plenty to work on.
    fn checkerboard() -> LinearRgbImage<f32> {
        // Wide enough that the texture blur is not below its minimum sigma.
        let (width, height) = (1_500_usize, 8_usize);
        let data = (0..width * height)
            .flat_map(|i| {
                let v = if (i % width + i / width).is_multiple_of(2) {
                    0.22
                } else {
                    0.12
                };
                [v, v, v]
            })
            .collect();
        LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::Rec2020D65, data)
            .expect("checkerboard")
    }

    fn spread(image: &LinearRgbImage<f32>) -> f32 {
        let greens = image.data().iter().skip(1).step_by(3);
        let (low, high) = greens.fold((f32::MAX, f32::MIN), |(l, h), &v| (l.min(v), h.max(v)));
        high - low
    }

    #[test]
    fn adjustments_apply_presence_after_the_per_pixel_chain() {
        let mut neutral = checkerboard();
        let mut recipe = EditRecipe::default();
        apply_adjustments(&mut neutral, &recipe).expect("neutral");

        recipe.presence.texture = 1.0;
        let mut textured = checkerboard();
        apply_adjustments(&mut textured, &recipe).expect("textured");
        assert!(spread(&textured) > spread(&neutral) * 1.3);

        recipe.presence.texture = -1.0;
        let mut smoothed = checkerboard();
        apply_adjustments(&mut smoothed, &recipe).expect("smoothed");
        assert!(spread(&smoothed) < spread(&neutral) * 0.7);
    }

    #[test]
    fn plugin_edits_run_after_the_per_pixel_chain_and_before_presence() {
        use crate::plugin_stage::tests::{edit, fixture_plugin, fixture_set};

        let plugin = fixture_plugin();
        let assets = crate::loaded_assets::LoadedAssets {
            plugins: fixture_set(&plugin),
            ..Default::default()
        };
        let mut recipe = EditRecipe::default();
        recipe.presence.texture = 1.0;
        recipe.plugins.push(edit("a", "gain", Some(1.5)));

        // What the stages should give, one after the other.
        let mut expected = checkerboard();
        apply_adjustments(&mut expected, &EditRecipe::default()).expect("chain");
        for sample in expected.data_mut() {
            *sample *= 1.5;
        }
        apply_recipe_presence(&mut expected, &recipe, None, &CancellationToken::new())
            .expect("presence");

        let mut image = checkerboard();
        crate::cpu::apply_adjustments_with_local(
            &mut image,
            &recipe,
            None,
            crate::cpu::Rendition::Sdr,
            &assets,
            &CancellationToken::new(),
        )
        .expect("stage");
        assert_eq!(image.data(), expected.data());

        // Texture looks at contrast between neighbors, so applying it first gives another
        // picture: the order is observable.
        let mut presence_first = checkerboard();
        let mut no_plugin = recipe.clone();
        no_plugin.plugins.clear();
        apply_adjustments(&mut presence_first, &no_plugin).expect("presence first");
        for sample in presence_first.data_mut() {
            *sample *= 1.5;
        }
        assert_ne!(presence_first.data(), expected.data());
    }

    #[test]
    fn a_cancelled_token_stops_the_stage() {
        let mut recipe = EditRecipe::default();
        recipe.presence.clarity = 0.5;
        let token = CancellationToken::new();
        token.cancel();
        let result = apply_recipe_presence(&mut checkerboard(), &recipe, None, &token);
        assert!(matches!(result, Err(PipelineError::Cancelled)));
    }

    #[test]
    fn scratch_is_only_budgeted_for_active_presence() {
        let mut recipe = EditRecipe::default();
        assert_eq!(presence_stage_bytes(&recipe, 4_000, 3_000), 0);
        recipe.presence.dehaze = 0.1;
        assert!(presence_stage_bytes(&recipe, 4_000, 3_000) >= 4_000 * 3_000 * 4);
    }

    #[test]
    fn scratch_is_budgeted_for_presence_in_a_mask_alone() {
        let mut recipe = EditRecipe::default();
        let mut settings = rohditor_edit::LocalSettings::default();
        settings.presence.texture = 0.3;
        let shape = crate::cpu::local_tests::linear(0.2, 0.8);
        recipe
            .local
            .layers
            .push(crate::cpu::local_tests::layer(0, shape, settings));
        assert!(presence_stage_bytes(&recipe, 4_000, 3_000) >= 4_000 * 3_000 * 4);
    }
}
