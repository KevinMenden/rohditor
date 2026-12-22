//! The developed copies that mask layers with their own noise reduction, moiré suppression or
//! sharpening blend in: which ones a recipe needs, and which one a layer uses. The pipeline
//! develops them (`pipeline::local_detail`).

use std::mem::size_of;
use std::sync::Arc;

use rohditor_edit::{DetailSettings, EditRecipe, MaskLayer};
use rohditor_image::LinearRgbImage;

use super::DetailProvenance;

/// One copy of the image developed with other detail settings, at the size and in the color
/// space of the `DemosaicedBase` it belongs to.
#[derive(Debug, Clone)]
pub struct LocalDetailImage {
    provenance: Option<DetailProvenance>,
    image: Arc<LinearRgbImage<f32>>,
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
            image: Arc::new(image),
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        self.image.data().len().saturating_mul(size_of::<f32>())
    }
}

/// The detail settings `recipe` needs a developed copy for: those of its active layers, without
/// duplicates and without settings that do the same as the global ones.
#[must_use]
pub fn local_detail_variants(recipe: &EditRecipe) -> Vec<DetailSettings> {
    let global = recipe.detail_settings();
    let global_work = DetailProvenance::for_settings(global);
    let mut variants = Vec::new();
    let mut seen = Vec::new();
    for layer in recipe.local.layers.iter().filter(|layer| layer.is_active()) {
        if layer.settings.detail.is_neutral() {
            continue;
        }
        let settings = global.with_local(layer.settings.detail);
        let work = DetailProvenance::for_settings(settings);
        if work != global_work && !seen.contains(&work) {
            seen.push(work);
            variants.push(settings);
        }
    }
    variants
}

/// The copy `layer` blends in, if it has any.
pub(crate) fn image_for_layer(
    images: &[LocalDetailImage],
    recipe: &EditRecipe,
    layer: &MaskLayer,
) -> Option<Arc<LinearRgbImage<f32>>> {
    if layer.settings.detail.is_neutral() {
        return None;
    }
    let work =
        DetailProvenance::for_settings(recipe.detail_settings().with_local(layer.settings.detail));
    images
        .iter()
        .find(|image| image.provenance == work)
        .map(|image| Arc::clone(&image.image))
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
