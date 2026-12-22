//! The tools that make local edits: add an **AI mask** as a new **Mask layer**, set its named
//! parameters, and remove a layer.
//!
//! Like the other edit tools, every change goes through [`PhotoHost::change_recipe`] as one step
//! (one undo step in the desktop app). `get_edits` lists the mask layers, and `render_preview`
//! with `mask_layer` shows what one covers.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::{tool, tool_router};
use rohditor_core::{CancellationToken, is_effectively_empty};
use rohditor_edit::{
    AiMaskKind, EditRecipe, LocalParameter, MaskLayer, PatchRejection, RasterMask,
    apply_local_parameter_patch,
};
use rohditor_engine::tools::{LayerEdit, add_ai_mask, ai_mask_room};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::edit_tools::{IgnoredEntry, ParameterChange, SetOutcome, display};
use crate::host::{AGENT_LABEL_PREFIX, HostError, PhotoEdits, PhotoHost};
use crate::parameters::rounded;
use crate::server::{PhotoServer, blocking};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AddMaskRequest {
    /// The photo, as `list_photos` returns it.
    pub path: String,
    /// What the mask selects: `subject` (the photo's main subject, such as a person or an
    /// animal) or `sky`.
    pub kind: MaskKind,
}

/// The AI masks an agent can add.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MaskKind {
    Subject,
    Sky,
}

