use serde::{Deserialize, Serialize};

/// The demosaic method an edit asks for. A recipe without one follows the app's default.
///
/// This names the method only; the algorithms are in `rohditor-demosaic`, which this crate and the
/// phone app do not have. `rohditor-core` maps between the two. The serialized names are the stable
/// names of the algorithms there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
}

impl DemosaicMethod {
    /// Every method, in the order menus list them.
    pub const ALL: [Self; 4] = [Self::MalvarHeCutler, Self::Rcd, Self::Amaze, Self::Neural];

    /// The method's name for a person.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::MalvarHeCutler => "Malvar-He-Cutler",
            Self::Rcd => "RCD",
            Self::Amaze => "AMaZE",
            Self::Neural => "Neural",
        }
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

    #[test]
    fn a_method_survives_a_round_trip_and_older_recipes_have_none() {
        for method in DemosaicMethod::ALL {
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
        let blend = |base, preset, amount| {
            let section = [RecipeSection::Demosaic];
            blend_sections(&recipe(base), &recipe(preset), &section, amount).demosaic
        };
        let (rcd, neural) = (Some(DemosaicMethod::Rcd), Some(DemosaicMethod::Neural));
        for (base, preset) in [(rcd, neural), (None, neural), (rcd, None)] {
            assert_eq!(blend(base, preset, 0.4), base);
            assert_eq!(blend(base, preset, 0.5), preset);
        }
    }
}
