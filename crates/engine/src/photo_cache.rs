//! The files behind the caches that keep one small result per photo between runs, such as
//! `noise_cache` and `camera_look_cache`: one JSON file per result, named after a hash of what
//! the result depends on.
//!
//! The file repeats those inputs, and they are compared on load, so a hash collision or a stray
//! file is a miss. Entries nobody reads any more are left for the user's cache cleanup, like the
//! thumbnails.

use std::fs;
use std::io;
use std::path::Path;

use rohditor_raw::SourceIdentity;
use rohditor_sidecar::write_transactionally;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// `result` puts its own named fields next to these.
#[derive(Serialize, Deserialize)]
struct Stored<I, R> {
    version: u32,
    inputs: I,
    #[serde(flatten)]
    result: R,
}

/// The result in `file`, or `None` when there is none, it cannot be read, or it was made by
/// another `version` or from other `inputs`.
pub(crate) fn load<I, R>(file: &Path, version: u32, inputs: &I) -> Option<R>
where
    I: DeserializeOwned + PartialEq,
    R: DeserializeOwned,
{
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::debug!(%error, file = %file.display(), "cached result unreadable");
            return None;
        }
    };
    let stored: Stored<I, R> = serde_json::from_slice(&bytes)
        .inspect_err(|error| {
            tracing::debug!(%error, file = %file.display(), "cached result corrupt");
        })
        .ok()?;
    (stored.version == version && stored.inputs == *inputs).then_some(stored.result)
}

/// Store `result`, replacing what was there. A failure only costs working it out again, so it is
/// logged, not returned.
pub(crate) fn store<I: Serialize, R: Serialize>(file: &Path, version: u32, inputs: &I, result: R) {
    let stored = Stored {
        version,
        inputs,
        result,
    };
    let written = serde_json::to_vec(&stored)
        .map_err(io::Error::other)
        .and_then(|bytes| write_transactionally(file, &bytes));
    if let Err(error) = written {
        tracing::warn!(%error, file = %file.display(), "could not store a cached result");
    }
}

/// A filename-safe hash (FNV-1a, so it is the same in every build).
pub(crate) struct KeyHash(u64);

impl KeyHash {
    /// `kind` keeps the results of different caches apart.
    pub(crate) fn new(kind: &str, version: u32) -> Self {
        let mut hash = Self(0xcbf2_9ce4_8422_2325);
        hash.add(kind.as_bytes());
        hash.add(&version.to_le_bytes());
        hash
    }

    pub(crate) fn add(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
        // Separator, so adjacent fields cannot run into each other.
        self.0 ^= 0xff;
        self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
    }

    pub(crate) fn add_identity(&mut self, identity: &SourceIdentity) {
        self.add(&identity.size_bytes.to_le_bytes());
        for value in [
            identity.modified_unix_nanos,
            identity.filesystem_device.map(u128::from),
            identity.filesystem_inode.map(u128::from),
        ] {
            match value {
                Some(value) => {
                    self.add(&[1]);
                    self.add(&value.to_le_bytes());
                }
                None => self.add(&[0]),
            }
        }
    }

    pub(crate) fn finish(self) -> String {
        format!("{:016x}", self.0)
    }
}
