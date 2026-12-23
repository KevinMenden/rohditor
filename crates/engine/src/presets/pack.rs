//! **Preset packs**: read-only presets that an enabled **Plugin** bundles.
//!
//! A `[[presets]]` contribution names a preset `.json` file, or a folder of them, inside the
//! plugin folder. Each file goes through [`Preset::from_json`], so it gets the same schema
//! check and `EditRecipe::validate` as a user's preset file. A file that fails is skipped and
//! reported; it never hides its siblings or the plugin's other contributions. Pack presets stay
//! apart from the writable user presets: they are never saved into the user's presets folder.
//!
//! A pack also shares **Style skills**: `path`, or a folder directly inside it, that holds a
//! `SKILL.md` is one, and its `preset.json` is not listed as a preset of its own.

use std::path::Path;

use rohditor_plugin::{Manifest, PluginBundle, read_asset, resolve_bundle_path};

use super::Preset;
use crate::named_files::NamedFile;
use crate::style_skills::{self, SKILL_FILE, StyleSkill};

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
    /// The style skills, each with its plugin's name.
    pub styles: Vec<StyleSkill>,
    /// One line per file or pack that was skipped, for the same place user preset warnings show.
    pub warnings: Vec<String>,
}

/// Read every `[[presets]]` contribution of `manifest` from its immutable plugin bundle.
pub(crate) fn register(manifest: &Manifest, bundle: PluginBundle) -> PackListing {
    let directory = bundle.path();
    let mut listing = PackListing::default();
    for contribution in &manifest.presets {
        let key = format!("plugin:{}:{}", manifest.id, contribution.id);
        let skipped = |what: &str, reason: String| {
            format!(
                "Skipped {what} of {} ({}): {reason}",
                manifest.name, contribution.id
            )
        };
        match styles_of(directory, &contribution.path) {
            Ok(folders) => {
                for folder in &folders {
                    match style_skills::read_packed(bundle.clone(), folder, &manifest.name) {
                        Ok(style) => listing.styles.push(style),
                        Err(reason) => (listing.warnings)
                            .push(skipped(&format!("the style skill {folder:?}"), reason)),
                    }
                }
                if folders == [contribution.path.as_str()] {
                    continue;
                }
            }
            Err(reason) => (listing.warnings).push(skipped("the style skills", reason)),
        }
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

/// The bundle-relative names of the style skill folders `path` stands for: itself, or those
/// directly inside it. A `path` that cannot be read has none; [`files_of`] reports it.
fn styles_of(directory: &Path, path: &str) -> Result<Vec<String>, String> {
    let Ok(resolved) = resolve_bundle_path(directory, path) else {
        return Ok(Vec::new());
    };
    if resolved.join(SKILL_FILE).exists() {
        return Ok(vec![path.to_owned()]);
    }
    let Ok(entries) = std::fs::read_dir(&resolved) else {
        return Ok(Vec::new());
    };
    let mut folders: Vec<String> = entries
        .filter_map(Result::ok)
        // The type of the entry itself: a symlink to a folder is left out.
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| entry.path().join(SKILL_FILE).exists())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .map(|name| format!("{path}/{name}"))
        .collect();
    if folders.len() > style_skills::MAX_SKILLS {
        return Err(format!(
            "it holds more than {} (the limit)",
            style_skills::MAX_SKILLS
        ));
    }
    folders.sort();
    Ok(folders)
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
