//! What a publish target has at its destination.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rohditor_sidecar::PhotoId;
use serde::{Deserialize, Serialize};

use super::stamp::FileStamp;

const FORMAT_VERSION: u32 = 1;

/// One file that a publish wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedFile {
    pub photo: PhotoId,
    /// The whole path, so that a file of the same name in another folder is never taken for ours.
    pub path: PathBuf,
    /// What went into the file. `None` when the photo was changed while it was exported, so it has
    /// to be published again.
    pub(super) fingerprint: Option<String>,
    /// The file as it was written.
    pub(super) stamp: FileStamp,
}

impl PublishedFile {
    /// Whether there is another file at the path now, such as one the user retouched and saved
    /// under the same name. It is no longer ours to replace.
    pub(super) fn is_taken_over(&self) -> bool {
        self.path.exists() && !self.stamp.matches(&self.path)
    }
}

/// The files that were published through one target, in one JSON file named after its id.
#[derive(Debug, Clone)]
pub(super) struct PublishRecord {
    location: PathBuf,
    files: Vec<PublishedFile>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredRecord<Files> {
    format_version: u32,
    files: Files,
}

impl PublishRecord {
    /// The record of the target `id` in `directory`, which is empty before the first publish. One
    /// that cannot be read is an error: without it every file would be published a second time
    /// under another name.
    pub(super) fn load(directory: &Path, id: &str) -> io::Result<Self> {
        let location = directory.join(format!("{id}.json"));
        let files = match fs::read(&location) {
            Ok(json) => {
                let stored: StoredRecord<Vec<PublishedFile>> = serde_json::from_slice(&json)?;
                if stored.format_version != FORMAT_VERSION {
                    return Err(io::Error::other(format!(
                        "unsupported format version {}",
                        stored.format_version
                    )));
                }
                stored.files
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        Ok(Self { location, files })
    }

    pub(super) fn save(&self) -> io::Result<()> {
        let json = serde_json::to_vec_pretty(&StoredRecord {
            format_version: FORMAT_VERSION,
            files: &self.files,
        })?;
        rohditor_sidecar::write_transactionally(&self.location, &json)
    }

    pub(super) fn files(&self) -> &[PublishedFile] {
        &self.files
    }

    /// Leave out the files that somebody else has replaced. Their photos then count as not
    /// published, and get another name.
    pub(super) fn forget_taken_over(&mut self) {
        self.files.retain(|file| !file.is_taken_over());
    }

    /// Note that `file` was written, in place of what was at its path.
    pub(super) fn insert(&mut self, file: PublishedFile) {
        match self.files.iter_mut().find(|known| known.path == file.path) {
            Some(known) => *known = file,
            None => self.files.push(file),
        }
    }
}
