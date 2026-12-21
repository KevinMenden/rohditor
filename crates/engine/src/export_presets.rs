//! Named export presets: [`ExportChoices`] saved under a name.
//!
//! Like develop presets and albums they live in one JSON file each, in an `export_presets`
//! folder inside the configuration directory the application passes in
//! (see [`ExportPresetStore`]).

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::export_choices::ExportChoices;
use crate::named_files::{NamedFile, NamedFileError, NamedFiles, checked_name};

const EXPORT_PRESET_FORMAT_VERSION: u32 = 1;

/// Why an export preset could not be created.
#[derive(Debug, Error)]
pub enum ExportPresetError {
    #[error("the export settings are not usable: {0}")]
    InvalidChoices(String),

    #[error(transparent)]
    File(#[from] NamedFileError),
}

/// A name and the export choices it stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportPreset {
    name: String,
    choices: ExportChoices,
}

impl ExportPreset {
    /// A preset of `choices` under `name`. The choices must be valid; the name is trimmed.
    pub fn new(name: &str, choices: ExportChoices) -> Result<Self, ExportPresetError> {
        let name = checked_name(name)?;
        choices
            .validate()
            .map_err(ExportPresetError::InvalidChoices)?;
        Ok(Self { name, choices })
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub const fn choices(&self) -> &ExportChoices {
        &self.choices
    }

    /// The same preset with other choices, which must be valid.
    pub fn with_choices(&self, choices: ExportChoices) -> Result<Self, ExportPresetError> {
        Self::new(&self.name, choices)
    }
}

/// The JSON layout of one export preset file.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportPresetFile {
    format_version: u32,
    name: String,
    choices: ExportChoices,
}

impl NamedFile for ExportPreset {
    const DIRECTORY: &'static str = "export_presets";
    const MAX_FILES: usize = 256;
    const MAX_FILE_BYTES: u64 = 64 * 1024;

    fn name(&self) -> &str {
        &self.name
    }

    fn renamed(&self, name: String) -> Self {
        Self {
            name,
            ..self.clone()
        }
    }

    fn to_json(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec_pretty(&ExportPresetFile {
            format_version: EXPORT_PRESET_FORMAT_VERSION,
            name: self.name.clone(),
            choices: self.choices.clone(),
        })
    }

    fn from_json(json: &[u8]) -> Result<Self, String> {
        let file: ExportPresetFile =
            serde_json::from_slice(json).map_err(|error| error.to_string())?;
        if file.format_version != EXPORT_PRESET_FORMAT_VERSION {
            return Err(format!(
                "unsupported format version {}",
                file.format_version
            ));
        }
        Self::new(&file.name, file.choices).map_err(|error| error.to_string())
    }
}

/// The saved export presets, loaded from `<config directory>/export_presets`.
pub type ExportPresetStore = NamedFiles<ExportPreset>;

#[cfg(test)]
mod tests {
    // Tests unwrap freely; a failure panics with a useful backtrace anyway.
    #![allow(clippy::unwrap_used)]

    use std::fs;

    use rohditor_core::CollisionPolicy;

    use super::*;
    use crate::export_options::ExportKind;

    fn print_choices() -> ExportChoices {
        let mut choices = ExportChoices::default();
        choices.options.kind = ExportKind::Tiff;
        choices.naming.template = "{name}-print".to_owned();
        choices.naming.collision = CollisionPolicy::AutoRename;
        choices
    }

    #[test]
    fn presets_save_rename_delete_and_reload() {
        let config = tempfile::tempdir().unwrap();
        let mut store = ExportPresetStore::load(Some(config.path()));
        assert!(store.items().is_empty());

        store
            .save(ExportPreset::new("Print", print_choices()).unwrap())
            .unwrap();
        store
            .save(ExportPreset::new("Web", ExportChoices::default()).unwrap())
            .unwrap();
        // The same name up to case is the same preset.
        assert!(
            store
                .save(ExportPreset::new("web", ExportChoices::default()).unwrap())
                .is_err()
        );
        store.rename("Print", "Lab print").unwrap();

        let mut reloaded = ExportPresetStore::load(Some(config.path()));
        assert!(reloaded.warnings().is_empty());
        let names: Vec<_> = reloaded.items().iter().map(ExportPreset::name).collect();
        assert_eq!(names, ["Lab print", "Web"]);
        assert_eq!(
            reloaded.get("lab print").unwrap().choices(),
            &print_choices()
        );

        reloaded.delete("Web").unwrap();
        assert_eq!(
            ExportPresetStore::load(Some(config.path())).items().len(),
            1
        );
    }

    #[test]
    fn invalid_choices_cannot_become_a_preset_and_a_bad_file_is_skipped() {
        let mut choices = ExportChoices::default();
        choices.options.jpeg_quality = 0;
        assert!(matches!(
            ExportPreset::new("Bad", choices),
            Err(ExportPresetError::InvalidChoices(_))
        ));
        assert!(ExportPreset::new("  ", ExportChoices::default()).is_err());

        let config = tempfile::tempdir().unwrap();
        let folder = config.path().join(ExportPreset::DIRECTORY);
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("broken.json"),
            r#"{"format_version":1,"name":"Broken","choices":{"options":{"jpeg_quality":500}}}"#,
        )
        .unwrap();
        let store = ExportPresetStore::load(Some(config.path()));
        assert!(store.items().is_empty());
        assert_eq!(store.warnings().len(), 1);
    }
}
