//! From Lightroom's settings to recipe values.

mod color;
mod curves;
mod effects;
mod parametric;
mod tone;

use rohditor_edit::{EditRecipe, Parameter, RecipeSection};

use crate::left_out::{self, LeftOut};
use crate::{LightroomPreset, LightroomPresetError, PresetFile};

/// The values converted so far, and which ones they are.
struct Draft {
    recipe: EditRecipe,
    /// An untouched recipe.
    defaults: EditRecipe,
    sections: Vec<RecipeSection>,
    parameters: Vec<Parameter>,
    black_and_white: Option<bool>,
    left_out: Vec<LeftOut>,
}

impl Draft {
    /// Set `parameter`, held within its range.
    fn set(&mut self, parameter: Parameter, value: f32) {
        let range = parameter.range();
        let value = value.clamp(range.minimum, range.maximum);
        self.recipe = parameter.with_value(&self.recipe, &self.defaults, value);
        self.parameters.push(parameter);
    }

    /// Set `parameter` to the slider's value times `factor`, from its neutral value on. Does
    /// nothing when the preset has no such slider.
    fn slide(&mut self, parameter: Parameter, slider: Option<f32>, factor: f32) {
        if let Some(slider) = slider {
            self.set(parameter, parameter.range().neutral + slider * factor);
        }
    }
}

pub(crate) fn convert(file: PresetFile) -> Result<LightroomPreset, LightroomPresetError> {
    let settings = &file.settings;
    let mut draft = Draft {
        recipe: EditRecipe::default(),
        defaults: EditRecipe::default(),
        sections: Vec::new(),
        parameters: Vec::new(),
        black_and_white: None,
        left_out: left_out::find(settings),
    };
    tone::convert(settings, &mut draft);
    curves::convert(settings, &mut draft);
    color::convert(settings, &mut draft);
    effects::convert(settings, &mut draft);

    let auto_tone = tone::asks_for_auto_tone(settings);
    let mut left_out = draft.left_out;
    left_out.sort_unstable();
    left_out.dedup();
    let covers_something = !draft.sections.is_empty()
        || !draft.parameters.is_empty()
        || draft.black_and_white.is_some();
    // A preset that puts everything back to neutral is one too, unless it is only neutral
    // because the rest was left out.
    let changes_something = auto_tone || draft.recipe != draft.defaults;
    if !(changes_something || covers_something && left_out.is_empty()) {
        return Err(LightroomPresetError::NothingToImport(left_out));
    }
    Ok(LightroomPreset {
        name: file.name,
        recipe: draft.recipe,
        sections: draft.sections,
        parameters: draft.parameters,
        black_and_white: draft.black_and_white,
        auto_tone,
        left_out,
    })
}
