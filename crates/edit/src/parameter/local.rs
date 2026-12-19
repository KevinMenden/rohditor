//! The numbers of one mask layer, by stable name: its opacity, its edge refinement and its
//! sliders.
//!
//! A slider that also exists for the whole photo keeps the global **Parameter name**
//! (`light.exposure`, `capture-sharpening.amount`), so an agent says "exposure" the same way in
//! both places; what the value means inside a mask is in [`LocalParameter::description`], since
//! some are offsets on the global value or relative shifts rather than the global unit. The
//! numbers that only a mask has are named `mask.*`.

use super::{PatchRejection, PatchedRecipe, RejectedPatchEntry};
use crate::{
    BLACKS_RANGE, CONTRAST_RANGE, EXPOSURE_EV_RANGE, EditRecipe, HIGHLIGHTS_RANGE,
    LOCAL_FALSE_COLOR_RANGE, LOCAL_NOISE_REDUCTION_RANGE, LOCAL_SATURATION_RANGE,
    LOCAL_SHARPENING_RANGE, LOCAL_TEMPERATURE_RANGE, LOCAL_TINT_RANGE, MASK_OPACITY_RANGE,
    MaskLayer, PRESENCE_RANGE, ParameterRange, ParameterUnit, REFINE_RADIUS_RANGE,
    REFINE_STRENGTH_RANGE, SHADOWS_RANGE, WHITES_RANGE,
};

/// One number of a [`MaskLayer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LocalParameter {
    Opacity,
    Exposure,
    Temperature,
    Tint,
    Contrast,
    Highlights,
    Shadows,
    Whites,
    Blacks,
    Saturation,
    Texture,
    Clarity,
    Dehaze,
    ChromaNoise,
    LuminanceNoise,
    /// A count: written rounded.
    FalseColor,
    Sharpening,
    /// The edge refinement window.
    EdgeRadius,
    /// How far the mask moves to the photo's edges.
    EdgeStrength,
}

impl LocalParameter {
    /// Every mask layer parameter.
    pub const ALL: [Self; 19] = [
        Self::Opacity,
        Self::Exposure,
        Self::Temperature,
        Self::Tint,
        Self::Contrast,
        Self::Highlights,
        Self::Shadows,
        Self::Whites,
        Self::Blacks,
        Self::Saturation,
        Self::Texture,
        Self::Clarity,
        Self::Dehaze,
        Self::ChromaNoise,
        Self::LuminanceNoise,
        Self::FalseColor,
        Self::Sharpening,
        Self::EdgeRadius,
        Self::EdgeStrength,
    ];

