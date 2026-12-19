//! The parameter catalogue: every named **Recipe** parameter an agent can read and set, as
//! `describe_parameters` and the `rohditor://parameters` resource return it, with those of a
//! **Mask layer**.

use rohditor_edit::{
    LocalParameter, PARAMETER_API_VERSION, Parameter, ParameterUnit, RecipeSection,
};
use schemars::JsonSchema;
use serde::Serialize;

/// The URI of the catalogue as an MCP resource.
pub const PARAMETERS_URI: &str = "rohditor://parameters";

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct ParameterCatalogue {
    /// Version of the parameter names and value meanings, `major.minor`. A new major version
    /// renames or removes names.
    pub api_version: String,
    pub parameters: Vec<ParameterDescription>,
    /// The sections, which `reset` takes, in the order the editor lists them.
    pub sections: Vec<SectionDescription>,
    /// The parameters of one mask layer, which `set_mask_parameters` takes. A slider that also
    /// exists for the whole photo has the same name, but its description says what the value
    /// means inside a mask: some are offsets on the photo's value or relative shifts.
    pub mask_parameters: Vec<MaskParameterDescription>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct MaskParameterDescription {
    /// The stable name, such as `light.exposure` or `mask.opacity`.
    pub name: &'static str,
    /// As for the photo's parameters.
    pub unit: &'static str,
    pub minimum: f64,
    pub maximum: f64,
    /// The value without an effect, which a new mask layer starts from.
    pub neutral: f64,
    pub description: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct ParameterDescription {
    /// The stable name, such as `light.exposure`.
    pub name: &'static str,
    /// The section it is reset with.
    #[schemars(with = "String")]
    pub section: RecipeSection,
    /// `ev` (stops), `kelvin`, `degrees`, `pixels`, `count` (whole number) or `unitless`.
    pub unit: &'static str,
    pub minimum: f64,
    pub maximum: f64,
    /// The value without an effect, where there is one.
    pub neutral: f64,
    pub description: &'static str,
    /// The parameter that must be above 0 for this one to have an effect.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depends_on: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct SectionDescription {
    /// The name `reset` takes, such as `white_balance`.
    #[schemars(with = "String")]
    pub name: RecipeSection,
    /// The editor's name for it.
    pub label: &'static str,
    /// Whether it describes the one photo (its light, lens or framing) rather than a taste,
    /// so copying it to another photo is usually wrong.
    pub photo_specific: bool,
}

impl ParameterCatalogue {
    #[must_use]
    pub fn new() -> Self {
        let (major, minor) = PARAMETER_API_VERSION;
        Self {
            api_version: format!("{major}.{minor}"),
            parameters: Parameter::all().map(ParameterDescription::new).collect(),
            sections: RecipeSection::ALL
                .into_iter()
                .map(|section| SectionDescription {
                    name: section,
                    label: section.label(),
                    photo_specific: section.is_photo_specific(),
                })
                .collect(),
            mask_parameters: (LocalParameter::ALL.into_iter())
                .map(|parameter| {
                    let range = parameter.range();
                    MaskParameterDescription {
                        name: parameter.name(),
                        unit: unit_name(parameter.unit()),
                        minimum: rounded(range.minimum),
                        maximum: rounded(range.maximum),
                        neutral: rounded(range.neutral),
                        description: parameter.description(),
                    }
                })
                .collect(),
        }
    }
}

impl Default for ParameterCatalogue {
    fn default() -> Self {
        Self::new()
    }
}

impl ParameterDescription {
    fn new(parameter: Parameter) -> Self {
        let range = parameter.range();
        Self {
            name: parameter.name(),
            section: parameter.section(),
            unit: unit_name(parameter.unit()),
            minimum: rounded(range.minimum),
            maximum: rounded(range.maximum),
            neutral: rounded(range.neutral),
            description: parameter.description(),
            depends_on: parameter.depends_on().map(Parameter::name),
        }
    }
}

const fn unit_name(unit: ParameterUnit) -> &'static str {
    match unit {
        ParameterUnit::Ev => "ev",
        ParameterUnit::Kelvin => "kelvin",
        ParameterUnit::Degrees => "degrees",
        ParameterUnit::Pixels => "pixels",
        ParameterUnit::Count => "count",
        ParameterUnit::Unitless => "unitless",
    }
}

/// A recipe value as an agent reads it: to four decimals, so that `0.3` does not come back as
/// `0.30000001192092896`.
#[must_use]
pub fn rounded(value: f32) -> f64 {
    (f64::from(value) * 1.0e4).round() / 1.0e4
}
