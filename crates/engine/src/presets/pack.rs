//! **Preset packs**: read-only presets that an enabled **Plugin** bundles.
//!
//! A `[[presets]]` contribution names a preset `.json` file, or a folder of them, inside the
//! plugin folder. Each file goes through [`Preset::from_json`], so it gets the same schema
//! check and `EditRecipe::validate` as a user's preset file. A file that fails is skipped and
//! reported; it never hides its siblings or the plugin's other contributions. Pack presets stay
//! apart from the writable user presets: they are never saved into the user's presets folder.

use std::path::Path;

use rohditor_plugin::{Manifest, read_asset, resolve_bundle_path};

use super::Preset;
use crate::named_files::NamedFile;

/// One preset of a pack, with where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct PackPreset {
    /// Unique among all packs and stable across runs:
    /// `plugin:<plugin id>:<contribution id>[:<file name without .json>]`.
    pub key: String,
    /// The plugin's name, to show next to the preset.
    pub plugin_name: String,
    pub preset: Preset,
}

/// What reading a plugin's preset packs found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PackListing {
    pub presets: Vec<PackPreset>,
    /// One line per file or pack that was skipped, for the same place user preset warnings show.
    pub warnings: Vec<String>,
}

/// Read every `[[presets]]` contribution of `manifest`, whose plugin folder is `directory`.
pub(crate) fn register(manifest: &Manifest, directory: &Path) -> PackListing {
    let mut listing = PackListing::default();
    for contribution in &manifest.presets {
        let key = format!("plugin:{}:{}", manifest.id, contribution.id);
        let skipped = |what: &str, reason: String| {
            format!(
                "Skipped {what} of {} ({}): {reason}",
                manifest.name, contribution.id
            )
        };
        let files = match files_of(directory, &contribution.path) {
            Ok(files) => files,
            Err(reason) => {
                listing.warnings.push(skipped("a preset pack", reason));
                continue;
            }
        };
        for (name, stem) in files {
            let key = stem.map_or_else(|| key.clone(), |stem| format!("{key}:{stem}"));
            match read_asset(directory, &name, Preset::MAX_FILE_BYTES)
                .and_then(|json| Preset::from_json(&json))
            {
                Ok(preset) => listing.presets.push(PackPreset {
                    key,
                    plugin_name: manifest.name.clone(),
                    preset,
                }),
                Err(reason) => listing.warnings.push(skipped(&format!("{name:?}"), reason)),
            }
        }
    }
    listing
}

/// The bundle-relative names of the preset files `path` stands for, each with the file stem
/// that tells it apart from its siblings (`None` when `path` is itself the one file).
fn files_of(directory: &Path, path: &str) -> Result<Vec<(String, Option<String>)>, String> {
    let resolved = resolve_bundle_path(directory, path)?;
    if resolved.is_file() {
        return Ok(vec![(path.to_owned(), None)]);
    }
    if !resolved.is_dir() {
        return Err("expected a preset .json file or a folder of them".to_owned());
    }
    let entries =
        std::fs::read_dir(&resolved).map_err(|_| "the folder cannot be read".to_owned())?;
    let mut stems: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            // `read_asset` refuses symlinks too; leaving them out keeps them from being reported.
            let name = entry.file_name().into_string().ok()?;
            let stem = name.strip_suffix(".json")?;
            let is_file = entry.file_type().is_ok_and(|kind| kind.is_file());
            (is_file && !stem.is_empty() && !stem.starts_with('.')).then(|| stem.to_owned())
        })
        .collect();
    stems.sort();
    if stems.len() > Preset::MAX_FILES {
        return Err(format!(
            "it holds more than {} presets (the limit)",
            Preset::MAX_FILES
        ));
    }
    Ok(stems
        .into_iter()
        .map(|stem| (format!("{path}/{stem}.json"), Some(stem)))
        .collect())
}
