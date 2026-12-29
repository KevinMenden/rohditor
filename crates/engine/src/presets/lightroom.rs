//! Importing **Lightroom presets** as presets of the user.
//!
//! `rohditor-lightroom-preset` converts one file. This reads the files, saves what became of them
//! in the [`PresetStore`] and says for each what was lost.

#[cfg(test)]
mod tests;

use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use rohditor_core::AUTO_TONE_PARAMETERS;
use rohditor_lightroom_preset::{
    LeftOut, LightroomPreset, LightroomPresetError, MAX_FILE_BYTES, read_preset,
};

use super::{Covered, Preset, PresetError, PresetStore};
use crate::named_files::fitting_name;

/// The name of a preset whose file has no usable one.
const UNNAMED: &str = "Lightroom preset";

/// What became of the files of one import, in the order they were given.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LightroomImport {
    pub imported: Vec<ImportedPreset>,
    pub refused: Vec<RefusedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedPreset {
    /// The name it was saved under.
    pub name: String,
    /// What Lightroom would do and the preset does not.
    pub left_out: Vec<LeftOut>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedFile {
    pub file_name: String,
    /// For the user.
    pub reason: String,
}

impl PresetStore {
    /// Convert `files` (`.xmp` or `.lrtemplate`) and save each as a preset. A name that is taken
    /// gets a number behind it, so nothing is replaced. A file that cannot be imported does not
    /// stop the others.
    pub fn import_lightroom(&mut self, files: &[PathBuf]) -> LightroomImport {
        let mut import = LightroomImport::default();
        for path in files {
            match self.import_lightroom_file(path) {
                Ok(preset) => import.imported.push(preset),
                Err(reason) => import.refused.push(RefusedFile {
                    file_name: lossy(path.file_name()),
                    reason,
                }),
            }
        }
        import
    }

    fn import_lightroom_file(&mut self, path: &Path) -> Result<ImportedPreset, String> {
        let bytes = read(path).map_err(|error| error.to_string())?;
        let converted = read_preset(&bytes).map_err(reason)?;
        let left_out = converted.left_out.clone();
        let preset = to_preset(converted, &lossy(path.file_stem()));
        let name = preset
            .and_then(|preset| Ok(self.save_numbered(preset)?))
            .map_err(|error| error.to_string())?;
        Ok(ImportedPreset { name, left_out })
    }
}

fn lossy(name: Option<&std::ffi::OsStr>) -> String {
    name.unwrap_or_default().to_string_lossy().into_owned()
}

/// The contents, or the start of a file that is too large, which the conversion then refuses.
fn read(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn reason(error: LightroomPresetError) -> String {
    match error {
        LightroomPresetError::NothingToImport(left_out) if !left_out.is_empty() => {
            let labels: Vec<_> = left_out.iter().map(|kind| kind.label()).collect();
            format!("it only has what cannot be imported: {}", labels.join(", "))
        }
        LightroomPresetError::NothingToImport(_) => "it changes nothing".to_owned(),
        error => error.to_string(),
    }
}

fn to_preset(converted: LightroomPreset, file_stem: &str) -> Result<Preset, PresetError> {
    let mut covered = Covered {
        sections: converted.sections,
        parameters: converted.parameters,
        black_and_white_mode: converted.black_and_white.is_some(),
    };
    if converted.auto_tone && covered == Covered::default() {
        // Auto tone is all it does, and these are what that sets.
        covered.parameters = AUTO_TONE_PARAMETERS.to_vec();
    }
    let name = (converted.name.as_deref().into_iter())
        .chain([file_stem])
        .find_map(|name| fitting_name(name, ""))
        .unwrap_or_else(|| UNNAMED.to_owned());
    let preset = Preset::covering(&name, &converted.recipe, &covered)?;
    Ok(preset.with_auto_tone(converted.auto_tone))
}
