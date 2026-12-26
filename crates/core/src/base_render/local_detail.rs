//! The developed copies that mask layers with their own noise reduction, moiré suppression or
//! sharpening blend in: which ones a recipe needs, and which one a layer uses. The pipeline
//! develops them (`pipeline::local_detail`).

use std::sync::Arc;

use rohditor_edit::{DetailSettings, EditRecipe, MaskLayer};
#[cfg(feature = "raw")]
use rohditor_image::LinearRgbImage;

use super::DetailProvenance;
use super::detail_pixels::DetailPixels;

/// One copy of the image developed with other detail settings, at the size and in the color
/// space of the `DemosaicedBase` it belongs to.
#[derive(Debug, Clone)]
pub struct LocalDetailImage {
    provenance: Option<DetailProvenance>,
    pixels: Arc<DetailPixels>,
}

impl LocalDetailImage {
    /// Wraps `image`, developed with the detail steps of `provenance`.
    #[cfg(feature = "raw")]
    pub(crate) fn from_parts(
        provenance: Option<DetailProvenance>,
        image: LinearRgbImage<f32>,
    ) -> Self {
        Self {
            provenance,
            pixels: Arc::new(DetailPixels::Full(image)),
        }
    }

    /// This copy in half the memory, rounded to 16-bit floats.
    #[cfg(feature = "raw")]
    pub(crate) fn into_half(self) -> Result<Self, crate::PipelineError> {
        let pixels = match Arc::try_unwrap(self.pixels) {
            Ok(pixels) => Arc::new(pixels.into_half()?),
            // Halving pixels that somebody else keeps would only add to them.
            Err(shared) => shared,
        };
        Ok(Self { pixels, ..self })
    }

    #[cfg(all(test, feature = "raw"))]
    pub(crate) fn pixels(&self) -> &DetailPixels {
        &self.pixels
    }

    pub(crate) fn bytes(&self) -> usize {
        self.pixels.bytes()
    }
}

/// The detail settings `recipe` needs a developed copy for: those of its active layers, without
/// duplicates and without settings that do the same as the global ones.
#[must_use]
pub fn local_detail_variants(recipe: &EditRecipe) -> Vec<DetailSettings> {
    let mut variants = Vec::new();
    let mut seen = Vec::new();
    for layer in recipe.local.layers.iter().filter(|layer| layer.is_active()) {
        let Some(settings) = settings_for_layer(recipe, layer) else {
            continue;
        };
        let work = DetailProvenance::for_settings(settings);
        if !seen.contains(&work) {
            seen.push(work);
            variants.push(settings);
        }
    }
    variants
}

/// Which of [`local_detail_variants`] the active `layer` blends in, as an index; `None` if it
/// needs no copy.
#[must_use]
pub fn local_detail_variant_index(recipe: &EditRecipe, layer: &MaskLayer) -> Option<usize> {
    let work = DetailProvenance::for_settings(settings_for_layer(recipe, layer)?);
    local_detail_variants(recipe)
        .into_iter()
        .position(|settings| DetailProvenance::for_settings(settings) == work)
}

/// The detail settings of the copy `layer` blends in, or `None` if they do the same as the
/// global ones.
fn settings_for_layer(recipe: &EditRecipe, layer: &MaskLayer) -> Option<DetailSettings> {
    if layer.settings.detail.is_neutral() {
        return None;
    }
    let global = recipe.detail_settings();
    let settings = global.with_local(layer.settings.detail);
    (DetailProvenance::for_settings(settings) != DetailProvenance::for_settings(global))
        .then_some(settings)
}

/// The copy `layer` blends in, if it has any.
pub(crate) fn image_for_layer(
    images: &[LocalDetailImage],
    recipe: &EditRecipe,
    layer: &MaskLayer,
) -> Option<Arc<DetailPixels>> {
    let work = DetailProvenance::for_settings(settings_for_layer(recipe, layer)?);
    images
        .iter()
        .find(|image| image.provenance == work)
        .map(|image| Arc::clone(&image.pixels))
}

/// Whether `images` are exactly the copies `recipe` needs.
pub(crate) fn matches_recipe(images: &[LocalDetailImage], recipe: &EditRecipe) -> bool {
    let variants = local_detail_variants(recipe);
    variants.len() == images.len()
        && variants.into_iter().all(|settings| {
            let work = DetailProvenance::for_settings(settings);
            images.iter().any(|image| image.provenance == work)
        })
}

pub(crate) fn images_bytes(images: &[LocalDetailImage]) -> usize {
    images
        .iter()
        .fold(0, |bytes, image| bytes.saturating_add(image.bytes()))
}

#[cfg(test)]
mod tests {
    use rohditor_edit::{LinearGradient, MaskComponent, MaskMode, MaskPoint, MaskShape};

    use super::*;

    fn layer(luminance_noise: f32) -> MaskLayer {
        let mut layer = MaskLayer {
            refine: Default::default(),
            id: 0,
            name: String::new(),
            enabled: true,
            opacity: 1.0,
            components: vec![MaskComponent {
                mode: MaskMode::Add,
                invert: false,
                shape: MaskShape::Linear(LinearGradient {
                    start: MaskPoint { x: 0.0, y: 0.0 },
                    end: MaskPoint { x: 1.0, y: 0.0 },
                }),
            }],
            settings: Default::default(),
        };
        layer.settings.detail.luminance_noise = luminance_noise;
        layer
    }

    #[test]
    fn layers_with_the_same_work_share_a_variant() {
        let mut recipe = EditRecipe::default();
        recipe.noise_reduction.luminance = 0.0;
        // Neutral, two that share, one that changes nothing (there is no noise reduction to take
        // away), and one of its own.
        recipe.local.layers = [0.0, 0.5, 0.5, -0.3, 0.8].map(layer).into();
        let index = |i: usize| local_detail_variant_index(&recipe, &recipe.local.layers[i]);
        assert_eq!(local_detail_variants(&recipe).len(), 2);
        assert_eq!(
            [0, 1, 2, 3, 4].map(index),
            [None, Some(0), Some(0), None, Some(1)]
        );
    }
}
