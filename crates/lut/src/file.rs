//! `.cube` files on disk: what identifies one, and where a folder of photos keeps those it uses.

use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use crate::{CUBE_MAX_FILE_BYTES, CubeError};

/// The suffix of a **Shared LUT**: a `.cube` file, unchanged, named by its [`content_hash`].
pub const SHARED_LUT_SUFFIX: &str = ".rohlut";

/// SHA-256 of a file's contents in lowercase hexadecimal, as recipes refer to a LUT.
#[must_use]
pub fn content_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Where `folder` keeps the LUT that a valid recipe calls `content_hash`.
#[must_use]
pub fn shared_lut_path(folder: &Path, content_hash: &str) -> PathBuf {
    folder.join(format!("{content_hash}{SHARED_LUT_SUFFIX}"))
}

/// The contents of `path`, unless it is larger than any LUT may be.
///
/// # Errors
///
/// When the file cannot be read or is too large.
pub fn read_cube_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    // One byte more than allowed, so that a file which is too large shows.
    File::open(path)?
        .take(CUBE_MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > CUBE_MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            CubeError::TooLarge,
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_larger_than_any_lut_is_refused() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let path = shared_lut_path(folder.path(), &content_hash(b""));
        let name = path.file_name().and_then(|name| name.to_str());
        assert_eq!(
            name,
            Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855.rohlut")
        );
        let file = File::create(&path).expect("create");
        file.set_len(CUBE_MAX_FILE_BYTES as u64).expect("grow");
        assert_eq!(
            read_cube_file(&path).expect("read").len(),
            CUBE_MAX_FILE_BYTES
        );
        file.set_len(CUBE_MAX_FILE_BYTES as u64 + 1).expect("grow");
        let error = read_cube_file(&path).expect_err("too large");
        assert_eq!(error.to_string(), CubeError::TooLarge.to_string());
    }
}
