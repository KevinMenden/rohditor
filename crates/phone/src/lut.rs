//! The LUT of a photo, from the **Shared LUTs** that the desktop puts beside the photos.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rohditor_core::LutSet;
use rohditor_edit::{EditRecipe, LutLook};
use rohditor_lut::{CubeLut, content_hash, read_cube_file, shared_lut_path};
use rohditor_sidecar::PhotoId;

/// What a photo's edit needs beside the recipe.
pub(crate) struct PhotoLut {
    /// Holds the LUT if it is here.
    pub(crate) set: LutSet,
    /// The name of the LUT if it is not. The photo then renders without it.
    pub(crate) missing: Option<String>,
}

impl PhotoLut {
    /// Read the LUT that `recipe` applies to the photo `id`. A file that is damaged, perhaps because
    /// the desktop's copy is still being uploaded, counts as missing.
    pub(crate) fn load(id: &PhotoId, recipe: &EditRecipe) -> Self {
        let mut set = LutSet::default();
        let Some(look) = active(recipe) else {
            return Self { set, missing: None };
        };
        let lut = read(&path(id, look), &look.content_hash);
        let missing = lut.is_none().then(|| look.name.clone());
        if let Some(lut) = lut {
            set = set.with_lut(look.content_hash.clone(), Arc::new(lut));
        }
        Self { set, missing }
    }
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
