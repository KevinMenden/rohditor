//! The export choices a user makes once and expects back: the format, size and color settings
//! of the export dialog together with the file naming of a batch.
//!
//! [`ExportChoices`] are remembered between runs (`export.json` in the configuration
//! directory, tolerant like `settings.json`) and saved under a name as an
//! [`ExportPreset`](crate::export_presets::ExportPreset). Every way of exporting starts from
//! them: the desktop dialogs, the command line's `--preset` and the MCP `export` tool.

use std::io;
use std::path::{Path, PathBuf};

use rohditor_core::CollisionPolicy;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::batch_export::BatchNaming;
use crate::export_options::ExportOptions;
use crate::export_presets::ExportPresetStore;
use crate::storage;

const FORMAT_VERSION: u32 = 1;
const LAST_CHOICES_FILE_NAME: &str = "export.json";
/// The last-used file is small; a bigger one is not ours.
const MAX_FILE_BYTES: u64 = 64 * 1024;

/// What an export is run with, besides the photos.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportChoices {
    pub options: ExportOptions,
    pub naming: BatchNaming,
}

impl ExportChoices {
    /// Whether the choices can be exported with: valid settings and a file name template that
    /// parses. The text says what is wrong.
    pub fn validate(&self) -> Result<(), String> {
        self.options
            .core()
            .validate()
            .map_err(|error| error.to_string())?;
        self.naming
            .naming()
            .map_err(|error| format!("invalid file name template: {error}"))?;
        Ok(())
    }

    /// These choices where files are never replaced: a collision policy that overwrites
    /// becomes the safe `Skip`. For callers, such as an agent, that must not destroy files.
    #[must_use]
    pub fn without_overwriting(mut self) -> Self {
        self.options.overwrite = false;
        if self.naming.collision == CollisionPolicy::Overwrite {
            self.naming.collision = CollisionPolicy::Skip;
        }
        self
    }

    /// The choices a run starts from: the preset called `preset`, or the user's last choices
    /// without one. Fails when there is no such preset.
    pub fn starting_point(
        config_directory: Option<&Path>,
        preset: Option<&str>,
    ) -> Result<Self, String> {
        let Some(name) = preset else {
            return Ok(load_last(config_directory).choices);
        };
        let store = ExportPresetStore::load(config_directory);
        store
            .get(name)
            .map(|preset| preset.choices().clone())
            .ok_or_else(|| {
                let names: Vec<_> = store.items().iter().map(|item| item.name()).collect();
                if names.is_empty() {
                    format!("there is no export preset \"{name}\" (none are saved)")
                } else {
                    format!(
                        "there is no export preset \"{name}\" (saved: {})",
                        names.join(", ")
                    )
                }
            })
    }
}

/// The JSON layout of the last-used choices file.
#[derive(Debug, Serialize, Deserialize)]
struct LastChoicesFile {
    format_version: u32,
    #[serde(flatten)]
    choices: ExportChoices,
}

/// The choices the user made last, and why a saved file was not used.
#[derive(Debug, Default)]
pub struct LastChoices {
    pub choices: ExportChoices,
    /// Set when a file existed but could not be used; the defaults are then in `choices`.
    pub warning: Option<String>,
}

/// The last-used choices from `<config_directory>/export.json`. A missing file, or no
/// configuration directory, gives the defaults silently; an unreadable, newer or invalid
/// file gives the defaults and a warning, and is left in place.
pub fn load_last(config_directory: Option<&Path>) -> LastChoices {
    let Some(path) = last_choices_path(config_directory) else {
        return LastChoices::default();
    };
    match read_last(&path) {
        Ok(Some(choices)) => LastChoices {
            choices,
            warning: None,
        },
        Ok(None) => LastChoices::default(),
        Err(reason) => {
            let message = format!(
                "The export settings in {} were not used: {reason}",
                path.display()
            );
            warn!("{message}");
            LastChoices {
                choices: ExportChoices::default(),
                warning: Some(message),
            }
        }
    }
}

/// Remember `choices` for the next run. Does nothing without a configuration directory.
pub fn save_last(config_directory: Option<&Path>, choices: &ExportChoices) -> io::Result<()> {
    let Some(path) = last_choices_path(config_directory) else {
        return Ok(());
    };
    let mut json = serde_json::to_vec_pretty(&LastChoicesFile {
        format_version: FORMAT_VERSION,
        choices: choices.clone(),
    })
    .map_err(io::Error::other)?;
    json.push(b'\n');
    storage::write_transactionally(&path, &json)
}

fn last_choices_path(config_directory: Option<&Path>) -> Option<PathBuf> {
    config_directory.map(|directory| directory.join(LAST_CHOICES_FILE_NAME))
}

fn read_last(path: &Path) -> Result<Option<ExportChoices>, String> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if metadata.len() > MAX_FILE_BYTES {
        return Err(format!("the file exceeds {MAX_FILE_BYTES} bytes"));
    }
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let file: LastChoicesFile =
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    if file.format_version != FORMAT_VERSION {
        return Err(format!(
            "unsupported format version {}",
            file.format_version
        ));
    }
    file.choices.validate()?;
    Ok(Some(file.choices))
}

#[cfg(test)]
mod tests;