    /// The parameter's stable name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Opacity => "mask.opacity",
            Self::Exposure => "light.exposure",
            Self::Temperature => "white-balance.temperature",
            Self::Tint => "white-balance.tint",
            Self::Contrast => "light.contrast",
            Self::Highlights => "light.highlights",
            Self::Shadows => "light.shadows",
            Self::Whites => "light.whites",
            Self::Blacks => "light.blacks",
            Self::Saturation => "color.saturation",
            Self::Texture => "presence.texture",
            Self::Clarity => "presence.clarity",
            Self::Dehaze => "presence.dehaze",
            Self::ChromaNoise => "noise-reduction.chroma",
            Self::LuminanceNoise => "noise-reduction.luminance",
            Self::FalseColor => "false-color.steps",
            Self::Sharpening => "capture-sharpening.amount",
            Self::EdgeRadius => "mask.refine-radius",
            Self::EdgeStrength => "mask.refine-edges",
        }
    }

    /// The mask layer parameter with this stable name, if there is one.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|parameter| parameter.name() == name)
    }

    /// The values the recipe accepts, and the one without an effect.
    #[must_use]
    pub const fn range(self) -> ParameterRange {
        match self {
            Self::Opacity => MASK_OPACITY_RANGE,
            Self::Exposure => EXPOSURE_EV_RANGE,
            Self::Temperature => LOCAL_TEMPERATURE_RANGE,
            Self::Tint => LOCAL_TINT_RANGE,
            Self::Contrast => CONTRAST_RANGE,
            Self::Highlights => HIGHLIGHTS_RANGE,
            Self::Shadows => SHADOWS_RANGE,
            Self::Whites => WHITES_RANGE,
            Self::Blacks => BLACKS_RANGE,
            Self::Saturation => LOCAL_SATURATION_RANGE,
            Self::Texture | Self::Clarity | Self::Dehaze => PRESENCE_RANGE,
            Self::ChromaNoise | Self::LuminanceNoise => LOCAL_NOISE_REDUCTION_RANGE,
            Self::FalseColor => LOCAL_FALSE_COLOR_RANGE,
            Self::Sharpening => LOCAL_SHARPENING_RANGE,
            Self::EdgeRadius => REFINE_RADIUS_RANGE,
            Self::EdgeStrength => REFINE_STRENGTH_RANGE,
        }
    }

    /// The unit of the parameter's value.
    #[must_use]
    pub const fn unit(self) -> ParameterUnit {
        match self {
            Self::Exposure => ParameterUnit::Ev,
            Self::FalseColor => ParameterUnit::Count,
            _ => ParameterUnit::Unitless,
        }
    }

    /// A one-sentence description of what the parameter does inside the mask.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Opacity => {
                "How strongly the mask applies its adjustments: 0 not at all, 1 fully."
            }
            Self::Exposure => "Brightness change in stops where the mask covers the photo.",
            Self::Temperature => {
                "Relative shift of the color temperature, -1 to 1 (not kelvin): positive is warmer."
            }
            Self::Tint => "Relative tint shift, -1 to 1: positive is more magenta.",
            Self::Contrast => "Tonal contrast around the midtones.",
            Self::Highlights => "Brightens or recovers the bright tones.",
            Self::Shadows => "Brightens or deepens the dark tones.",
            Self::Whites => "Moves the white point: the brightest tones.",
            Self::Blacks => "Moves the black point: the darkest tones.",
            Self::Saturation => "Saturation change: 0 unchanged, -1 black and white.",
            Self::Texture => "Added to the photo's texture: local contrast of fine detail.",
            Self::Clarity => "Added to the photo's clarity: local contrast of midtone structure.",
            Self::Dehaze => "Added to the photo's dehaze: positive removes haze.",
            Self::ChromaNoise => "Added to the photo's color noise reduction.",
            Self::LuminanceNoise => "Added to the photo's luminance noise reduction.",
            Self::FalseColor => "Added to the photo's false-color (moire) median passes.",
            Self::Sharpening => "Added to the photo's capture sharpening amount.",
            Self::EdgeRadius => {
                "Size of the window that snaps the mask to the photo's edges, as a fraction of the long edge."
            }
            Self::EdgeStrength => {
                "How far the mask snaps to the photo's edges: 0 is off, 1 fully refined."
            }
        }
    }

    /// The parameter's value in `layer`.
    #[must_use]
    pub const fn get(self, layer: &MaskLayer) -> f32 {
        let settings = &layer.settings;
        match self {
            Self::Opacity => layer.opacity,
            Self::Exposure => settings.exposure_ev,
            Self::Temperature => settings.temperature,
            Self::Tint => settings.tint,
            Self::Contrast => settings.contrast,
            Self::Highlights => settings.highlights,
            Self::Shadows => settings.shadows,
            Self::Whites => settings.whites,
            Self::Blacks => settings.blacks,
            Self::Saturation => settings.saturation,
            Self::Texture => settings.presence.texture,
            Self::Clarity => settings.presence.clarity,
            Self::Dehaze => settings.presence.dehaze,
            Self::ChromaNoise => settings.detail.chroma_noise,
            Self::LuminanceNoise => settings.detail.luminance_noise,
            Self::FalseColor => settings.detail.false_color_steps as f32,
            Self::Sharpening => settings.detail.sharpening,
            Self::EdgeRadius => layer.refine.radius,
            Self::EdgeStrength => layer.refine.strength,
        }
    }

    /// Sets the parameter in `layer` to `value`, which should be in its range. A count is
    /// rounded to a whole number.
    pub fn set(self, layer: &mut MaskLayer, value: f32) {
        let settings = &mut layer.settings;
        match self {
            Self::Opacity => layer.opacity = value,
            Self::Exposure => settings.exposure_ev = value,
            Self::Temperature => settings.temperature = value,
            Self::Tint => settings.tint = value,
            Self::Contrast => settings.contrast = value,
            Self::Highlights => settings.highlights = value,
            Self::Shadows => settings.shadows = value,
            Self::Whites => settings.whites = value,
            Self::Blacks => settings.blacks = value,
            Self::Saturation => settings.saturation = value,
            Self::Texture => settings.presence.texture = value,
            Self::Clarity => settings.presence.clarity = value,
            Self::Dehaze => settings.presence.dehaze = value,
            Self::ChromaNoise => settings.detail.chroma_noise = value,
            Self::LuminanceNoise => settings.detail.luminance_noise = value,
            // The range keeps a whole number of passes inside `i8`.
            Self::FalseColor => settings.detail.false_color_steps = value.round() as i8,
            Self::Sharpening => settings.detail.sharpening = value,
            Self::EdgeRadius => layer.refine.radius = value,
            Self::EdgeStrength => layer.refine.strength = value,
        }
    }

    /// Whether `layer` has another value than the neutral one.
    #[must_use]
    pub fn is_changed(self, layer: &MaskLayer) -> bool {
        self.get(layer) != self.range().neutral
    }
}

