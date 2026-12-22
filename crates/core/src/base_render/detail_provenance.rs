//! Which detail steps an image was developed with. Apart from the steps themselves, because a
//! render has to tell which mask layers ask for others.

use rohditor_edit::{
    CaptureSharpening, DetailSettings, EditRecipe, FalseColorSuppression, NoiseReduction,
};

use crate::sharpening;

/// Bump when the noise-reduction output changes for the same settings.
pub const NOISE_REDUCTION_ALGORITHM_VERSION: u16 = 1;
/// Bump when the false-color suppression output changes for the same settings.
pub const FALSE_COLOR_ALGORITHM_VERSION: u16 = 1;

/// Settings and implementation identity of an already processed base: every
/// detail step that ran, so a cached source is reused only for the same work.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DetailProvenance {
    pub false_color: Option<FalseColorSuppression>,
    pub noise_reduction: Option<NoiseReduction>,
    pub capture_sharpening: Option<CaptureSharpening>,
    pub false_color_version: u16,
    pub noise_reduction_version: u16,
    pub capture_sharpening_version: u16,
}

impl DetailProvenance {
    /// `None` when the recipe has no active detail step.
    #[must_use]
    pub fn for_recipe(recipe: &EditRecipe) -> Option<Self> {
        Self::for_settings(recipe.detail_settings())
    }

    /// `None` when no step of `settings` is active.
    #[must_use]
    pub fn for_settings(settings: DetailSettings) -> Option<Self> {
        // The texture setting is parked while luminance reduction is off, so
        // it must not make otherwise identical work look different.
        let noise_reduction = settings
            .noise_reduction
            .is_active()
            .then(|| NoiseReduction {
                luminance_detail: if settings.noise_reduction.luminance_active() {
                    settings.noise_reduction.luminance_detail
                } else {
                    NoiseReduction::default().luminance_detail
                },
                // The neural demosaic's strength acts before this stage.
                neural: NoiseReduction::default().neural,
                ..settings.noise_reduction
            });
        let capture_sharpening = settings
            .capture_sharpening
            .is_active()
            .then_some(settings.capture_sharpening);
        let false_color = settings
            .false_color
            .is_active()
            .then_some(settings.false_color);
        (false_color.is_some() || noise_reduction.is_some() || capture_sharpening.is_some())
            .then_some(Self {
                false_color,
                noise_reduction,
                capture_sharpening,
                false_color_version: FALSE_COLOR_ALGORITHM_VERSION,
                noise_reduction_version: NOISE_REDUCTION_ALGORITHM_VERSION,
                capture_sharpening_version: sharpening::CAPTURE_SHARPENING_ALGORITHM_VERSION,
            })
    }
}

impl DetailProvenance {
    /// Copy the recorded detail settings into `recipe` (inactive when `None`).
    pub fn write_settings(provenance: Option<Self>, recipe: &mut EditRecipe) {
        recipe.false_color = provenance.and_then(|p| p.false_color).unwrap_or_default();
        recipe.noise_reduction = provenance
            .and_then(|p| p.noise_reduction)
            .unwrap_or_default();
        recipe.capture_sharpening = provenance
            .and_then(|p| p.capture_sharpening)
            .unwrap_or_default();
    }
}

/// Whether any step of the detail stage has work to do for `recipe`.
#[must_use]
pub fn detail_is_active(recipe: &EditRecipe) -> bool {
    recipe.false_color.is_active()
        || recipe.noise_reduction.is_active()
        || recipe.capture_sharpening.is_active()
}
