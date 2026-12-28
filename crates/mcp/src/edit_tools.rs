//! The tools that read and change a photo's edits by named parameter.
//!
//! Every change is a pure function from the photo's current edits to its next **Recipe**,
//! handed to [`PhotoHost::change_recipe`], which validates and keeps it. The tools that change
//! photos take several paths and answer for each photo on its own: one photo that fails does
//! not stop the others.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::{tool, tool_router};
use rohditor_core::{CancellationToken, Histogram, auto_tone};
use rohditor_edit::{
    EditRecipe, Parameter, PatchRejection, RecipeSection, apply_parameter_patch, changed_sections,
    copy_sections,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::host::{AGENT_LABEL_PREFIX, HostError, PhotoEdits, PhotoHost, PreviewVariant};
use crate::parameters::{ParameterCatalogue, rounded};
use crate::report::{EditsReport, in_effect};
use crate::server::{PhotoRequest, PhotoServer, STATS_LONG_EDGE, blocking};

/// The parameters auto tone sets.
const AUTO_TONE_PARAMETERS: [Parameter; 4] = [
    Parameter::Exposure,
    Parameter::Shadows,
    Parameter::Highlights,
    Parameter::Blacks,
];

const EDITS_CHANGED_NOTE: &str =
    "the edits changed while auto tone measured the photo, so it was left as it was; run it again";
const WHITE_BALANCE_EDITS_CHANGED_NOTE: &str = "the edits changed while auto white balance measured the photo, so its white balance was left as it was; run it again";
const NO_MIDTONES_NOTE: &str = "the photo has no midtones to measure, so it was left as it was";
const NO_NEUTRAL_NOTE: &str = "the photo has no neutral to measure a white balance from (too little of it is unclipped, not black and not strongly colored), so its white balance was left as it was";

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetParametersRequest {
    /// The photos to change, as `list_photos` returns them.
    pub paths: Vec<String>,
    /// Parameter names (see `describe_parameters`) and their changes. A number is the new
    /// value; `{"add": x}` changes the current value by x, so `{"light.exposure": {"add":
    /// 0.3}}` brightens by 0.3 stops. Values are clamped to the parameter's range.
    pub parameters: BTreeMap<String, ParameterChange>,
}

/// A change of one parameter.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ParameterChange {
    /// The new value.
    To(f32),
    /// An amount added to the current value.
    By { add: f32 },
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ResetRequest {
    /// The photos to reset, as `list_photos` returns them.
    pub paths: Vec<String>,
    /// The sections to restore to the photo's defaults, by the names `describe_parameters`
    /// lists, such as `tone` or `white_balance`. The other sections are kept.
    #[schemars(with = "Vec<String>")]
    pub sections: Vec<RecipeSection>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AutoAdjustRequest {
    /// The photos, as `list_photos` returns them.
    pub paths: Vec<String>,
    /// Set the white balance from the photo's scene, as the editor's Auto link in the White
    /// balance section does. Default false: it leaves the photo's balance alone.
    #[serde(default)]
    pub white_balance: bool,
    /// Set exposure, shadows, highlights and blacks from the photo's histogram, as the
    /// editor's Auto button does. Default true. Runs after the white balance, so that it
    /// measures the photo with it.
    #[serde(default = "enabled")]
    pub tone: bool,
}

const fn enabled() -> bool {
    true
}

/// What a tool did to each photo, in the order they were given.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct PhotoResults<T> {
    pub photos: Vec<PhotoResult<T>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct PhotoResult<T> {
    pub path: String,
    #[serde(flatten)]
    pub outcome: Option<T>,
    /// Why this photo was left as it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct SetOutcome {
    /// Whether the edits changed and were saved.
    pub changed: bool,
    /// The value of each parameter set, after the change.
    pub values: BTreeMap<String, f64>,
    /// Parameters that got another value than asked: clamped to their range, rounded to a
    /// whole count, or pulled along by the other end of a defringe hue range.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub adjusted: Vec<String>,
    /// Parameters set that have no effect in these edits (see `in_effect` of `get_edits`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub no_effect: Vec<String>,
    /// Entries left out: an unknown name, or a value that is not a finite number.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignored: Vec<IgnoredEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct IgnoredEntry {
    pub name: String,
    pub reason: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct ResetOutcome {
    /// Whether the edits changed and were saved.
    pub changed: bool,
    /// The sections that still differ from the photo's defaults.
    #[schemars(with = "Vec<String>")]
    pub changed_sections: Vec<RecipeSection>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct AutoAdjustOutcome {
    /// Whether the edits changed and were saved.
    pub changed: bool,
    /// What auto tone sets (exposure, shadows, highlights and blacks) and what auto white
    /// balance sets (`white-balance.temperature` and `white-balance.tint`), after the change.
    pub values: BTreeMap<String, f64>,
    /// Why something stayed as it was: the photo had nothing to measure, or the edits changed
    /// while it was measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl AutoAdjustOutcome {
    /// Add what the next step of an auto adjust did.
    fn then(mut self, next: Self) -> Self {
        self.changed |= next.changed;
        self.values.extend(next.values);
        self.note = match (self.note, next.note) {
            (Some(first), Some(second)) => Some(format!("{first}; {second}")),
            (first, second) => first.or(second),
        };
        self
    }
}

#[tool_router(router = edit_tools, vis = "pub(crate)")]
impl PhotoServer {
    /// List every named edit parameter: its name, section, unit, range, neutral value and
    /// what it does. The names are what `get_edits` reports and `set_parameters` takes. Also
    /// lists the sections that `reset` restores. The same list is the resource
    /// `rohditor://parameters`.
    #[tool(annotations(read_only_hint = true))]
    async fn describe_parameters(&self) -> Json<ParameterCatalogue> {
        Json(ParameterCatalogue::new())
    }

    /// Read a photo's edits: every named parameter with its value, default, range and whether
    /// it is changed and in effect; the sections changed; and summaries of the edits that are
    /// not single numbers (white balance mode, profiles, curves, crop, lens, masks, plugins).
    /// The first call on a photo develops it, which takes a few seconds.
    #[tool(annotations(read_only_hint = true))]
    async fn get_edits(
        &self,
        Parameters(request): Parameters<PhotoRequest>,
    ) -> Result<Json<EditsReport>, String> {
        let host = Arc::clone(&self.host);
        let edits = blocking(move |cancel| host.edits(Path::new(&request.path), cancel)).await?;
        Ok(Json(EditsReport::new(&edits)))
    }

    /// Set named parameters (see `describe_parameters`) on one or more photos, each to a new
    /// value or by a relative amount, and save the edits. Returns each photo's new values and
    /// the entries it adjusted or ignored. Unknown names are ignored; a request with no known
    /// name is refused.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn set_parameters(
        &self,
        Parameters(request): Parameters<SetParametersRequest>,
    ) -> Result<Json<PhotoResults<SetOutcome>>, String> {
        check_paths(&request.paths)?;
        if !request
            .parameters
            .keys()
            .any(|name| Parameter::from_name(name).is_some())
        {
            let names: Vec<_> = request.parameters.keys().map(String::as_str).collect();
            return Err(format!(
                "no known parameter to set (asked for: {}); describe_parameters lists them",
                names.join(", ")
            ));
        }
        let host = Arc::clone(&self.host);
        let results = blocking(move |cancel| {
            each_photo(&request.paths, cancel, |path| {
                set_on_photo(host.as_ref(), path, &request.parameters, cancel)
            })
        })
        .await?;
        Ok(Json(results))
    }

    /// Restore chosen sections (see `describe_parameters`) of one or more photos to the
    /// photo's defaults, and save the edits. The other sections are kept.
    #[tool(annotations(open_world_hint = false))]
    async fn reset(
        &self,
        Parameters(request): Parameters<ResetRequest>,
    ) -> Result<Json<PhotoResults<ResetOutcome>>, String> {
        check_paths(&request.paths)?;
        if request.sections.is_empty() {
            return Err("sections is empty: name the sections to reset".to_owned());
        }
        let host = Arc::clone(&self.host);
        let results = blocking(move |cancel| {
            each_photo(&request.paths, cancel, |path| {
                let sections = &request.sections;
                let label = reset_label(sections);
                let result = host.change_recipe(
                    path,
                    &label,
                    &mut |edits| copy_sections(edits.recipe(), &edits.defaults, sections),
                    cancel,
                )?;
                let edits = &result.edits;
                let outcome = ResetOutcome {
                    changed: result.changed,
                    changed_sections: changed_sections(edits.recipe(), &edits.defaults),
                };
                Ok((display(edits), outcome))
            })
        })
        .await?;
        Ok(Json(results))
    }

    /// Adjust one or more photos automatically, as the editor's Auto buttons do. Auto tone
    /// (the default) sets exposure, shadows, highlights and blacks from the photo's
    /// histogram, taking its other edits into account. With `white_balance` it first sets
    /// the white balance from the photo's scene (a gray-world estimate that leaves out
    /// clipped, black and strongly colored pixels, and corrects a scene that is mostly one
    /// color only a little). Saves the edits. Each photo is developed, a few seconds each.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn auto_adjust(
        &self,
        Parameters(request): Parameters<AutoAdjustRequest>,
    ) -> Result<Json<PhotoResults<AutoAdjustOutcome>>, String> {
        check_paths(&request.paths)?;
        if !request.white_balance && !request.tone {
            return Err("nothing to adjust: set white_balance or tone".to_owned());
        }
        let host = Arc::clone(&self.host);
        let results = blocking(move |cancel| {
            each_photo(&request.paths, cancel, |path| {
                auto_adjust_photo(host.as_ref(), path, &request, cancel)
            })
        })
        .await?;
        Ok(Json(results))
    }
}

pub(crate) fn check_paths(paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        Err("paths is empty: name at least one photo".to_owned())
    } else {
        Ok(())
    }
}

/// Run `work` on each photo in turn. A photo's error is reported with it, and the next photo
/// still runs; a cancelled call stops.
pub(crate) fn each_photo<T>(
    paths: &[String],
    cancel: &CancellationToken,
    mut work: impl FnMut(&Path) -> Result<(String, T), HostError>,
) -> Result<PhotoResults<T>, HostError> {
    let mut photos = Vec::with_capacity(paths.len());
    for path in paths {
        if cancel.is_cancelled() {
            return Err(HostError::Cancelled);
        }
        photos.push(match work(Path::new(path)) {
            Ok((path, outcome)) => PhotoResult {
                path,
                outcome: Some(outcome),
                error: None,
            },
            Err(HostError::Cancelled) => return Err(HostError::Cancelled),
            Err(error) => PhotoResult {
                path: path.clone(),
                outcome: None,
                error: Some(error.to_string()),
            },
        });
    }
    Ok(PhotoResults { photos })
}

fn set_on_photo(
    host: &dyn PhotoHost,
    path: &Path,
    changes: &BTreeMap<String, ParameterChange>,
    cancel: &CancellationToken,
) -> Result<(String, SetOutcome), HostError> {
    let label = set_parameters_label(changes);
    let mut patch = None;
    let mut change = |edits: &PhotoEdits| {
        let (recipe, applied) = apply_changes(edits, changes);
        patch = Some(applied);
        recipe
    };
    let result = host.change_recipe(path, &label, &mut change, cancel)?;
    let applied = patch.unwrap_or_default();
    let edits = &result.edits;
    let (recipe, defaults) = (edits.recipe(), &edits.defaults);
    let mut outcome = SetOutcome {
        changed: result.changed,
        values: BTreeMap::new(),
        adjusted: Vec::new(),
        no_effect: Vec::new(),
        ignored: applied.ignored,
    };
    for (parameter, target) in applied.targets {
        let name = parameter.name().to_owned();
        let value = parameter.get(recipe, defaults);
        let range = parameter.range();
        if (value - target).abs() > (range.maximum - range.minimum) * 1.0e-5 {
            outcome.adjusted.push(name.clone());
        }
        if !in_effect(parameter, recipe, defaults) {
            outcome.no_effect.push(name.clone());
        }
        outcome.values.insert(name, rounded(value));
    }
    Ok((display(edits), outcome))
}

fn set_parameters_label(changes: &BTreeMap<String, ParameterChange>) -> String {
    let known: Vec<String> = changes
        .keys()
        .filter(|name| Parameter::from_name(name).is_some())
        .map(|name| {
            let short = name.split_once('.').map_or(name.as_str(), |(_, rest)| rest);
            short.replace(['.', '-'], " ")
        })
        .collect();
    match known.as_slice() {
        [] => format!("{AGENT_LABEL_PREFIX}edit"),
        [one] => format!("{AGENT_LABEL_PREFIX}set {one}"),
        [first, second] => format!("{AGENT_LABEL_PREFIX}set {first}, {second}"),
        many => format!("{AGENT_LABEL_PREFIX}set {} parameters", many.len()),
    }
}

fn reset_label(sections: &[RecipeSection]) -> String {
    match sections {
        [one] => format!("{AGENT_LABEL_PREFIX}reset {}", one.label().to_lowercase()),
        many => format!("{AGENT_LABEL_PREFIX}reset {} sections", many.len()),
    }
}

/// What a patch asked of one photo.
#[derive(Debug, Default)]
struct AppliedChanges {
    /// Each parameter set and the value asked for it.
    targets: Vec<(Parameter, f32)>,
    ignored: Vec<IgnoredEntry>,
}

/// The photo's recipe with `changes` applied. A relative change starts from the current
/// value, so the patch is absolute when applied.
fn apply_changes(
    edits: &PhotoEdits,
    changes: &BTreeMap<String, ParameterChange>,
) -> (EditRecipe, AppliedChanges) {
    let (recipe, defaults) = (edits.recipe(), &edits.defaults);
    let patch: Vec<(&str, f32)> = (changes.iter())
        .map(|(name, &change)| {
            let value = match change {
                ParameterChange::To(value) => value,
                ParameterChange::By { add } => Parameter::from_name(name)
                    .map_or(add, |parameter| parameter.get(recipe, defaults) + add),
            };
            (name.as_str(), value)
        })
        .collect();
    let patched = apply_parameter_patch(recipe, defaults, patch.iter().copied());
    let targets = (patch.iter())
        .filter(|(_, value)| value.is_finite())
        .filter_map(|&(name, value)| Some((Parameter::from_name(name)?, value)))
        .collect();
    let ignored = (patched.rejected.into_iter())
        .map(|entry| IgnoredEntry {
            name: entry.name,
            reason: match entry.reason {
                PatchRejection::UnknownName => "no parameter has this name",
                PatchRejection::NotFinite => "the value is not a finite number",
            },
        })
        .collect();
    (patched.recipe, AppliedChanges { targets, ignored })
}

/// The steps `request` asks for, white balance first: the tone is measured on the render
/// with it.
fn auto_adjust_photo(
    host: &dyn PhotoHost,
    path: &Path,
    request: &AutoAdjustRequest,
    cancel: &CancellationToken,
) -> Result<(String, AutoAdjustOutcome), HostError> {
    let mut outcome = AutoAdjustOutcome {
        changed: false,
        values: BTreeMap::new(),
        note: None,
    };
    let mut shown = None;
    if request.white_balance {
        let (path, step) = auto_white_balance_photo(host, path, cancel)?;
        shown = Some(path);
        outcome = outcome.then(step);
    }
    if request.tone {
        let (path, step) = auto_tone_photo(host, path, cancel)?;
        shown = Some(path);
        outcome = outcome.then(step);
    }
    let shown = shown.unwrap_or_else(|| path.display().to_string());
    Ok((shown, outcome))
}

fn auto_white_balance_photo(
    host: &dyn PhotoHost,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<(String, AutoAdjustOutcome), HostError> {
    // As for auto tone, the estimate belongs to the recipe it was made for.
    let measured = host.edits(path, cancel)?;
    let balance = host.auto_white_balance(path, cancel)?;
    let mut note = balance.is_none().then(|| NO_NEUTRAL_NOTE.to_owned());
    let mut change = |edits: &PhotoEdits| {
        let Some(balance) = balance else {
            return edits.recipe().clone();
        };
        if edits.recipe() != measured.recipe() {
            note = Some(WHITE_BALANCE_EDITS_CHANGED_NOTE.to_owned());
            return edits.recipe().clone();
        }
        let mut next = edits.recipe().clone();
        next.color.white_balance = balance;
        next
    };
    let label = format!("{AGENT_LABEL_PREFIX}auto white balance");
    let result = host.change_recipe(path, &label, &mut change, cancel)?;
    let edits = &result.edits;
    let values = [Parameter::Temperature, Parameter::Tint]
        .into_iter()
        .map(|parameter| {
            let value = parameter.get(edits.recipe(), &edits.defaults);
            (parameter.name().to_owned(), rounded(value))
        })
        .collect();
    Ok((
        display(edits),
        AutoAdjustOutcome {
            changed: result.changed,
            values,
            note,
        },
    ))
}

fn auto_tone_photo(
    host: &dyn PhotoHost,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<(String, AutoAdjustOutcome), HostError> {
    // Auto tone is worked out from the histogram of the recipe it is applied to. The render
    // and the change are separate steps, so a recipe changed in between (by another call, or
    // by the editor) is left as it is rather than given values for a histogram it no longer has.
    let measured = host.edits(path, cancel)?;
    let rendered = host.render(path, PreviewVariant::Edited, STATS_LONG_EDGE, cancel)?;
    let histogram = Histogram::from_display_rgb8(&rendered.image);
    let luts = host.luts(measured.recipe());
    let mut note = None;
    let mut change = |edits: &PhotoEdits| {
        if edits.recipe() != measured.recipe() {
            note = Some(EDITS_CHANGED_NOTE.to_owned());
            return edits.recipe().clone();
        }
        // Worked out with the camera look of the render, which the edit itself may not hold and
        // does not get here.
        let mut shown = edits.recipe().clone();
        (shown.rendering.camera_tone).clone_from(&rendered.camera_tone);
        let Some(mut next) = auto_tone(&shown, &histogram, &luts) else {
            note = Some(NO_MIDTONES_NOTE.to_owned());
            return edits.recipe().clone();
        };
        (next.rendering.camera_tone).clone_from(&edits.recipe().rendering.camera_tone);
        next
    };
    let label = format!("{AGENT_LABEL_PREFIX}auto tone");
    let result = host.change_recipe(path, &label, &mut change, cancel)?;
    let edits = &result.edits;
    let values = (AUTO_TONE_PARAMETERS.into_iter())
        .map(|parameter| {
            let value = parameter.get(edits.recipe(), &edits.defaults);
            (parameter.name().to_owned(), rounded(value))
        })
        .collect();
    Ok((
        display(edits),
        AutoAdjustOutcome {
            changed: result.changed,
            values,
            note,
        },
    ))
}

pub(crate) fn display(edits: &PhotoEdits) -> String {
    edits.path().display().to_string()
}
