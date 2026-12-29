//! Tells whether exporting a photo again would give another file.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::UNIX_EPOCH;

use rohditor_core::{CpuPipeline, DescriptiveMetadata, ExportFormat, ExportSettings};
use rohditor_edit::{DemosaicMethod, EditRecipe};
use rohditor_sidecar::PhotoId;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::export_metadata::{ExportCredits, descriptive_metadata};
use crate::export_options::ExportOptions;
use crate::luts::LutStore;

/// Makes the fingerprints of photos that are exported with the same choices.
///
/// Values at their default are left out, so a new version of Rohditor that only adds an
/// adjustment or an option does not change the fingerprint of every photo. Lists count as a whole,
/// so one that adds a setting to mask layers does change that of the photos with masks.
pub(super) struct Fingerprinter {
    options: Value,
    settings: ExportSettings,
    credits: ExportCredits,
    luts: LutStore,
    /// What the photos are rendered with: its plugins and neural model.
    pipeline: CpuPipeline,
    /// Whether the LUT with this content hash can be used, which takes reading its file.
    usable_luts: Mutex<HashMap<String, bool>>,
}

impl Fingerprinter {
    pub(super) fn new(
        options: &ExportOptions,
        credits: ExportCredits,
        luts: LutStore,
        pipeline: CpuPipeline,
    ) -> serde_json::Result<Self> {
        Ok(Self {
            options: chosen(options, &ExportOptions::default())?,
            settings: options.core(),
            credits,
            luts,
            pipeline,
            usable_luts: Mutex::default(),
        })
    }

    /// What an export of `photo` would be made from now. Fails when its files cannot be read.
    pub(super) fn of(&self, photo: &PhotoId) -> Result<String, String> {
        let raw = std::fs::metadata(photo.path()).map_err(|error| error.to_string())?;
        // Nanoseconds, before or after 1970.
        let modified = (raw.modified().ok()).map(|time| match time.duration_since(UNIX_EPOCH) {
            Ok(after) => after.as_nanos().to_string(),
            Err(before) => format!("-{}", before.duration().as_nanos()),
        });
        let recipe = rohditor_sidecar::load_recipe(photo).map_err(|error| error.to_string())?;
        let edit = (recipe.as_ref())
            .map(|recipe| chosen(recipe, &EditRecipe::default()))
            .transpose()
            .map_err(|error| error.to_string())?;
        let metadata = descriptive_metadata(photo, &self.credits, &self.settings)
            .map_err(|error| error.to_string())?
            .map(|metadata| metadata_json(&metadata));
        let content = json!({
            "raw": { "bytes": raw.len(), "modified": modified },
            "recipe": edit,
            // The recipe names the content of its LUT; without the LUT it gives another picture.
            "lut": recipe.as_ref().is_some_and(|recipe| self.has_lut(recipe)),
            "plugins": recipe.as_ref().map(|recipe| self.plugin_versions(recipe)),
            "neural": recipe.as_ref().and_then(|recipe| self.neural_model(recipe)),
            "metadata": metadata,
            "options": self.options,
            "format_plugin": self.format_plugin_version(),
        });
        Ok(format!("{:x}", Sha256::digest(content.to_string())))
    }

    fn has_lut(&self, recipe: &EditRecipe) -> bool {
        // One that is switched off changes nothing, installed or not.
        let Some(look) = recipe.lut.as_ref().filter(|look| look.is_active()) else {
            return false;
        };
        let mut usable = (self.usable_luts.lock()).unwrap_or_else(PoisonError::into_inner);
        *usable
            .entry(look.content_hash.clone())
            .or_insert_with(|| self.luts.load_for(recipe).0.active(recipe).is_some())
    }

    /// The model that develops an edit which names the neural demosaic, or `None` if another
    /// method takes its place.
    fn neural_model(&self, recipe: &EditRecipe) -> Option<Value> {
        (recipe.demosaic == Some(DemosaicMethod::Neural))
            .then(|| self.pipeline.neural_model_id())?
            .map(|id| json!([id.contract_version, id.sha256]))
    }

    /// The version of the plugin that encodes the files, if one does.
    fn format_plugin_version(&self) -> Option<&str> {
        match &self.settings.format {
            ExportFormat::Plugin(format) => {
                (self.pipeline.plugins()).running_version(&format.plugin_id)
            }
            _ => None,
        }
    }

    /// The plugin version that each switched-on plugin edit is rendered with, or `None` if it is
    /// skipped. Another version may give another picture, or not take the edit. Not kept, because
    /// a plugin can fault while the photos are exported.
    fn plugin_versions(&self, recipe: &EditRecipe) -> Vec<Option<&str>> {
        (recipe.plugins.iter())
            .filter(|edit| edit.enabled)
            .map(|edit| self.pipeline.plugins().running_version(&edit.plugin_id))
            .collect()
    }
}

fn metadata_json(metadata: &DescriptiveMetadata) -> Value {
    let DescriptiveMetadata {
        title,
        caption,
        keywords,
        creator,
        copyright,
    } = metadata;
    json!([title, caption, keywords, creator, copyright])
}

/// What `value` sets that `default` does not.
fn chosen<T: Serialize>(value: &T, default: &T) -> serde_json::Result<Value> {
    let difference = difference(
        serde_json::to_value(value)?,
        &serde_json::to_value(default)?,
    );
    // Not null, which stands for no edit at all.
    Ok(difference.unwrap_or_else(|| json!({})))
}

/// The parts of `value` that are not as in `default`, or `None` if there are none.
fn difference(value: Value, default: &Value) -> Option<Value> {
    match (value, default) {
        (value, default) if value == *default => None,
        (Value::Object(fields), Value::Object(defaults)) => {
            // Left out of the file, but not by default.
            let gone = (defaults.keys())
                .filter(|name| !fields.contains_key(*name))
                .map(|name| (name.clone(), Value::Null))
                .collect::<Vec<_>>();
            let changed = fields.into_iter().filter_map(|(name, value)| {
                let value = match defaults.get(&name) {
                    Some(default) => difference(value, default)?,
                    None => value,
                };
                Some((name, value))
            });
            Some(changed.chain(gone).collect())
        }
        (value, _) => Some(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_differs_from_the_default_counts() {
        let default = json!({ "a": 1, "b": { "c": 2, "d": 3 }, "e": [1, 2], "g": 5 });
        let value = json!({ "a": 1, "b": { "c": 2, "d": 4 }, "e": [1], "f": 6 });
        assert_eq!(
            difference(value, &default),
            Some(json!({ "b": { "d": 4 }, "e": [1], "f": 6, "g": null }))
        );
        assert_eq!(difference(default.clone(), &default), None);
    }

    #[test]
    fn an_edit_at_its_defaults_is_told_apart_from_no_edit() {
        let edit = EditRecipe::default();
        assert_ne!(chosen(&edit, &edit).expect("json"), Value::Null);
    }
}
