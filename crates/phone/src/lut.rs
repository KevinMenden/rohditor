//! The LUT of a photo, from the **Shared LUTs** that the desktop puts beside the photos.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rohditor_core::LutSet;
use rohditor_edit::{EditRecipe, LutLook};
use rohditor_lut::{CubeLut, content_hash, read_cube_file, shared_lut_path};
use rohditor_sidecar::PhotoId;

/// `luts` with the LUT that `recipe` applies to the photo `id`, if it is here. A file that is damaged,
/// perhaps because the desktop's copy is still being uploaded, counts as not here.
pub(crate) fn add(luts: LutSet, id: &PhotoId, recipe: &EditRecipe) -> LutSet {
    let Some(look) = active(recipe) else {
        return luts;
    };
    match read(&path(id, look), &look.content_hash) {
        Some(lut) => luts.with_lut(look.content_hash.clone(), Arc::new(lut)),
        None => luts,
    }
}

/// The name of the LUT of `recipe` if it is not in `luts`. The photo then renders without it.
pub(crate) fn missing<'a>(luts: &LutSet, recipe: &'a EditRecipe) -> Option<&'a str> {
    active(recipe)
        .filter(|_| luts.active(recipe).is_none())
        .map(|look| look.name.as_str())
}

/// Where the LUT that `recipe` applies to the photo `id` is once it is here.
pub(crate) fn file(id: &PhotoId, recipe: &EditRecipe) -> Option<PathBuf> {
    active(recipe).map(|look| path(id, look))
}

fn active(recipe: &EditRecipe) -> Option<&LutLook> {
    recipe.lut.as_ref().filter(|look| look.is_active())
}

fn path(id: &PhotoId, look: &LutLook) -> PathBuf {
    let folder = id.path().parent().unwrap_or(Path::new(""));
    shared_lut_path(folder, &look.content_hash)
}

fn read(path: &Path, hash: &str) -> Option<CubeLut> {
    let bytes = read_cube_file(path).ok()?;
    if content_hash(&bytes) != hash {
        return None;
    }
    CubeLut::parse(&bytes).ok()
}
