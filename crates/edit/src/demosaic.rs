use serde::{Deserialize, Serialize};

use crate::EditError;
use crate::validation::{check_content_hash, check_name};

/// The demosaic method an edit asks for. A recipe without one follows the app's default.
///
/// This names the method only; the algorithms are in `rohditor-demosaic`, which this crate and the
/// phone app do not have. `rohditor-core` maps between the two. The serialized names are the stable
/// names of the algorithms there.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DemosaicMethod {
    #[serde(rename = "mhc")]
    MalvarHeCutler,
    #[serde(rename = "rcd")]
    Rcd,
    #[serde(rename = "amaze")]
    Amaze,
    /// The active neural model. Without one, the photo is developed with a classic method, and the
    /// recipe keeps asking for this one.
    #[serde(rename = "neural")]
    Neural,
    /// One neural model, whichever is active. Without it, as for [`Self::Neural`].
    #[serde(rename = "neural_model")]
    NeuralModel(NeuralModel),
}

/// A neural demosaic model that an edit names. Like a LUT it is found by its content, so a renamed
/// file is still the same model, and a retrained one of the same name is not.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NeuralModel {
    /// What the model was called when it was chosen, to show it also where it is not installed.
    pub name: String,
    /// SHA-256 that identifies the model, in lowercase hexadecimal.
    pub content_hash: String,
}

impl NeuralModel {
    fn validate(&self) -> Result<(), EditError> {
        check_name("demosaic.neural_model.name", &self.name)?;
        check_content_hash("demosaic.neural_model.content_hash", &self.content_hash)
    }
}

impl DemosaicMethod {
    /// Every method but the single neural models, in the order menus list them.
    pub const ALL: [Self; 4] = [Self::MalvarHeCutler, Self::Rcd, Self::Amaze, Self::Neural];

    /// The method's name for a person.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::MalvarHeCutler => "Malvar-He-Cutler",
            Self::Rcd => "RCD",
            Self::Amaze => "AMaZE",
            Self::Neural => "Neural",
            Self::NeuralModel(model) => &model.name,
        }
    }

    /// Whether a neural model develops the photo, the active or a named one.
    #[must_use]
    pub const fn is_neural(&self) -> bool {
        matches!(self, Self::Neural | Self::NeuralModel(_))
    }

    /// The neural model it names, if it names one.
    #[must_use]
    pub const fn neural_model(&self) -> Option<&NeuralModel> {
        match self {
            Self::NeuralModel(model) => Some(model),
            _ => None,
        }
    }

    pub(crate) fn validate(&self) -> Result<(), EditError> {
        self.neural_model().map_or(Ok(()), NeuralModel::validate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EDIT_RECIPE_SCHEMA_VERSION, EditRecipe, RecipeSection, blend_sections};

    fn recipe(demosaic: Option<DemosaicMethod>) -> EditRecipe {
        EditRecipe {
            demosaic,
            ..EditRecipe::default()
        }
    }

    fn model(digit: &str) -> DemosaicMethod {
        DemosaicMethod::NeuralModel(NeuralModel {
            name: format!("Model {digit}"),
            content_hash: digit.repeat(64),
        })
    }

    #[test]
    fn a_named_model_is_checked_and_stored_with_its_name() {
        let named = recipe(Some(model("a")));
        assert_eq!(named.validate(), Ok(()));
        let json = serde_json::to_value(&named).expect("serialize");
        assert_eq!(json["demosaic"]["neural_model"]["name"], "Model a");
        for (name, content_hash) in [("", "a".repeat(64)), ("x", "A".repeat(64))] {
            let broken = DemosaicMethod::NeuralModel(NeuralModel {
                name: name.to_owned(),
                content_hash,
            });
            assert!(recipe(Some(broken)).validate().is_err());
        }
    }

    #[test]
    fn a_method_survives_a_round_trip_and_older_recipes_have_none() {
        for method in DemosaicMethod::ALL.into_iter().chain([model("a")]) {
            let recipe = recipe(Some(method));
            let json = serde_json::to_string(&recipe).expect("serialize");
            assert_eq!(
                serde_json::from_str::<EditRecipe>(&json).expect("deserialize"),
                recipe
            );
        }
        let older = r#"{"schema_version": 32, "light": {}, "color": {}, "geometry": {}}"#;
        let older: EditRecipe = serde_json::from_str(older).expect("previous schema");
        assert_eq!(older.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(older.demosaic, None);
    }

    #[test]
    fn a_blend_switches_at_half_strength_also_to_the_app_default() {
        let blend = |base: &Option<_>, preset: &Option<_>, amount| {
            let section = [RecipeSection::Demosaic];
            blend_sections(
                &recipe(base.clone()),
                &recipe(preset.clone()),
                &section,
                amount,
            )
            .demosaic
        };
        let (rcd, neural) = (&Some(DemosaicMethod::Rcd), &Some(model("b")));
        for (base, preset) in [(rcd, neural), (&None, neural), (rcd, &None)] {
            assert_eq!(blend(base, preset, 0.4), *base);
            assert_eq!(blend(base, preset, 0.5), *preset);
        }
    }
}
