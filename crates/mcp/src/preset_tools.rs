//! The tools that move a look between photos: copy settings from one photo to others, and list,
//! apply and save **Presets**.
//!
//! Copying and applying are the engine's own operations ([`CopiedSettings`], [`Preset::apply`]),
//! handed to [`PhotoHost::change_recipe`] like every other change, so each photo is validated,
//! saved and answered for on its own.

use std::path::Path;
use std::sync::Arc;

use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::{tool, tool_router};
use rohditor_edit::{RecipeSection, changed_sections};
use rohditor_engine::auto_tone::MeasuredTone;
use rohditor_engine::copy_paste::CopiedSettings;
use rohditor_engine::presets::{ApplyOptions, Preset};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::edit_tools::{
    EDITS_CHANGED_NOTE, PhotoResult, check_paths, display, each_photo, measure_tone,
};
use crate::host::{
    AGENT_LABEL_PREFIX, HostError, ListedPreset, PhotoEdits, PhotoHost, PresetListing,
};
use crate::server::{PhotoServer, blocking};

const NO_TONE_NOTE: &str =
    "the photo has no midtones to measure, so it got the look and kept its own tone";

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CopySettingsRequest {
    /// The photo to copy from, as `list_photos` returns it.
    pub from: String,
    /// The photos to copy to.
    pub to: Vec<String>,
    /// The sections to copy, by the names `describe_parameters` lists. Defaults to every
    /// section that is not `photo_specific`: the look, without the photo's white balance,
    /// profile, lens, crop, masks or retouching.
    #[serde(default)]
    #[schemars(with = "Option<Vec<String>>")]
    pub sections: Option<Vec<RecipeSection>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ApplyPresetRequest {
    /// The photos to apply the preset to, as `list_photos` returns them.
    pub paths: Vec<String>,
    /// The preset's `id`, as `list_presets` returns it.
    pub preset: String,
    /// How much of the preset to apply, 0 to 1 (the default): 0 keeps the photo as it is, 1
    /// takes the preset's values, 0.5 goes halfway.
    #[serde(default)]
    pub amount: Option<f32>,
    /// Only these of the preset's sections. Defaults to all it covers.
    #[serde(default)]
    #[schemars(with = "Option<Vec<String>>")]
    pub sections: Option<Vec<RecipeSection>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SavePresetRequest {
    /// The photo whose edits to save, as `list_photos` returns it.
    pub path: String,
    /// The new preset's name. A preset of the same name (ignoring case and punctuation) must
    /// not exist.
    pub name: String,
    /// The sections to save. Defaults to the sections the photo changed, except the
    /// `photo_specific` ones.
    #[serde(default)]
    #[schemars(with = "Option<Vec<String>>")]
    pub sections: Option<Vec<RecipeSection>>,
}

/// The presets, as `list_presets` returns them.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct PresetList {
    pub presets: Vec<PresetSummary>,
    /// Preset files that could not be read, and why.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct PresetSummary {
    /// What `apply_preset` takes: the name of a user preset, or the key of a preset from a
    /// plugin's preset pack.
    pub id: String,
    pub name: String,
    /// The sections the preset changes; it leaves the others alone. A preset imported from
    /// Lightroom can set only some values of a section and leaves the rest of it as it is.
    #[schemars(with = "Vec<String>")]
    pub sections: Vec<RecipeSection>,
    /// Whether auto tone runs on each photo first: it then decides exposure, shadows,
    /// highlights and blacks, and the preset adds the rest.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub auto_tone_first: bool,
    /// The plugin whose preset pack it is from. Such a preset is read-only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
}

impl PresetSummary {
    fn new(listed: &ListedPreset) -> Self {
        Self {
            id: listed.id.clone(),
            name: listed.preset.name().to_owned(),
            sections: listed.preset.sections(),
            auto_tone_first: listed.preset.auto_tone(),
            plugin: listed.plugin.clone(),
        }
    }
}

/// What `copy_settings` or `apply_preset` did.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct SettingsApplied {
    /// The sections that were copied or applied.
    #[schemars(with = "Vec<String>")]
    pub sections: Vec<RecipeSection>,
    /// Each photo, in the order given.
    pub photos: Vec<PhotoResult<Applied>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct Applied {
    /// Whether the edits changed and were saved; `false` when the photo already had these
    /// settings.
    pub changed: bool,
    /// Why the photo, or its tone, was left as it was: its edits changed while auto tone
    /// measured it, or it had nothing to measure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[tool_router(router = preset_tools, vis = "pub(crate)")]
impl PhotoServer {
    /// Copy chosen sections of one photo's edits to other photos, as the editor's Copy and
    /// Paste Settings do, and save them. The other sections of each photo are kept. Without
    /// `sections` it copies the look and leaves what belongs to each photo (white balance,
    /// profile, lens, crop, masks, retouching); exposure is part of `tone` and is copied too,
    /// so correct it per photo afterwards.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn copy_settings(
        &self,
        Parameters(request): Parameters<CopySettingsRequest>,
    ) -> Result<Json<SettingsApplied>, String> {
        check_paths(&request.to)?;
        let sections = request
            .sections
            .unwrap_or_else(CopiedSettings::default_sections);
        check_sections(&sections)?;
        let host = Arc::clone(&self.host);
        let applied = blocking(move |cancel| {
            let source = host.edits(Path::new(&request.from), cancel)?;
            let from = source.path();
            let copied =
                CopiedSettings::new(&from, source.recipe(), &sections).map_err(|error| {
                    HostError::failed("could not copy the settings of", &from, error)
                })?;
            let photos = each_photo(&request.to, cancel, |path| {
                let options = ApplyOptions::default();
                let result = host.change_recipe(
                    path,
                    &format!("{AGENT_LABEL_PREFIX}copy settings"),
                    &mut |edits| copied.apply(edits.recipe(), &options),
                    cancel,
                )?;
                let changed = result.changed;
                let applied = Applied {
                    changed,
                    note: None,
                };
                Ok((display(&result.edits), applied))
            })?;
            Ok(SettingsApplied {
                sections: copied.sections(),
                photos: photos.photos,
            })
        })
        .await?;
        Ok(Json(applied))
    }

    /// List the user's presets and those of the enabled plugins' preset packs, each with the
    /// sections it sets. `apply_preset` takes a preset's `id`.
    #[tool(annotations(read_only_hint = true))]
    async fn list_presets(&self) -> Result<Json<PresetList>, String> {
        let host = Arc::clone(&self.host);
        let listing = blocking(move |_| host.presets()).await?;
        Ok(Json(PresetList {
            presets: listing.presets.iter().map(PresetSummary::new).collect(),
            warnings: listing.warnings,
        }))
    }

    /// Apply a preset (see `list_presets`) to one or more photos at an amount from 0 to 1, and
    /// save the edits. Only the preset's sections change. The amount blends from the photo's
    /// current values, so applying at 0.5 twice goes three quarters of the way; at 1 a second
    /// application changes nothing. A preset with `auto_tone_first` develops each photo, a few
    /// seconds each, and sets its exposure, shadows, highlights and blacks from the photo itself,
    /// whatever the amount, and also when `sections` leaves out Tone.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn apply_preset(
        &self,
        Parameters(request): Parameters<ApplyPresetRequest>,
    ) -> Result<Json<SettingsApplied>, String> {
        check_paths(&request.paths)?;
        check_amount(request.amount)?;
        let lister = Arc::clone(&self.host);
        let listing = blocking(move |_| lister.presets()).await?;
        let preset = find_preset(&listing, &request.preset)?;
        let label = format!("{AGENT_LABEL_PREFIX}apply preset {}", preset.name());
        let applied = apply_to_photos(
            &self.host,
            preset,
            label,
            request.paths,
            request.amount,
            request.sections,
        )
        .await?;
        Ok(Json(applied))
    }

    /// Save chosen sections of a photo's edits as a new user preset, which then shows in the
    /// editor's presets and in `list_presets`. An existing preset is never replaced.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn save_preset(
        &self,
        Parameters(request): Parameters<SavePresetRequest>,
    ) -> Result<Json<PresetSummary>, String> {
        if request.sections.as_ref().is_some_and(Vec::is_empty) {
            return Err("sections is empty: name the sections to save".to_owned());
        }
        let host = Arc::clone(&self.host);
        let preset = blocking(move |cancel| {
            let edits = host.edits(Path::new(&request.path), cancel)?;
            let sections = request.sections.unwrap_or_else(|| {
                let mut sections = changed_sections(edits.recipe(), &edits.defaults);
                sections.retain(|section| !section.is_photo_specific());
                sections
            });
            if sections.is_empty() {
                return Err(HostError::PresetNotSaved {
                    name: request.name.clone(),
                    reason: "the photo has no edits outside its photo-specific sections; \
                        name the sections to save"
                        .to_owned(),
                });
            }
            let preset =
                Preset::new(&request.name, edits.recipe(), &sections).map_err(|error| {
                    HostError::PresetNotSaved {
                        name: request.name.clone(),
                        reason: error.to_string(),
                    }
                })?;
            host.save_preset(preset.clone())?;
            Ok(preset)
        })
        .await?;
        Ok(Json(PresetSummary {
            id: preset.name().to_owned(),
            name: preset.name().to_owned(),
            sections: preset.sections(),
            auto_tone_first: preset.auto_tone(),
            plugin: None,
        }))
    }
}

