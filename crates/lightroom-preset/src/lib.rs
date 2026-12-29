//! Lightroom presets (`.xmp` and the older `.lrtemplate`) as recipe values.
//!
//! [`read_preset`] takes the bytes of one file and returns a [`LightroomPreset`]: the recipe
//! values, which of them the preset sets, and what it holds that Rohditor has no counterpart
//! for. The conversion factors are estimates (`factors.rs`), so the result is similar to the picture in
//! Lightroom, not the same.
//!
//! The crate knows neither files nor Rohditor's own preset format.

mod convert;
mod factors;
mod left_out;
mod lrtemplate;
mod lua;
#[cfg(test)]
mod tests;
mod value;
mod xmp;

use rohditor_edit::{EditRecipe, Parameter, RecipeSection};
use thiserror::Error;

pub use left_out::LeftOut;
use value::Settings;

/// Largest file that is read. Presets are a few kilobytes; those with a stored look can have
/// some hundred.
pub const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;

/// How deep the values of a file may be nested. Masks, the deepest ones, need about 10 levels.
const MAX_DEPTH: usize = 64;

/// Why a file could not be converted.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LightroomPresetError {
    #[error("the file is larger than {MAX_FILE_BYTES} bytes")]
    TooLarge,

    #[error("the file is damaged: {0}")]
    Damaged(String),

    #[error("the file is not a Lightroom develop preset")]
    NotAPreset,

    /// It changes nothing that Rohditor has a counterpart for. Holds what it does change.
    #[error("the preset holds nothing that can be imported")]
    NothingToImport(Vec<LeftOut>),
}

/// What one Lightroom preset sets, converted.
#[derive(Debug, Clone, PartialEq)]
pub struct LightroomPreset {
    /// As written in the file, `None` when it has no name.
    pub name: Option<String>,
    /// Valid, and at its defaults wherever the preset sets nothing.
    pub recipe: EditRecipe,
    /// The sections the preset sets as a whole.
    pub sections: Vec<RecipeSection>,
    /// The single values it sets. The rest of their sections is to be left as it is in the photo.
    pub parameters: Vec<Parameter>,
    /// Black and white mode on or off, `None` if the preset does not say. The recipe has the same
    /// switch; it is apart because it is no [`Parameter`], and its section would also reset the
    /// photo's mixer.
    pub black_and_white: Option<bool>,
    /// Whether Lightroom would run its automatic tone.
    pub auto_tone: bool,
    /// What the file sets and `recipe` does not have, in the order of [`LeftOut`].
    pub left_out: Vec<LeftOut>,
}

/// A preset as either format holds it, before the conversion.
struct PresetFile {
    name: Option<String>,
    settings: Settings,
}

/// Convert the contents of an `.xmp` or `.lrtemplate` file. The contents tell which one it is.
pub fn read_preset(bytes: &[u8]) -> Result<LightroomPreset, LightroomPresetError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(LightroomPresetError::TooLarge);
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| LightroomPresetError::Damaged("it is not UTF-8 text".to_owned()))?;
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let file = if text.starts_with('<') {
        xmp::read(text)?
    } else {
        lrtemplate::read(text)?
    };
    convert::convert(file)
}
