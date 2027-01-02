//! What `get_edits` returns: every named parameter with its value, and summaries of the
//! edits that are not single numbers (white balance mode, curves, crop, masks, plugins, ...).

use std::collections::BTreeMap;

use rohditor_core::demosaic_algorithm;
use rohditor_edit::{
    CameraProfileSelection, CurveChannel, DemosaicMethod, EditRecipe, HighlightMethod,
    LensCorrection, LensProfileSelection, LocalParameter, MaskLayer, Parameter, RecipeSection,
    ToneCurve, WhiteBalance, changed_sections,
};
use schemars::JsonSchema;
use serde::Serialize;

use crate::host::PhotoEdits;
use crate::parameters::rounded;

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct EditsReport {
    pub path: String,
    /// Whether the photo has saved edits. Without them every value is its default.
    pub edited: bool,
    /// The sections that differ from the photo's defaults, which `reset` restores.
    #[schemars(with = "Vec<String>")]
    pub changed_sections: Vec<RecipeSection>,
    pub parameters: Vec<ParameterValue>,
    /// The edits that are not single numbers.
    pub other: OtherEdits,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct ParameterValue {
    pub name: &'static str,
    pub value: f64,
    /// The photo's default: what a reset restores. Not always neutral: the white balance is
    /// the camera's As Shot one and noise reduction follows the photo's noise.
    pub default: f64,
    pub minimum: f64,
    pub maximum: f64,
    /// Whether the value differs from the default.
    pub changed: bool,
    /// Whether the value has an effect now: false for a highlight threshold of a method not
    /// selected, for a parameter whose `depends_on` parameter is 0, or for a color parameter
    /// that black and white mode leaves out.
    pub in_effect: bool,
}

/// A 3D LUT from a `.cube` file, applied after every color adjustment.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct LutSummary {
    pub name: String,
    /// From 0 (not applied) to 1.
    pub amount: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct OtherEdits {
    /// `as_shot`, `temperature_tint` (set through `white-balance.temperature` and `.tint`) or
    /// `manual_multipliers`.
    pub white_balance_mode: &'static str,
    /// The camera profile: `Automatic` (the decoder's matrix) or an installed profile's name.
    pub camera_profile: String,
    /// The base tone and color rendering.
    pub rendering_profile: &'static str,
    /// Whether these edits hold the look that the Matched rendering fits to this photo's camera
    /// JPEG. Without it, previews, statistics and exports fit it when they render.
    pub fitted_camera_look: bool,
    /// Whether black and white mode is on. The `color.black-and-white` amounts then take the
    /// place of saturation, vibrance and the color mixer. No parameter switches it.
    pub black_and_white: bool,
    /// The LUT of the photo, whether or not it is installed; absent without one. No parameter
    /// changes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lut: Option<LutSummary>,
    /// The highlight reconstruction method: `clip`, `off` or `opposed`.
    pub highlight_method: &'static str,
    /// The demosaic the edit names: `mhc`, `rcd`, `amaze` or `neural` (without a loaded neural
    /// model, AMaZE is used instead); absent when it follows the app's setting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub demosaic: Option<&'static str>,
    /// The neural model the edit names, when `demosaic` is `neural` and it does not follow the one
    /// chosen in the app. Without this model AMaZE is used instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub neural_model: Option<String>,
    /// The points of the luminance tone curve, as `[input, output]` from 0 to 1; absent when
    /// it is a straight line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone_curve: Option<Vec<[f64; 2]>>,
    /// The RGB channels (`red`, `green`, `blue`) that have a curve of their own.
    pub channel_curves: Vec<&'static str>,
    pub geometry: GeometrySummary,
    pub lens: LensSummary,
    /// The mask layers, in the order they apply, each with its own local adjustments.
    pub masks: Vec<MaskSummary>,
    /// How many spot heal and clone spots there are.
    pub retouch_spots: usize,
    /// The plugin adjustments, in the order they run.
    pub plugins: Vec<PluginSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct GeometrySummary {
    /// The crop as fractions of the oriented photo; absent when uncropped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop: Option<CropSummary>,
    /// The orientation chosen in place of the camera's, such as `rotate90`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orientation_override: Option<serde_json::Value>,
    pub straighten_degrees: f64,
    /// Perspective correction, -1 to 1 each.
    pub keystone_vertical: f64,
    pub keystone_horizontal: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct CropSummary {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct LensSummary {
    /// `off`, `automatic`, `embedded` or `lensfun`.
    pub profile: &'static str,
    /// The Lensfun profile, when one is chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lensfun_profile: Option<String>,
    /// The corrections switched on, as far as the profile has them.
    pub corrections: Vec<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct MaskSummary {
    /// What `set_mask_parameters`, `set_mask_inverted`, `remove_mask` and `render_preview` take
    /// to name this layer.
    pub id: u32,
    pub name: String,
    pub enabled: bool,
    /// What the mask is built from, such as `Linear gradient`, `Sky` (an AI mask), or
    /// `Subject (inverted)`.
    pub components: Vec<String>,
    /// The mask parameters (see `describe_parameters`) that are not neutral, with their
    /// values: the layer's adjustments, and its opacity when below 1.
    pub parameters: BTreeMap<&'static str, f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct PluginSummary {
    pub plugin_id: String,
    pub contribution: String,
    pub plugin_version: String,
    pub enabled: bool,
    /// The plugin's own parameter values.
    pub params: serde_json::Value,
}

impl EditsReport {
    #[must_use]
    pub fn new(edits: &PhotoEdits) -> Self {
        let (recipe, defaults) = (edits.recipe(), &edits.defaults);
        Self {
            path: edits.path().display().to_string(),
            edited: edits.saved.is_some(),
            changed_sections: changed_sections(recipe, defaults),
            parameters: Parameter::all()
                .map(|parameter| ParameterValue::new(parameter, recipe, defaults))
                .collect(),
            other: OtherEdits::new(recipe),
        }
    }
}

impl ParameterValue {
    fn new(parameter: Parameter, recipe: &EditRecipe, defaults: &EditRecipe) -> Self {
        let range = parameter.range();
        Self {
            name: parameter.name(),
            value: rounded(parameter.get(recipe, defaults)),
            default: rounded(parameter.get(defaults, defaults)),
            minimum: rounded(range.minimum),
            maximum: rounded(range.maximum),
            changed: parameter.is_changed(recipe, defaults),
            in_effect: in_effect(parameter, recipe, defaults),
        }
    }
}

/// Whether `parameter` changes anything in `recipe`.
pub fn in_effect(parameter: Parameter, recipe: &EditRecipe, defaults: &EditRecipe) -> bool {
    parameter.applies(recipe) && parameter.has_effect(recipe, defaults)
}

impl OtherEdits {
    fn new(recipe: &EditRecipe) -> Self {
        let light = &recipe.light;
        Self {
            white_balance_mode: match recipe.color.white_balance {
                WhiteBalance::AsShot => "as_shot",
                WhiteBalance::TemperatureTint { .. } => "temperature_tint",
                WhiteBalance::ManualMultipliers { .. } => "manual_multipliers",
            },
            camera_profile: match &recipe.color.camera_profile {
                CameraProfileSelection::Automatic => "Automatic".to_owned(),
                CameraProfileSelection::Matrix(profile) => profile.name.clone(),
            },
            rendering_profile: recipe.rendering.profile.display_name(),
            fitted_camera_look: recipe.rendering.camera_tone.is_some(),
            black_and_white: recipe.color.black_and_white.enabled,
            lut: recipe.lut.as_ref().map(|lut| LutSummary {
                name: lut.name.clone(),
                amount: rounded(lut.amount),
            }),
            highlight_method: match recipe.raw.highlights.method {
                HighlightMethod::Clip => "clip",
                HighlightMethod::Off => "off",
                HighlightMethod::Opposed => "opposed",
            },
            demosaic: (recipe.demosaic.as_ref())
                .map(|method| demosaic_algorithm(method).stable_name()),
            neural_model: (recipe.demosaic.as_ref())
                .and_then(DemosaicMethod::neural_model)
                .map(|model| model.name.clone()),
            tone_curve: curve_points(&light.tone_curve),
            channel_curves: CurveChannel::ALL
                .into_iter()
                .filter(|&channel| !light.channel_curves.curve(channel).is_identity())
                .map(|channel| match channel {
                    CurveChannel::Red => "red",
                    CurveChannel::Green => "green",
                    CurveChannel::Blue => "blue",
                })
                .collect(),
            geometry: GeometrySummary::new(recipe),
            lens: LensSummary::new(recipe),
            masks: recipe.local.layers.iter().map(MaskSummary::new).collect(),
            retouch_spots: recipe.retouch.spots.len(),
            plugins: (recipe.plugins.iter())
                .map(|plugin| PluginSummary {
                    plugin_id: plugin.plugin_id.clone(),
                    contribution: plugin.contribution.clone(),
                    plugin_version: plugin.plugin_version.clone(),
                    enabled: plugin.enabled,
                    params: serde_json::to_value(&plugin.params).unwrap_or_default(),
                })
                .collect(),
        }
    }
}

fn curve_points(curve: &ToneCurve) -> Option<Vec<[f64; 2]>> {
    (!curve.is_identity()).then(|| {
        (curve.points.iter())
            .map(|&[input, output]| [rounded(input), rounded(output)])
            .collect()
    })
}

impl MaskSummary {
    fn new(layer: &MaskLayer) -> Self {
        Self {
            id: layer.id,
            name: layer.name.clone(),
            enabled: layer.enabled,
            components: (layer.components.iter())
                .map(|component| {
                    let label = component.shape.label();
                    if component.invert {
                        format!("{label} (inverted)")
                    } else {
                        label.to_owned()
                    }
                })
                .collect(),
            parameters: (LocalParameter::ALL.into_iter())
                .filter(|parameter| parameter.is_changed(layer))
                .map(|parameter| (parameter.name(), rounded(parameter.get(layer))))
                .collect(),
        }
    }
}

impl GeometrySummary {
    fn new(recipe: &EditRecipe) -> Self {
        let geometry = &recipe.geometry;
        let round = |value: f64| (value * 1.0e4).round() / 1.0e4;
        Self {
            crop: geometry.crop.map(|crop| CropSummary {
                left: round(crop.left),
                top: round(crop.top),
                right: round(crop.right),
                bottom: round(crop.bottom),
            }),
            orientation_override: (geometry.orientation_override)
                .and_then(|orientation| serde_json::to_value(orientation).ok()),
            straighten_degrees: round(geometry.straighten_degrees),
            keystone_vertical: round(geometry.keystone.vertical),
            keystone_horizontal: round(geometry.keystone.horizontal),
        }
    }
}

impl LensSummary {
    fn new(recipe: &EditRecipe) -> Self {
        let optics = &recipe.optics;
        let (profile, lensfun_profile) = match &optics.profile {
            LensProfileSelection::Off => ("off", None),
            LensProfileSelection::Automatic => ("automatic", None),
            LensProfileSelection::Embedded => ("embedded", None),
            LensProfileSelection::Lensfun { profile_id } => ("lensfun", Some(profile_id.clone())),
        };
        let corrections = if matches!(optics.profile, LensProfileSelection::Off) {
            Vec::new()
        } else {
            (LensCorrection::ALL.into_iter())
                .filter(|correction| correction.is_on(optics))
                .map(LensCorrection::label)
                .collect()
        };
        Self {
            profile,
            lensfun_profile,
            corrections,
        }
    }
}
