//! One preset: a name, what it covers and the recipe values for that.

use rohditor_core::AUTO_TONE_PARAMETERS;
use rohditor_edit::{
    EditError, EditRecipe, Parameter, RecipeSection, blend_sections, copy_parameters,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::Covered;
use crate::copy_paste::unsaved_photo_recipe;
use crate::named_files::{NamedFile, NamedFileError, checked_name};

const PRESET_FORMAT_VERSION: u32 = 1;

/// Why a preset could not be created, stored or found.
#[derive(Debug, Error)]
pub enum PresetError {
    #[error("a preset must cover at least one section")]
    NoSections,

    #[error("there is no parameter named \"{0}\"")]
    UnknownParameter(String),

    #[error("preset recipe is invalid: {0}")]
    InvalidRecipe(#[from] EditError),

    #[error(transparent)]
    File(#[from] NamedFileError),
}

/// How a preset is applied to a photo's recipe.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyOptions {
    /// Which of the preset's sections to apply; `None` applies all of them.
    /// Sections the preset does not cover are ignored.
    pub sections: Option<Vec<RecipeSection>>,
    /// Blend strength in `0.0..=1.0`: 0 keeps the photo as it is, 1 takes the
    /// preset's values (see [`rohditor_edit::blend_sections`]).
    pub amount: f32,
    /// Sections the photo cannot take, for example white balance on an
    /// already demosaiced linear DNG. They are never applied.
    pub unavailable: Vec<RecipeSection>,
}

impl Default for ApplyOptions {
    fn default() -> Self {
        Self {
            sections: None,
            amount: 1.0,
            unavailable: Vec::new(),
        }
    }
}

/// A named partial recipe. Create one with [`Preset::new`]; the values it does
/// not cover are the defaults and are never applied.
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    name: String,
    /// [Normalized](Covered::normalized), never empty.
    covered: Covered,
    recipe: EditRecipe,
    auto_tone: bool,
}

impl Preset {
    /// A preset holding `sections` of `recipe` under `name`. The recipe must be
    /// valid; the name is trimmed.
    pub fn new(
        name: &str,
        recipe: &EditRecipe,
        sections: &[RecipeSection],
    ) -> Result<Self, PresetError> {
        let covered = Covered {
            sections: sections.to_vec(),
            ..Covered::default()
        };
        Self::covering(name, recipe, &covered)
    }

    /// As [`Self::new`], for a preset that also sets single values of sections and leaves the
    /// rest of these sections as it is in the photo.
    pub fn covering(
        name: &str,
        recipe: &EditRecipe,
        covered: &Covered,
    ) -> Result<Self, PresetError> {
        let name = checked_name(name)?;
        recipe.validate()?;
        let covered = covered.normalized();
        if covered == Covered::default() {
            return Err(PresetError::NoSections);
        }
        Ok(Self {
            name,
            recipe: covered.copy(&EditRecipe::default(), recipe),
            covered,
            auto_tone: false,
        })
    }

    /// The preset with **Auto tone first** on or off (see [`Self::auto_tone`]).
    #[must_use]
    pub fn with_auto_tone(mut self, auto_tone: bool) -> Self {
        self.auto_tone = auto_tone;
        self
    }

    /// Whether Auto tone runs on the photo before the preset is applied. It then decides the
    /// [`AUTO_TONE_PARAMETERS`], and the preset's own values for them are not used.
    pub fn auto_tone(&self) -> bool {
        self.auto_tone
    }

    /// What Auto tone measures for a photo with the edits `base`: the photo without the look,
    /// which is `base` with the values that `options` applies, and the
    /// [`AUTO_TONE_PARAMETERS`], at their starting values. So a look that is meant to be dark
    /// stays dark, and applying the preset again measures the same picture.
    #[must_use]
    pub fn without_look(&self, base: &EditRecipe, options: &ApplyOptions) -> EditRecipe {
        let start = unsaved_photo_recipe();
        let without = self.covered.restricted(options).copy(base, &start);
        with_auto_tone_of(&without, &start)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The sections this preset changes, as a whole or only some of their values, in the Edit
    /// panel's order.
    pub fn sections(&self) -> Vec<RecipeSection> {
        self.covered.touched_sections()
    }

    /// `base` with the preset applied. Pure: the caller owns undo and
    /// revisions. At full amount the result does not depend on how often the
    /// preset was applied before.
    ///
    /// With [`Self::auto_tone`] on, `base` must hold the result of Auto tone already (see
    /// [`with_auto_tone_of`]): its [`AUTO_TONE_PARAMETERS`] are kept, whatever the amount.
    #[must_use]
    pub fn apply(&self, base: &EditRecipe, options: &ApplyOptions) -> EditRecipe {
        let covered = self.covered.restricted(options);
        // The values it does not cover are the same on both sides, so blending keeps them.
        let full = covered.copy(base, &self.recipe);
        let look = blend_sections(base, &full, &covered.touched_sections(), options.amount);
        if self.auto_tone {
            with_auto_tone_of(&look, base)
        } else {
            look
        }
    }
}

/// `recipe` with the values that Auto tone decides taken from `toned`.
#[must_use]
pub fn with_auto_tone_of(recipe: &EditRecipe, toned: &EditRecipe) -> EditRecipe {
    copy_parameters(recipe, toned, toned, &AUTO_TONE_PARAMETERS)
}

impl NamedFile for Preset {
    const DIRECTORY: &'static str = "presets";
    /// Packs of Lightroom presets can have some hundred.
    const MAX_FILES: usize = 1024;
    const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

    fn name(&self) -> &str {
        &self.name
    }

    fn renamed(&self, name: String) -> Self {
        Self {
            name,
            ..self.clone()
        }
    }

    fn to_json(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec_pretty(&PresetFile {
            format_version: PRESET_FORMAT_VERSION,
            name: self.name.clone(),
            sections: self.covered.sections.clone(),
            parameters: (self.covered.parameters.iter())
                .map(|parameter| parameter.name().to_owned())
                .collect(),
            black_and_white_mode: self.covered.black_and_white_mode,
            recipe: self.recipe.clone(),
            auto_tone: self.auto_tone,
        })
    }

    fn from_json(json: &[u8]) -> Result<Self, String> {
        let file: PresetFile = serde_json::from_slice(json).map_err(|error| error.to_string())?;
        if file.format_version != PRESET_FORMAT_VERSION {
            return Err(format!(
                "unsupported format version {}",
                file.format_version
            ));
        }
        file.covered()
            .and_then(|covered| Self::covering(&file.name, &file.recipe, &covered))
            .map(|preset| preset.with_auto_tone(file.auto_tone))
            .map_err(|error| error.to_string())
    }
}

/// The JSON layout of one preset file.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetFile {
    format_version: u32,
    name: String,
    sections: Vec<RecipeSection>,
    /// The **Parameter names** of single values in other sections. Left out when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    parameters: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    black_and_white_mode: bool,
    recipe: EditRecipe,
    /// Left out when off, as in the files written before there was the option.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    auto_tone: bool,
}

impl PresetFile {
    fn covered(&self) -> Result<Covered, PresetError> {
        let parameter = |name: &String| {
            Parameter::from_name(name).ok_or_else(|| PresetError::UnknownParameter(name.clone()))
        };
        Ok(Covered {
            sections: self.sections.clone(),
            parameters: (self.parameters.iter())
                .map(parameter)
                .collect::<Result<_, _>>()?,
            black_and_white_mode: self.black_and_white_mode,
        })
    }
}
