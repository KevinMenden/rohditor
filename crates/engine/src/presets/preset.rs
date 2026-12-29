//! One preset: a name, the sections it covers and the recipe values for them.

use rohditor_core::AUTO_TONE_PARAMETERS;
use rohditor_edit::{
    EditError, EditRecipe, RecipeSection, blend_sections, copy_parameters, copy_sections,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::copy_paste::unsaved_photo_recipe;
use crate::named_files::{NamedFile, NamedFileError, checked_name};

const PRESET_FORMAT_VERSION: u32 = 1;

/// Why a preset could not be created, stored or found.
#[derive(Debug, Error)]
pub enum PresetError {
    #[error("a preset must cover at least one section")]
    NoSections,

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

/// A named partial recipe. Create one with [`Preset::new`]; the values of
/// sections it does not cover are the defaults and are never applied.
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    name: String,
    /// In the Edit panel's order, without duplicates, never empty.
    sections: Vec<RecipeSection>,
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
        let name = checked_name(name)?;
        recipe.validate()?;
        let sections = canonical_sections(sections);
        if sections.is_empty() {
            return Err(PresetError::NoSections);
        }
        Ok(Self {
            name,
            recipe: copy_sections(&EditRecipe::default(), recipe, &sections),
            sections,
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
    /// which is `base` with the sections that `options` applies, and the
    /// [`AUTO_TONE_PARAMETERS`], at their starting values. So a look that is meant to be dark
    /// stays dark, and applying the preset again measures the same picture.
    #[must_use]
    pub fn without_look(&self, base: &EditRecipe, options: &ApplyOptions) -> EditRecipe {
        let start = unsaved_photo_recipe();
        let without = copy_sections(base, &start, &self.applied_sections(options));
        with_auto_tone_of(&without, &start)
    }

    /// The preset's sections that `options` lets through.
    fn applied_sections(&self, options: &ApplyOptions) -> Vec<RecipeSection> {
        let requested = options.sections.as_deref();
        (self.sections.iter().copied())
            .filter(|section| requested.is_none_or(|requested| requested.contains(section)))
            .filter(|section| !options.unavailable.contains(section))
            .collect()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The sections this preset covers.
    pub fn sections(&self) -> &[RecipeSection] {
        &self.sections
    }

    /// `base` with the preset applied. Pure: the caller owns undo and
    /// revisions. At full amount the result does not depend on how often the
    /// preset was applied before.
    ///
    /// With [`Self::auto_tone`] on, `base` must hold the result of Auto tone already (see
    /// [`with_auto_tone_of`]): its [`AUTO_TONE_PARAMETERS`] are kept, whatever the amount.
    #[must_use]
    pub fn apply(&self, base: &EditRecipe, options: &ApplyOptions) -> EditRecipe {
        let sections = self.applied_sections(options);
        let look = blend_sections(base, &self.recipe, &sections, options.amount);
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
    const MAX_FILES: usize = 256;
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
            sections: self.sections.clone(),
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
        Self::new(&file.name, &file.recipe, &file.sections)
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
    recipe: EditRecipe,
    /// Left out when off, as in the files written before there was the option.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    auto_tone: bool,
}

fn canonical_sections(sections: &[RecipeSection]) -> Vec<RecipeSection> {
    RecipeSection::ALL
        .into_iter()
        .filter(|section| sections.contains(section))
        .collect()
}
