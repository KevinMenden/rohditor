//! Which recipe a source was converted to the working space and retouched for.

use rohditor_core::{CameraProfileKey, camera_profile_key};
use rohditor_edit::{EditRecipe, RetouchSpot, WhiteBalance};

/// Provenance of a source whose pixels are the Base with the retouch spots applied, instead of
/// camera-native values. The camera color is in those pixels, so white balance and profile
/// cannot change without converting the camera-native source again.
#[derive(Debug, Clone)]
pub(crate) struct WorkingBase {
    spots: Vec<RetouchSpot>,
    white_balance: WhiteBalance,
    camera_profile: CameraProfileKey,
}

impl WorkingBase {
    /// The working base `recipe` renders from, or `None` when it has no visible spot and
    /// renders from the camera-native source.
    pub(crate) fn for_recipe(recipe: &EditRecipe) -> Option<Self> {
        let spots: Vec<_> = recipe.retouch.active_spots().cloned().collect();
        (!spots.is_empty()).then(|| Self {
            spots,
            white_balance: recipe.color.white_balance,
            camera_profile: camera_profile_key(&recipe.color.camera_profile),
        })
    }

    /// Whether a source with this provenance (`None` for a camera-native one) is what `recipe`
    /// renders from.
    pub(crate) fn matches_recipe(source: Option<&Self>, recipe: &EditRecipe) -> bool {
        let Some(source) = source else {
            return !recipe.retouch.is_active();
        };
        source.spots.iter().eq(recipe.retouch.active_spots())
            && source.white_balance == recipe.color.white_balance
            && source.camera_profile == camera_profile_key(&recipe.color.camera_profile)
    }

    pub(crate) fn spots(&self) -> &[RetouchSpot] {
        &self.spots
    }

    pub(crate) fn into_parts(self) -> (Vec<RetouchSpot>, CameraProfileKey) {
        (self.spots, self.camera_profile)
    }
}

#[cfg(test)]
mod tests {
    use rohditor_edit::{MaskPoint, RetouchMode};

    use super::*;

    fn spot(x: f32) -> RetouchSpot {
        RetouchSpot {
            mode: RetouchMode::Heal,
            points: vec![MaskPoint { x, y: 0.5 }],
            radius: 0.05,
            feather: 0.5,
            opacity: 1.0,
            source_offset: MaskPoint { x: 0.1, y: 0.0 },
        }
    }

    #[test]
    fn a_retouched_source_matches_only_its_spots_white_balance_and_profile() {
        let mut recipe = EditRecipe::default();
        assert!(WorkingBase::for_recipe(&recipe).is_none());
        assert!(WorkingBase::matches_recipe(None, &recipe));

        recipe.retouch.spots.push(spot(0.4));
        assert!(!WorkingBase::matches_recipe(None, &recipe));
        let base = WorkingBase::for_recipe(&recipe).expect("a visible spot");
        assert!(WorkingBase::matches_recipe(Some(&base), &recipe));

        // An invisible spot and a downstream edit change nothing in the base.
        let mut same = recipe.clone();
        same.retouch.spots.push(RetouchSpot {
            opacity: 0.0,
            ..spot(0.7)
        });
        same.light.exposure_ev = 1.0;
        assert!(WorkingBase::matches_recipe(Some(&base), &same));

        let mut moved = recipe.clone();
        moved.retouch.spots[0] = spot(0.6);
        let mut second = recipe.clone();
        second.retouch.spots.push(spot(0.6));
        let mut balanced = recipe.clone();
        balanced.color.white_balance = WhiteBalance::TemperatureTint {
            temperature: 4000.0,
            tint: 0.0,
        };
        for other in [EditRecipe::default(), moved, second, balanced] {
            assert!(!WorkingBase::matches_recipe(Some(&base), &other));
        }
    }
}
