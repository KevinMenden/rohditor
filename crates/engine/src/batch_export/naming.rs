//! Where a batch writes, as a frontend lets the user choose it: a name template as typed, an
//! optional folder and a collision policy.

use std::path::{Path, PathBuf};

use rohditor_core::{
    CollisionPolicy, ExportDestination, ExportFolder, ExportNaming, FileNameTemplate, NamingError,
    PhotoNameInfo,
};
use rohditor_raw::RawDecoder;
use serde::{Deserialize, Serialize};

/// The name template a batch starts with: what the single-photo export suggests.
pub const DEFAULT_TEMPLATE: &str = "{name}-edited";

/// The naming choices of a batch export. Stored with the export settings the user chose, so a
/// field a stored file lacks takes the default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BatchNaming {
    /// File name without extension, with tokens such as `{name}` and `{seq:4}`. Kept as typed so
    /// a dialog can show it again.
    pub template: String,
    /// Where the files go; next to each source photo when `None`.
    pub folder: Option<PathBuf>,
    pub collision: CollisionPolicy,
}

impl Default for BatchNaming {
    fn default() -> Self {
        Self {
            template: DEFAULT_TEMPLATE.to_owned(),
            folder: None,
            collision: CollisionPolicy::default(),
        }
    }
}

impl BatchNaming {
    /// The naming a [`super::BatchRequest`] takes. Fails when the template is invalid.
    pub fn naming(&self) -> Result<ExportNaming, NamingError> {
        Ok(ExportNaming {
            template: FileNameTemplate::parse(&self.template)?,
            destination: ExportDestination {
                folder: self
                    .folder
                    .clone()
                    .map_or(ExportFolder::NextToSource, ExportFolder::Fixed),
                subfolder: None,
            },
            collision: self.collision,
            ..ExportNaming::default()
        })
    }

    /// The file name of the first photo of a batch, for showing what the template does.
    pub fn example(&self, first: &PhotoNameInfo, extension: &str) -> Result<String, NamingError> {
        let naming = self.naming()?;
        Ok(naming
            .template
            .file_name(first, naming.sequence_start, extension))
    }
}

/// What the `{date}` and `{camera}` name tokens need. A file that cannot be read is left bare;
/// the export reports why it failed.
pub fn photo_info(decoder: &dyn RawDecoder, file: &Path) -> PhotoNameInfo {
    photo_info_for(decoder, &rohditor_catalog::PhotoId::original(file))
}

/// Like [`photo_info`], preserving the virtual copy number so exported copies
/// receive distinct file names.
pub fn photo_info_for(decoder: &dyn RawDecoder, id: &rohditor_catalog::PhotoId) -> PhotoNameInfo {
    let mut photo = PhotoNameInfo::from_path(id.path());
    photo.copy = id.copy();
    if let Ok(info) = decoder.probe(id.path()) {
        photo.capture_date = info.capture.captured_at;
        photo.camera_model = Some(info.clean_model);
    }
    photo
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo() -> PhotoNameInfo {
        PhotoNameInfo::from_path(Path::new("/photos/DSC00042.ARW"))
    }

    #[test]
    fn the_default_matches_the_single_photo_export() {
        let naming = BatchNaming::default();
        assert_eq!(
            naming.example(&photo(), "jpg").expect("valid"),
            "DSC00042-edited.jpg"
        );
        let planned = naming.naming().expect("valid");
        assert_eq!(planned.destination.folder, ExportFolder::NextToSource);
        assert_eq!(planned.collision, CollisionPolicy::Skip);
    }

    #[test]
    fn a_folder_and_template_are_carried_over() {
        let naming = BatchNaming {
            template: "{seq:3}_{name}".to_owned(),
            folder: Some(PathBuf::from("/out")),
            collision: CollisionPolicy::AutoRename,
        };
        assert_eq!(
            naming.example(&photo(), "tif").expect("valid"),
            "001_DSC00042.tif"
        );
        let planned = naming.naming().expect("valid");
        assert_eq!(
            planned.destination.folder,
            ExportFolder::Fixed(PathBuf::from("/out"))
        );
        assert_eq!(planned.collision, CollisionPolicy::AutoRename);
    }

    #[test]
    fn a_bad_template_is_reported() {
        let naming = BatchNaming {
            template: "{nope}".to_owned(),
            ..BatchNaming::default()
        };
        assert!(naming.naming().is_err());
        assert!(naming.example(&photo(), "jpg").is_err());
    }
}
