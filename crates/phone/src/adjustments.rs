//! What the phone app can change: a few recipe parameters that apply after the smart preview, so
//! that a change shows at once and never makes the smart preview out of date.

use rohditor_core::{default_recipe, resolve_camera_color};
use rohditor_edit::{EditRecipe, Parameter, WhiteBalance};
use rohditor_image::CameraCalibration;

use crate::api::{Adjustment, AdjustmentState};

impl Adjustment {
    /// In the order to show them.
    pub(crate) const ALL: [Self; 14] = [
        Self::Exposure,
        Self::Contrast,
        Self::Highlights,
        Self::Shadows,
        Self::Whites,
        Self::Blacks,
        Self::Temperature,
        Self::Tint,
        Self::Saturation,
        Self::Vibrance,
        Self::Texture,
        Self::Clarity,
        Self::Dehaze,
        Self::Vignette,
    ];

    const fn parameter(self) -> Parameter {
        match self {
            Self::Exposure => Parameter::Exposure,
            Self::Contrast => Parameter::Contrast,
            Self::Highlights => Parameter::Highlights,
            Self::Shadows => Parameter::Shadows,
            Self::Whites => Parameter::Whites,
            Self::Blacks => Parameter::Blacks,
            Self::Temperature => Parameter::Temperature,
            Self::Tint => Parameter::Tint,
            Self::Saturation => Parameter::Saturation,
            Self::Vibrance => Parameter::Vibrance,
            Self::Texture => Parameter::Texture,
            Self::Clarity => Parameter::Clarity,
            Self::Dehaze => Parameter::Dehaze,
            Self::Vignette => Parameter::VignetteAmount,
        }
    }

    /// `recipe` with this adjustment at `value`, or at the nearest value it can have.
    pub(crate) fn with_value(
        self,
        recipe: &EditRecipe,
        defaults: &EditRecipe,
        value: f64,
    ) -> EditRecipe {
        let range = self.parameter().range();
        let value = (value as f32).clamp(range.minimum, range.maximum);
        self.parameter().with_value(recipe, defaults, value)
    }
}

/// The recipe the adjustments of a photo go back to: that of an unedited photo, whose white balance is
/// the camera's. It is a temperature and tint where the camera's colors allow it, as on the
/// desktop. `recipe` says which camera profile they are for.
pub(crate) fn defaults(camera: &CameraCalibration, recipe: &EditRecipe) -> EditRecipe {
    let as_shot = resolve_camera_color(camera, &recipe.color.camera_profile, WhiteBalance::AsShot)
        .ok()
        .and_then(|color| color.as_shot_coordinates);
    let mut defaults = default_recipe(as_shot);
    if as_shot.is_none() {
        defaults.color.white_balance = WhiteBalance::AsShot;
    }
    defaults
}

pub(crate) fn states(recipe: &EditRecipe, defaults: &EditRecipe) -> Vec<AdjustmentState> {
    Adjustment::ALL
        .into_iter()
        .filter(|adjustment| adjustment.parameter().section().has_effect(recipe))
        .map(|adjustment| {
            let parameter = adjustment.parameter();
            let range = parameter.range();
            AdjustmentState {
                adjustment,
                value: parameter.get(recipe, defaults).into(),
                minimum: range.minimum.into(),
                maximum: range.maximum.into(),
                neutral: range.neutral.into(),
                initial: parameter.get(defaults, defaults).into(),
                changed: is_changed(parameter, recipe, defaults),
            }
        })
        .collect()
}

/// `recipe` with `adjustments` at their defaults. Controls whose section has no effect stay.
pub(crate) fn reset(
    recipe: &EditRecipe,
    defaults: &EditRecipe,
    adjustments: &[Adjustment],
) -> EditRecipe {
    adjustments
        .iter()
        .map(|adjustment| adjustment.parameter())
        .fold(recipe.clone(), |recipe, parameter| {
            if parameter.section().has_effect(&recipe) && is_changed(parameter, &recipe, defaults) {
                parameter.with_value(&recipe, defaults, parameter.get(defaults, defaults))
            } else {
                recipe
            }
        })
}

/// Whether a reset would change something. The camera's white balance by name is the same as by
/// temperature and tint.
fn is_changed(parameter: Parameter, recipe: &EditRecipe, defaults: &EditRecipe) -> bool {
    let as_shot = matches!(parameter, Parameter::Temperature | Parameter::Tint)
        && recipe.color.white_balance == WhiteBalance::AsShot;
    !as_shot && parameter.is_changed(recipe, defaults)
}
