//! Recognizes a file that was written before.

use std::fs::{File, Metadata};
use std::io;
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// What a file was when it was written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FileStamp {
    bytes: u64,
    modified: Option<String>,
    sha256: String,
}

impl FileStamp {
    pub(super) fn of(path: &Path) -> io::Result<Self> {
        let metadata = path.metadata()?;
        Ok(Self {
            bytes: metadata.len(),
            modified: modified(&metadata),
            sha256: content_hash(path)?,
        })
    }

    /// Whether the file at `path` still has the same content. It is only read when its time
    /// changed, as copying the folder or a sync app may do.
    pub(super) fn matches(&self, path: &Path) -> bool {
        let Ok(metadata) = path.metadata() else {
            return false;
        };
        metadata.len() == self.bytes
            && ((self.modified.is_some() && modified(&metadata) == self.modified)
                || content_hash(path).is_ok_and(|hash| hash == self.sha256))
    }
}

/// When the file was changed last, in nanoseconds before or after 1970.
pub(super) fn modified(metadata: &Metadata) -> Option<String> {
    let time = metadata.modified().ok()?;
    Some(match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_nanos().to_string(),
        Err(before) => format!("-{}", before.duration().as_nanos()),
    })
}

fn content_hash(path: &Path) -> io::Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}
