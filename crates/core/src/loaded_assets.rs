//! What the app runtime loaded for recipes to use: a recipe only refers to its plugins and its
//! LUT, so the pipeline is handed them.

use std::collections::BTreeMap;
use std::sync::Arc;

use rohditor_edit::EditRecipe;
use rohditor_lut::CubeLut;

use crate::PluginSet;

/// The loaded LUTs a pipeline can apply, by the hash of their file's contents (the
/// `content_hash` of a recipe's `LutLook`).
#[derive(Debug, Clone, Default)]
pub struct LutSet {
    luts: BTreeMap<String, Arc<CubeLut>>,
}

impl LutSet {
    /// Add `lut`, whose file has the SHA-256 `content_hash` in lowercase hexadecimal.
    #[must_use]
    pub fn with_lut(mut self, content_hash: String, lut: Arc<CubeLut>) -> Self {
        self.luts.insert(content_hash, lut);
        self
    }

    /// The LUT that changes the picture of `recipe`, and its amount. `None` without one, and
    /// also when it is not in this set: the photo is then rendered without it.
    #[must_use]
    pub fn active(&self, recipe: &EditRecipe) -> Option<(&CubeLut, f32)> {
        let look = recipe.lut.as_ref().filter(|look| look.is_active())?;
        let lut = self.luts.get(&look.content_hash)?;
        Some((lut, look.amount))
    }
}

/// Everything a render needs beside the photo and its recipe.
#[derive(Debug, Clone, Default)]
pub(crate) struct LoadedAssets {
    /// Plugins the **Plugin stage** can run.
    pub(crate) plugins: PluginSet,
    pub(crate) luts: LutSet,
}