/// `amount` as an apply amount: 0 to 1, and 1 when not given.
pub(crate) fn check_amount(amount: Option<f32>) -> Result<f32, String> {
    let amount = amount.unwrap_or(1.0);
    if (0.0..=1.0).contains(&amount) {
        Ok(amount)
    } else {
        Err(format!("amount must be 0 to 1, not {amount}"))
    }
}

/// Apply `preset` to the photos at `paths` at `amount`, limited to `sections` when given, and
/// save each photo's edits (one undo step each on a live host, named `label`).
pub(crate) async fn apply_to_photos(
    host: &Arc<dyn PhotoHost>,
    preset: Preset,
    label: String,
    paths: Vec<String>,
    amount: Option<f32>,
    sections: Option<Vec<RecipeSection>>,
) -> Result<SettingsApplied, String> {
    check_paths(&paths)?;
    let amount = check_amount(amount)?;
    let sections = applied_sections(&preset, sections.as_deref())?;
    let host = Arc::clone(host);
    blocking(move |cancel| {
        let options = ApplyOptions {
            sections: Some(sections.clone()),
            amount,
            ..ApplyOptions::default()
        };
        let photos = each_photo(&paths, cancel, |path| {
            let measured = (preset.auto_tone())
                .then(|| {
                    measure_tone(
                        host.as_ref(),
                        path,
                        |edits| preset.without_look(edits, &options),
                        cancel,
                    )
                })
                .transpose()?;
            let mut note = (measured.as_ref().is_some_and(MeasuredTone::found_nothing))
                .then(|| NO_TONE_NOTE.to_owned());
            let mut change = |edits: &PhotoEdits| {
                let base = match &measured {
                    Some(measured) => measured.join(edits.recipe()),
                    None => Some(edits.recipe().clone()),
                };
                let Some(base) = base else {
                    note = Some(EDITS_CHANGED_NOTE.to_owned());
                    return edits.recipe().clone();
                };
                preset.apply(&base, &options)
            };
            let result = host.change_recipe(path, &label, &mut change, cancel)?;
            let changed = result.changed;
            Ok((display(&result.edits), Applied { changed, note }))
        })?;
        Ok(SettingsApplied {
            sections,
            photos: photos.photos,
        })
    })
    .await
}

fn check_sections(sections: &[RecipeSection]) -> Result<(), String> {
    if sections.is_empty() {
        Err("sections is empty: name the sections to copy".to_owned())
    } else {
        Ok(())
    }
}

fn find_preset(listing: &PresetListing, id: &str) -> Result<Preset, String> {
    listing
        .find(id)
        .map(|listed| listed.preset.clone())
        .ok_or_else(|| format!("there is no preset \"{id}\"; list_presets lists them"))
}

/// The sections of `preset` that `requested` asks for, all of them when `None`.
fn applied_sections(
    preset: &Preset,
    requested: Option<&[RecipeSection]>,
) -> Result<Vec<RecipeSection>, String> {
    let sections: Vec<_> = (preset.sections().iter().copied())
        .filter(|section| requested.is_none_or(|requested| requested.contains(section)))
        .collect();
    if sections.is_empty() {
        return Err(format!(
            "\"{}\" covers none of the sections asked for",
            preset.name()
        ));
    }
    Ok(sections)
}
