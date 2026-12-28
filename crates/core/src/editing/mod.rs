//! Frontend-agnostic recipe edits that need more than the recipe types alone:
//! histogram-driven auto tone, white-balance picking and mode switching, and
//! default recipe construction. Every function is a pure recipe transform; the
//! caller owns undo/revision handling.

mod auto_tone;
#[cfg(feature = "raw")]
mod auto_white_balance;
mod comparison;
mod mask_proxy;
mod mixer_sampling;
#[cfg(feature = "raw")]
mod noise_reduction;
mod patch;
mod range_sampling;
mod scene_proxy;
mod tone_sampling;
mod white_balance;

pub use auto_tone::{AUTO_TONE_PARAMETERS, auto_tone};
#[cfg(feature = "raw")]
pub use auto_white_balance::{auto_white_balance, auto_white_balance_sample};
pub use comparison::before_recipe;
pub use mask_proxy::{MaskProxy, is_effectively_empty, render_mask_proxy};
pub use mixer_sampling::sample_mixer_channel;
#[cfg(feature = "raw")]
pub use noise_reduction::{
    NOISE_ESTIMATOR_VERSION, estimate_noise_profile, noise_estimate_options,
    with_default_noise_reduction,
};
pub use patch::developed_patch;
pub use range_sampling::{color_sample_srgb, sample_color_range};
pub use scene_proxy::render_scene_proxy;
pub use tone_sampling::{sample_curve_input, sample_light_input};
pub use white_balance::{
    WhiteBalanceMode, WhiteBalanceModeMemory, white_balance_from_camera_sample,
};

use rohditor_edit::{EditRecipe, RenderingProfileSelection, WhiteBalance};

use crate::{NoiseProfile, WhiteBalanceCoordinates};

/// The recipe a document starts from, or is reset to. When the source's As Shot
/// coordinates are known the balance is expressed as Temperature/Tint so the
/// sliders start at the camera's own white point.
///
/// New documents start on the Matched rendering: the photo's own camera look
/// once fitted, and the typical camera look until then. `EditRecipe::default()`
/// keeps the schema default (Standard) so recipes stored without a profile
/// render as before.
#[must_use]
pub fn default_recipe(as_shot: Option<WhiteBalanceCoordinates>) -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.rendering.profile = RenderingProfileSelection::MATCHED;
    if let Some(coordinates) = as_shot {
        recipe.color.white_balance = WhiteBalance::TemperatureTint {
            temperature: coordinates.temperature,
            tint: coordinates.tint,
        };
    }
    recipe
}

#[cfg(feature = "raw")]
/// How the white balance of a [`starting_recipe`] is expressed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StartingWhiteBalance {
    /// The camera's coordinates as Temperature/Tint sliders, when known (see
    /// [`default_recipe`]). Without them the schema's neutral balance stays.
    Coordinates(Option<WhiteBalanceCoordinates>),
    /// The As Shot mode, which the renderer resolves from the file. For callers
    /// that do not read the photo's calibration, where the schema default
    /// (neutral Temperature/Tint) would be the wrong balance.
    AsShot,
}

/// The recipe a photo without a sidecar starts from: [`default_recipe`] with
/// `white_balance` applied, and the noise reduction derived from `noise` (see
/// [`with_default_noise_reduction`]; `None` leaves it off).
///
/// Every place that builds this recipe goes through here, so an opened photo,
/// a batch export and a paste onto a sidecar-less photo cannot drift apart.
#[cfg(feature = "raw")]
#[must_use]
pub fn starting_recipe(
    white_balance: StartingWhiteBalance,
    noise: Option<&NoiseProfile>,
) -> EditRecipe {
    let recipe = match white_balance {
        StartingWhiteBalance::Coordinates(coordinates) => default_recipe(coordinates),
        StartingWhiteBalance::AsShot => {
            let mut recipe = default_recipe(None);
            recipe.color.white_balance = WhiteBalance::AsShot;
            recipe
        }
    };
    with_default_noise_reduction(recipe, noise)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_recipe_uses_as_shot_coordinates_when_known() {
        let mut expected = EditRecipe::default();
        expected.rendering.profile = RenderingProfileSelection::MATCHED;
        assert_eq!(default_recipe(None), expected);
        let recipe = default_recipe(Some(WhiteBalanceCoordinates {
            temperature: 5_200.0,
            tint: -0.2,
        }));
        assert_eq!(
            recipe.color.white_balance,
            WhiteBalance::TemperatureTint {
                temperature: 5_200.0,
                tint: -0.2,
            }
        );
    }

    #[test]
    fn starting_recipe_expresses_the_white_balance_as_asked() {
        let coordinates = WhiteBalanceCoordinates {
            temperature: 5_200.0,
            tint: -0.2,
        };
        assert_eq!(
            starting_recipe(StartingWhiteBalance::Coordinates(Some(coordinates)), None),
            default_recipe(Some(coordinates))
        );
        assert_eq!(
            starting_recipe(StartingWhiteBalance::Coordinates(None), None),
            default_recipe(None)
        );
        let as_shot = starting_recipe(StartingWhiteBalance::AsShot, None);
        assert_eq!(as_shot.color.white_balance, WhiteBalance::AsShot);
        // Everything but the white balance matches the plain default.
        let mut expected = default_recipe(None);
        expected.color.white_balance = WhiteBalance::AsShot;
        assert_eq!(as_shot, expected);
    }
}