/// `recipe` with each named parameter of mask layer `layer` set to its absolute value, clamped
/// to the parameter's range, like [`super::apply_parameter_patch`] does for the whole photo.
/// Entries apply in order; one with an unknown name or a non-finite value is skipped and
/// reported. `None` when the recipe has no layer with the id `layer`. The caller owns undo, and
/// validates the result: a recipe allows only a few different detail settings.
#[must_use]
pub fn apply_local_parameter_patch<'a>(
    recipe: &EditRecipe,
    layer: u32,
    patch: impl IntoIterator<Item = (&'a str, f32)>,
) -> Option<PatchedRecipe> {
    let mut next = recipe.clone();
    let target = next.local.layer_mut(layer)?;
    let mut rejected = Vec::new();
    for (name, value) in patch {
        let reject = |reason| RejectedPatchEntry {
            name: name.to_owned(),
            reason,
        };
        let Some(parameter) = LocalParameter::from_name(name) else {
            rejected.push(reject(PatchRejection::UnknownName));
            continue;
        };
        if !value.is_finite() {
            rejected.push(reject(PatchRejection::NotFinite));
            continue;
        }
        let range = parameter.range();
        parameter.set(target, value.clamp(range.minimum, range.maximum));
    }
    Some(PatchedRecipe {
        recipe: next,
        rejected,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        EdgeRefinement, LocalSettings, MaskComponent, MaskMode, MaskShape, Parameter, RasterMask,
    };

    fn recipe_with_layer() -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.local.layers.push(MaskLayer {
            id: 4,
            name: "Sky".to_owned(),
            enabled: true,
            opacity: 1.0,
            components: vec![MaskComponent {
                mode: MaskMode::Add,
                invert: false,
                shape: MaskShape::Raster(RasterMask::new(2, 1, vec![0, 255]).expect("fixture")),
            }],
            refine: EdgeRefinement::default(),
            settings: LocalSettings::default(),
        });
        recipe
    }

    #[test]
    fn names_are_unique_round_trip_and_share_the_global_ones() {
        for parameter in LocalParameter::ALL {
            assert_eq!(LocalParameter::from_name(parameter.name()), Some(parameter));
            let name = parameter.name();
            assert!(
                name.starts_with("mask.") || Parameter::from_name(name).is_some(),
                "{name} is neither mask-only nor a global name"
            );
        }
        assert_eq!(LocalParameter::from_name("light.vibrance"), None);
    }

    #[test]
    fn every_parameter_starts_neutral_and_changes_only_itself() {
        let recipe = recipe_with_layer();
        let layer = recipe.local.layer(4).expect("layer");
        for parameter in LocalParameter::ALL {
            assert!(!parameter.is_changed(layer), "{parameter:?}");
            let range = parameter.range();
            let value = if parameter == LocalParameter::FalseColor {
                2.0
            } else if range.maximum > range.neutral {
                range.neutral + (range.maximum - range.neutral) * 0.5
            } else {
                // Opacity is neutral at its top.
                range.neutral - (range.neutral - range.minimum) * 0.5
            };
            let patched = apply_local_parameter_patch(&recipe, 4, [(parameter.name(), value)])
                .expect("layer");
            assert!(patched.rejected.is_empty());
            patched.recipe.validate().expect("valid");
            let changed = patched.recipe.local.layer(4).expect("layer");
            assert_eq!(parameter.get(changed), value, "{parameter:?}");
            for other in LocalParameter::ALL.into_iter().filter(|&o| o != parameter) {
                assert!(
                    !other.is_changed(changed),
                    "{parameter:?} changed {other:?}"
                );
            }
        }
    }

    #[test]
    fn a_patch_clamps_rounds_and_reports_what_it_left_out() {
        let recipe = recipe_with_layer();
        let patched = apply_local_parameter_patch(
            &recipe,
            4,
            [
                ("light.exposure", -9.0),
                ("false-color.steps", 1.6),
                ("light.vibrance", 0.5),
                ("light.contrast", f32::NAN),
            ],
        )
        .expect("layer");
        let layer = patched.recipe.local.layer(4).expect("layer");
        assert_eq!(layer.settings.exposure_ev, EXPOSURE_EV_RANGE.minimum);
        assert_eq!(layer.settings.detail.false_color_steps, 2);
        assert_eq!(layer.settings.contrast, 0.0);
        let rejected: Vec<_> = (patched.rejected.iter())
            .map(|entry| (entry.name.as_str(), entry.reason))
            .collect();
        assert_eq!(
            rejected,
            [
                ("light.vibrance", PatchRejection::UnknownName),
                ("light.contrast", PatchRejection::NotFinite),
            ]
        );
        assert!(apply_local_parameter_patch(&recipe, 5, [("light.exposure", 1.0)]).is_none());
    }
}
