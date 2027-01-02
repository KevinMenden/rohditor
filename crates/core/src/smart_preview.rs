//! What a smart preview shares with the recipe it was developed for: the hash that tells when it
//! is out of date, and the recipe of a photo without an edit.
//!
//! This module names no RAW-side crate, because the phone compares the hash too. Developing a
//! smart preview is `pipeline::smart_preview`.

use rohditor_edit::{EditRecipe, WhiteBalance};
use sha2::{Digest, Sha256};

use crate::default_recipe;

/// Version of the stages that run before a smart preview is stored. Raise it when one of them
/// changes its pixels, or the camera facts stored with them, so that existing smart previews count
/// as out of date.
///
/// One number instead of the algorithm versions themselves: those live in crates that the phone
/// does not have. A test in `pipeline::smart_preview` fails when one of them changes without it.
pub const SMART_PREVIEW_PIPELINE_VERSION: u32 = 3;

/// Hash of everything that decides a smart preview's pixels besides the RAW: the recipe sections
/// that run before area reduction, the demosaic and [`SMART_PREVIEW_PIPELINE_VERSION`]. When it
/// differs from the one in the file, the smart preview is out of date.
///
/// `demosaic` names the one that ran, which a recipe alone does not tell: the desktop passes the
/// one it would run now (`CpuPipeline::demosaic_key`), and the phone, which cannot know that, the
/// one named in the smart preview. So that the phone also notices when an edit asks for another
/// method, the recipe's own method counts too. A recipe without one hashes as it did before recipes
/// had it, which keeps the smart previews of those photos.
///
/// White balance is deliberately left out, although [`HighlightMethod::Clip`] clips to levels
/// that depend on it: otherwise every white balance edit would need a new smart preview.
///
/// [`HighlightMethod::Clip`]: rohditor_edit::HighlightMethod::Clip
#[must_use]
pub fn upstream_hash(recipe: &EditRecipe, demosaic: &str) -> [u8; 32] {
    // JSON, because the recipe is stored that way: its numbers and field names have one stable
    // spelling on every platform, unlike `std::hash`.
    let settings = (
        SMART_PREVIEW_PIPELINE_VERSION,
        demosaic,
        &recipe.raw,
        &recipe.optics,
        &recipe.false_color,
        &recipe.noise_reduction,
        &recipe.capture_sharpening,
        &recipe.defringe,
    );
    let json = match &recipe.demosaic {
        None => serde_json::to_vec(&settings),
        Some(method) => serde_json::to_vec(&(settings, method)),
    }
    .expect("recipe sections always serialize");
    Sha256::digest(json).into()
}

/// The edit that a photo without a saved one is developed with for its smart preview, and that the
/// phone shows and starts the first edit from. `starting_chroma` is the one in the smart preview.
///
/// It is the edit the desktop starts such a photo with, but with the camera's white balance by
/// name. The desktop spells it out as a temperature and tint.
#[must_use]
pub fn unedited_recipe(starting_chroma: Option<f32>) -> EditRecipe {
    let mut recipe = default_recipe(None);
    recipe.color.white_balance = WhiteBalance::AsShot;
    recipe.noise_reduction.chroma = starting_chroma.unwrap_or(0.0);
    recipe
}

#[cfg(test)]
mod tests {
    use rohditor_edit::{
        DemosaicMethod, EditRecipe, HighlightMethod, LensProfileSelection, NormalizedCropRect,
        WhiteBalance,
    };

    use super::upstream_hash;

    fn hash_after(edit: impl FnOnce(&mut EditRecipe)) -> [u8; 32] {
        let mut recipe = EditRecipe::default();
        edit(&mut recipe);
        upstream_hash(&recipe, "amaze")
    }

    #[test]
    fn settings_before_the_smart_preview_change_the_hash() {
        let mut hashes = vec![
            hash_after(|_| {}),
            upstream_hash(&EditRecipe::default(), "rcd"),
            hash_after(|recipe| recipe.raw.highlights.method = HighlightMethod::Clip),
            hash_after(|recipe| recipe.demosaic = Some(DemosaicMethod::Amaze)),
            hash_after(|recipe| recipe.demosaic = Some(DemosaicMethod::Rcd)),
            hash_after(|recipe| recipe.optics.profile = LensProfileSelection::Automatic),
            hash_after(|recipe| recipe.false_color.steps = 2),
            hash_after(|recipe| recipe.noise_reduction.luminance = 0.25),
            hash_after(|recipe| recipe.capture_sharpening.enabled = true),
            hash_after(|recipe| recipe.defringe.purple_amount = 0.5),
        ];
        let count = hashes.len();
        hashes.sort_unstable();
        hashes.dedup();
        assert_eq!(hashes.len(), count);
    }

    #[test]
    fn edits_the_phone_can_make_keep_the_hash() {
        let edited = hash_after(|recipe| {
            recipe.light.exposure_ev = 1.5;
            recipe.color.white_balance = WhiteBalance::TemperatureTint {
                temperature: 3200.0,
                tint: 10.0,
            };
            recipe.presence.clarity = 0.4;
            recipe.geometry.crop = Some(NormalizedCropRect {
                left: 0.1,
                top: 0.0,
                right: 0.9,
                bottom: 0.8,
            });
        });
        assert_eq!(edited, hash_after(|_| {}));
    }

    /// Files on disk and other builds hold these hashes. Changing a section's fields or defaults
    /// changes them, which only makes existing smart previews out of date: then update the value.
    #[test]
    fn the_hash_is_the_same_in_every_build() {
        let hex: String = hash_after(|_| {})
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(
            hex,
            "43005c71dd6b010eb93df9e3c29030470aeffb08cb9a1eaa341cc28d77c59073"
        );
    }
}
