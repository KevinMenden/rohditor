//! The average of the same sections in several recipes.

use super::blend_sections;
use crate::{EditRecipe, RecipeSection};

/// The first recipe with `sections` averaged over all `recipes`; `None` without a recipe.
///
/// Numbers become the mean. What [`blend_sections`] cannot put halfway (switches, choices,
/// curves with points at different inputs) is taken from the first recipe.
#[must_use]
pub fn average_sections(recipes: &[EditRecipe], sections: &[RecipeSection]) -> Option<EditRecipe> {
    let (first, rest) = recipes.split_first()?;
    let Some((second, rest)) = rest.split_first() else {
        return Some(first.clone());
    };
    // A running mean: the nth recipe joins at 1/n. A blend switches choices at one half, so
    // the first recipe goes in second, where it wins them, and no later one can.
    let mut average = blend_sections(second, first, sections, 0.5);
    for (index, recipe) in rest.iter().enumerate() {
        average = blend_sections(&average, recipe, sections, 1.0 / (index + 3) as f32);
    }
    Some(super::copy_sections(first, &average, sections))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToneCurve;

    fn recipe(exposure_ev: f32, saturation: f32, curve_input: f32) -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = exposure_ev;
        recipe.light.tone_curve = ToneCurve::through(&[[curve_input, 0.4]]);
        recipe.color.saturation = saturation;
        recipe
    }

    #[test]
    fn numbers_become_the_mean_and_the_rest_comes_from_the_first_recipe() {
        let recipes = [
            recipe(0.2, 1.1, 0.3),
            recipe(0.4, 1.2, 0.5),
            recipe(1.2, 1.3, 0.6),
            recipe(1.0, 1.4, 0.7),
        ];
        let sections = [RecipeSection::Tone, RecipeSection::ToneCurve];
        for count in 1..=recipes.len() {
            let average = average_sections(&recipes[..count], &sections).expect("recipes");
            let sum: f32 = recipes[..count].iter().map(|r| r.light.exposure_ev).sum();
            let mean = sum / count as f32;
            assert!((average.light.exposure_ev - mean).abs() < 1e-6, "{count}");
            assert_eq!(average.light.tone_curve, recipes[0].light.tone_curve);
            // Not among the sections, so the first recipe's.
            assert_eq!(average.color.saturation, 1.1);
        }
    }

    #[test]
    fn no_recipes_have_no_average() {
        assert_eq!(average_sections(&[], &[RecipeSection::Tone]), None);
    }
}