impl MaskKind {
    const fn ai(self) -> AiMaskKind {
        match self {
            Self::Subject => AiMaskKind::Subject,
            Self::Sky => AiMaskKind::Sky,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct AddedMask {
    pub path: String,
    /// The new mask layer's id, which `set_mask_parameters`, `set_mask_inverted`, `remove_mask`
    /// and `render_preview` take.
    pub layer: u32,
    /// Its name, as the editor lists it.
    pub name: String,
    /// The share of the photo the mask selects (at half strength or more), in percent.
    pub coverage_percent: f64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetMaskParametersRequest {
    /// The photo, as `list_photos` returns it.
    pub path: String,
    /// The mask layer's id, from `add_mask` or `get_edits`.
    pub layer: u32,
    /// Mask parameter names (`mask_parameters` of `describe_parameters`) and their changes. A
    /// number is the new value; `{"add": x}` changes the current value by x, so
    /// `{"light.exposure": -0.7}` darkens what the mask covers by 0.7 stops. Values are
    /// clamped to the parameter's range.
    pub parameters: BTreeMap<String, ParameterChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct MaskParametersSet {
    pub path: String,
    pub layer: u32,
    #[serde(flatten)]
    pub outcome: SetOutcome,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetMaskInvertedRequest {
    /// The photo, as `list_photos` returns it.
    pub path: String,
    /// The mask layer's id, from `add_mask` or `get_edits`.
    pub layer: u32,
    /// `true` to select what is outside the mask component, `false` to select what is inside.
    pub inverted: bool,
    /// The 0-based component index within the mask layer. May be omitted when the layer has a
    /// single component (such as an AI mask).
    #[serde(default)]
    pub component: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct MaskInverted {
    pub path: String,
    pub layer: u32,
    pub component: usize,
    pub inverted: bool,
    pub changed: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RemoveMaskRequest {
    /// The photo, as `list_photos` returns it.
    pub path: String,
    /// The mask layer's id, from `add_mask` or `get_edits`.
    pub layer: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct RemovedMask {
    pub path: String,
    /// The removed mask layer's id.
    pub layer: u32,
    /// The removed mask layer's name, as the editor listed it.
    pub name: String,
    /// The number of mask layers left on the photo.
    pub remaining: usize,
}

#[tool_router(router = mask_tools, vis = "pub(crate)")]
impl PhotoServer {
    /// Add an AI mask to a photo as a new mask layer, with no adjustments yet: `subject` finds
    /// the main subject, `sky` the sky. A segmentation model looks at the photo, which takes a
    /// few seconds. Returns the layer's id for `set_mask_parameters` and `set_mask_inverted`, and
    /// how much of the photo the mask covers; check it with `render_preview` and `mask_layer`.
    /// To mask everything outside it (for example the background around a subject), invert the
    /// layer with `set_mask_inverted`. Refused when the model finds nothing or is not installed
    /// (the user downloads it in Rohditor's Settings).
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn add_mask(
        &self,
        Parameters(request): Parameters<AddMaskRequest>,
    ) -> Result<Json<AddedMask>, String> {
        let host = Arc::clone(&self.host);
        let kind = request.kind.ai();
        let added = blocking(move |cancel| {
            add_mask_to(host.as_ref(), Path::new(&request.path), kind, cancel)
        })
        .await?;
        Ok(Json(added))
    }

    /// Set named parameters of one mask layer of a photo, each to a new value or by a relative
    /// amount, and save the edits. They change the photo only where the mask covers it. The
    /// names are the `mask_parameters` of `describe_parameters`: the local sliders (exposure,
    /// contrast, temperature, saturation, clarity, ...), the mask's opacity and its edge
    /// refinement. Unknown names are ignored; a request with no known name is refused.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn set_mask_parameters(
        &self,
        Parameters(request): Parameters<SetMaskParametersRequest>,
    ) -> Result<Json<MaskParametersSet>, String> {
        if !(request.parameters.keys()).any(|name| LocalParameter::from_name(name).is_some()) {
            let names: Vec<_> = request.parameters.keys().map(String::as_str).collect();
            return Err(format!(
                "no known mask parameter to set (asked for: {}); describe_parameters lists them \
                 under mask_parameters",
                names.join(", ")
            ));
        }
        let host = Arc::clone(&self.host);
        let set =
            blocking(move |cancel| set_layer_parameters(host.as_ref(), &request, cancel)).await?;
        Ok(Json(set))
    }

    /// Invert or un-invert a mask layer component so it selects what is outside the shape
    /// instead of inside (for example, inverting a Subject mask selects the background). For a
    /// single-component layer, `component` may be omitted.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn set_mask_inverted(
        &self,
        Parameters(request): Parameters<SetMaskInvertedRequest>,
    ) -> Result<Json<MaskInverted>, String> {
        let host = Arc::clone(&self.host);
        let inverted =
            blocking(move |cancel| invert_layer(host.as_ref(), &request, cancel)).await?;
        Ok(Json(inverted))
    }

    /// Remove a whole mask layer and its adjustments from a photo. Only remove a mask you added
    /// yourself or that the user explicitly asked you to remove. Returns the removed layer's id
    /// and name and how many mask layers remain.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn remove_mask(
        &self,
        Parameters(request): Parameters<RemoveMaskRequest>,
    ) -> Result<Json<RemovedMask>, String> {
        let host = Arc::clone(&self.host);
        let removed = blocking(move |cancel| remove_layer(host.as_ref(), &request, cancel)).await?;
        Ok(Json(removed))
    }
}

fn add_mask_to(
    host: &dyn PhotoHost,
    path: &Path,
    kind: AiMaskKind,
    cancel: &CancellationToken,
) -> Result<AddedMask, HostError> {
    // Checked first, so that the model does not run for a mask that would not fit.
    let edits = host.edits(path, cancel)?;
    let refused = |reason: String| HostError::InvalidRecipe {
        path: edits.path.clone(),
        reason,
    };
    ai_mask_room(edits.recipe()).map_err(|limit| refused(limit.to_string()))?;
    let raster = host.find_ai_mask(path, kind, cancel)?;
    if is_effectively_empty(&raster) {
        return Err(HostError::Mask {
            reason: format!(
                "the model found no {} in this photo",
                kind.label().to_lowercase()
            ),
        });
    }
    let coverage_percent = coverage(&raster);
    let mut added = None;
    let mut limit = None;
    let mut change = |edits: &PhotoEdits| match add_ai_mask(edits.recipe(), raster.clone()) {
        Ok((next, layer)) => {
            added = Some(layer);
            next
        }
        Err(reached) => {
            limit = Some(reached);
            edits.recipe().clone()
        }
    };
    let label = format!(
        "{AGENT_LABEL_PREFIX}add {} mask",
        kind.label().to_lowercase()
    );
    let result = host.change_recipe(path, &label, &mut change, cancel)?;
    if let Some(limit) = limit {
        return Err(refused(limit.to_string()));
    }
    let layer = added
        .and_then(|id| result.edits.recipe().local.layer(id))
        .ok_or_else(|| HostError::Mask {
            reason: "the mask layer was not kept".to_owned(),
        })?;
    Ok(AddedMask {
        path: display(&result.edits),
        layer: layer.id,
        name: layer.name.clone(),
        coverage_percent,
    })
}

/// The share of `raster` selected at half strength or more, in percent, to a tenth.
fn coverage(raster: &RasterMask) -> f64 {
    let selected = raster.alpha.iter().filter(|&&alpha| alpha >= 128).count();
    let share = selected as f64 / raster.alpha.len().max(1) as f64;
    (share * 1000.0).round() / 10.0
}

fn set_layer_parameters(
    host: &dyn PhotoHost,
    request: &SetMaskParametersRequest,
    cancel: &CancellationToken,
) -> Result<MaskParametersSet, HostError> {
    let path = Path::new(&request.path);
    let id = request.layer;
    let mut patched = None;
    let mut change = |edits: &PhotoEdits| {
        let recipe = edits.recipe();
        let Some(patch) = patch_layer(recipe, id, &request.parameters) else {
            return recipe.clone();
        };
        let next = patch.recipe.clone();
        patched = Some(patch);
        next
    };
    let result = host.change_recipe(path, &label(&request.parameters), &mut change, cancel)?;
    let no_layer = || HostError::NoMaskLayer {
        path: result.edits.path.clone(),
        layer: id,
    };
    let patch = patched.ok_or_else(no_layer)?;
    let layer = result.edits.recipe().local.layer(id).ok_or_else(no_layer)?;
    let mut outcome = SetOutcome {
        changed: result.changed,
        values: BTreeMap::new(),
        adjusted: Vec::new(),
        no_effect: Vec::new(),
        ignored: patch.ignored,
    };
    for (parameter, target) in patch.targets {
        let name = parameter.name().to_owned();
        let value = parameter.get(layer);
        let range = parameter.range();
        if (value - target).abs() > (range.maximum - range.minimum) * 1.0e-5 {
            outcome.adjusted.push(name.clone());
        }
        if !has_effect(parameter, layer) {
            outcome.no_effect.push(name.clone());
        }
        outcome.values.insert(name, rounded(value));
    }
    Ok(MaskParametersSet {
        path: display(&result.edits),
        layer: id,
        outcome,
    })
}

/// A mask layer patch, with what it asked for.
struct LayerPatch {
    recipe: EditRecipe,
    /// Each parameter set and the value asked for it.
    targets: Vec<(LocalParameter, f32)>,
    ignored: Vec<IgnoredEntry>,
}

/// `recipe` with `changes` applied to layer `id`; `None` without such a layer. A relative
/// change starts from the layer's current value.
fn patch_layer(
    recipe: &EditRecipe,
    id: u32,
    changes: &BTreeMap<String, ParameterChange>,
) -> Option<LayerPatch> {
    let layer = recipe.local.layer(id)?;
    let patch: Vec<(&str, f32)> = (changes.iter())
        .map(|(name, &change)| {
            let value = match change {
                ParameterChange::To(value) => value,
                ParameterChange::By { add } => LocalParameter::from_name(name)
                    .map_or(add, |parameter| parameter.get(layer) + add),
            };
            (name.as_str(), value)
        })
        .collect();
    let patched = apply_local_parameter_patch(recipe, id, patch.iter().copied())?;
    let targets = (patch.iter())
        .filter(|(_, value)| value.is_finite())
        .filter_map(|&(name, value)| Some((LocalParameter::from_name(name)?, value)))
        .collect();
    let ignored = (patched.rejected.into_iter())
        .map(|entry| IgnoredEntry {
            name: entry.name,
            reason: match entry.reason {
                PatchRejection::UnknownName => "no mask parameter has this name",
                PatchRejection::NotFinite => "the value is not a finite number",
            },
        })
        .collect();
    Some(LayerPatch {
        recipe: patched.recipe,
        targets,
        ignored,
    })
}

/// Whether `parameter` changes anything in `layer`: nothing does in a hidden layer, and only
/// the opacity itself in a transparent one.
fn has_effect(parameter: LocalParameter, layer: &MaskLayer) -> bool {
    layer.enabled && (layer.opacity > 0.0 || parameter == LocalParameter::Opacity)
}

fn invert_layer(
    host: &dyn PhotoHost,
    request: &SetMaskInvertedRequest,
    cancel: &CancellationToken,
) -> Result<MaskInverted, HostError> {
    let path = Path::new(&request.path);
    let id = request.layer;
    let mut target_component = None;
    let mut failure: Option<HostError> = None;
    let mut change = |edits: &PhotoEdits| {
        let recipe = edits.recipe();
        let Some(layer) = recipe.local.layer(id) else {
            failure = Some(HostError::NoMaskLayer {
                path: edits.path.clone(),
                layer: id,
            });
            return recipe.clone();
        };
        let component = match request.component {
            Some(index) if index < layer.components.len() => index,
            Some(index) => {
                failure = Some(HostError::InvalidRecipe {
                    path: edits.path.clone(),
                    reason: format!(
                        "mask layer {id} has {} component(s), no component {index}",
                        layer.components.len()
                    ),
                });
                return recipe.clone();
            }
            None if layer.components.len() == 1 => 0,
            None => {
                failure = Some(HostError::InvalidRecipe {
                    path: edits.path.clone(),
                    reason: format!(
                        "mask layer {id} has {} components; pass the 0-based component index to invert",
                        layer.components.len()
                    ),
                });
                return recipe.clone();
            }
        };
        target_component = Some(component);
        let edit = LayerEdit::ComponentInvert {
            component,
            invert: request.inverted,
        };
        edit.apply(recipe, id).unwrap_or_else(|| recipe.clone())
    };
    let label = if request.inverted {
        format!("{AGENT_LABEL_PREFIX}invert mask")
    } else {
        format!("{AGENT_LABEL_PREFIX}uninvert mask")
    };
    let result = host.change_recipe(path, &label, &mut change, cancel)?;
    if let Some(error) = failure {
        return Err(error);
    }
    let component = target_component.ok_or_else(|| HostError::NoMaskLayer {
        path: result.edits.path.clone(),
        layer: id,
    })?;
    Ok(MaskInverted {
        path: display(&result.edits),
        layer: id,
        component,
        inverted: request.inverted,
        changed: result.changed,
    })
}

fn remove_layer(
    host: &dyn PhotoHost,
    request: &RemoveMaskRequest,
    cancel: &CancellationToken,
) -> Result<RemovedMask, HostError> {
    let path = Path::new(&request.path);
    let id = request.layer;
    let mut removed = None;
    let mut change = |edits: &PhotoEdits| {
        // A live host can retry after a concurrent edit; do not keep a layer from an earlier try.
        removed = None;
        let recipe = edits.recipe();
        let mut next = recipe.clone();
        removed = next.local.remove_layer(id);
        if removed.is_some() {
            next
        } else {
            recipe.clone()
        }
    };
    let label = format!("{AGENT_LABEL_PREFIX}remove mask");
    let result = host.change_recipe(path, &label, &mut change, cancel)?;
    let no_layer = || HostError::NoMaskLayer {
        path: result.edits.path.clone(),
        layer: id,
    };
    let layer = removed.ok_or_else(no_layer)?;
    Ok(RemovedMask {
        path: display(&result.edits),
        layer: id,
        name: layer.name,
        remaining: result.edits.recipe().local.layers.len(),
    })
}

/// The undo label: `Agent: set mask exposure`.
fn label(changes: &BTreeMap<String, ParameterChange>) -> String {
    let known: Vec<String> = (changes.keys())
        .filter(|name| LocalParameter::from_name(name).is_some())
        .map(|name| {
            let short = name.split_once('.').map_or(name.as_str(), |(_, rest)| rest);
            short.replace(['.', '-'], " ")
        })
        .collect();
    match known.as_slice() {
        [one] => format!("{AGENT_LABEL_PREFIX}set mask {one}"),
        [first, second] => format!("{AGENT_LABEL_PREFIX}set mask {first}, {second}"),
        many => format!("{AGENT_LABEL_PREFIX}set {} mask parameters", many.len()),
    }
}
