//! Where and how an album is published: what its own file remembers.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher as _;
use std::path::{Path, PathBuf};

use rohditor_core::{FileNameTemplate, NamingError, sanitize_component};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Hex digits of a [`PublishTarget::id`].
const ID_LENGTH: usize = 32;

/// Why an album cannot be linked like this.
#[derive(Debug, Error)]
pub enum PublishTargetError {
    #[error("{0} is not an absolute path")]
    NotAbsolute(PathBuf),
    #[error("{0} cannot be published to: its path is not valid UTF-8")]
    NotUtf8(PathBuf),
    #[error("invalid file name template: {0}")]
    Template(#[from] NamingError),
    #[error("invalid publish target id \"{0}\"")]
    InvalidId(String),
}

/// The link from an album to the folder it is published to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "StoredTarget")]
pub struct PublishTarget {
    /// Names the publish record, so it stays the same whatever else changes.
    id: String,
    folder: PathBuf,
    /// The export preset, by name.
    preset: String,
    /// The file name template, as typed.
    template: String,
}

impl PublishTarget {
    /// A new link with an id of its own.
    ///
    /// # Errors
    ///
    /// Fails when `folder` is not absolute or not valid UTF-8, or `template` cannot be parsed.
    pub fn new(folder: &Path, preset: &str, template: &str) -> Result<Self, PublishTargetError> {
        Self::checked(new_id(), folder, preset, template)
    }

    /// The same link with other settings: what was published through it is still known.
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    pub fn with_settings(
        &self,
        folder: &Path,
        preset: &str,
        template: &str,
    ) -> Result<Self, PublishTargetError> {
        Self::checked(self.id.clone(), folder, preset, template)
    }

    /// The folder to propose for `album`: one of its own in the main folder for published albums.
    #[must_use]
    pub fn proposed_folder(main: &Path, album: &str) -> PathBuf {
        main.join(sanitize_component(album))
    }

    fn checked(
        id: String,
        folder: &Path,
        preset: &str,
        template: &str,
    ) -> Result<Self, PublishTargetError> {
        // The id becomes a file name.
        if id.len() != ID_LENGTH || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(PublishTargetError::InvalidId(id));
        }
        if !folder.is_absolute() {
            return Err(PublishTargetError::NotAbsolute(folder.to_path_buf()));
        }
        if folder.to_str().is_none() {
            return Err(PublishTargetError::NotUtf8(folder.to_path_buf()));
        }
        FileNameTemplate::parse(template)?;
        Ok(Self {
            id,
            folder: folder.to_path_buf(),
            preset: preset.to_owned(),
            template: template.to_owned(),
        })
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    #[must_use]
    pub fn preset(&self) -> &str {
        &self.preset
    }

    #[must_use]
    pub fn template(&self) -> &str {
        &self.template
    }
}

/// The JSON layout, before it is checked.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredTarget {
    id: String,
    folder: PathBuf,
    preset: String,
    template: String,
}

impl TryFrom<StoredTarget> for PublishTarget {
    type Error = PublishTargetError;

    fn try_from(stored: StoredTarget) -> Result<Self, Self::Error> {
        Self::checked(stored.id, &stored.folder, &stored.preset, &stored.template)
    }
}

/// 128 random bits: the standard library seeds every `RandomState` for itself.
fn new_id() -> String {
    let random = || RandomState::new().hash_one(std::process::id());
    format!("{:016x}{:016x}", random(), random())
}
