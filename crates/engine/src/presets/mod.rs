//! Named presets: partial recipes saved as files and applied to a photo.
//!
//! A preset covers some [`rohditor_edit::RecipeSection`]s, or only single values of
//! them ([`Covered`]). Applying one is a
//! pure function from the photo's recipe to a new recipe ([`Preset::apply`]);
//! the caller records it as one undo step. Presets live in one JSON file each
//! in a `presets` folder inside the configuration directory the application
//! passes in (see [`PresetStore`]). Enabled plugins can also bundle read-only presets
//! ([`PackPreset`]).
//!
//! A preset can ask for Auto tone first ([`Preset::auto_tone`]). That has to measure the photo,
//! which [`batch`] does in the background, for one photo or for many.

pub mod batch;
mod covered;
mod lightroom;
mod pack;
mod preset;
#[cfg(test)]
mod tests;

pub use covered::Covered;
pub use lightroom::{ImportedPreset, LightroomImport, RefusedFile};
pub(crate) use pack::register as register_pack;
pub use pack::{PackListing, PackPreset};
pub use preset::{ApplyOptions, Preset, PresetError, with_auto_tone_of};

use crate::named_files::NamedFiles;

/// The saved presets, loaded from `<config directory>/presets`.
pub type PresetStore = NamedFiles<Preset>;

impl PresetStore {
    pub fn presets(&self) -> &[Preset] {
        self.items()
    }
}
