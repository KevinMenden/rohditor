//! Model files and their identity.
//!
//! Models are not in git and not pinned: any ONNX export of the v1 layout can
//! be used. Its identity for caches is the sha256 of its bytes, so swapping the
//! installed model never reuses results from the previous one.

use std::fmt;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::NeuralError;

/// `version` of `ml/contract.json` this crate implements (packing, balance,
/// tiling). Models are assumed to be trained against it.
pub const CONTRACT_VERSION: u32 = 1;

/// Contract namespace for manifest-backed model packages (`.dtmodel`).
pub const PACKAGE_CONTRACT_VERSION: u32 = 2;

/// Contract namespace for static WGSL graphs (`graph.json` + `weights.bin`).
pub const WGSL_GRAPH_CONTRACT_VERSION: u32 = 3;

const PACKAGE_HASH_DOMAIN: &[u8] = b"rohditor-model-package-v1\0";
const WGSL_GRAPH_HASH_DOMAIN: &[u8] = b"rohditor-wgsl-graph-v1\0";
const HASH_CHUNK_BYTES: usize = 64 * 1024;

/// Identity of a model's numerical behavior: the contract version and the
/// hash of its file (or manifest + ONNX files for a model package). Part of
/// every cache key over neural results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModelId {
    pub contract_version: u32,
    pub sha256: [u8; 32],
}

impl ModelId {
    /// Identity for a manifest-backed model package from its `config.json`
    /// hash and the `(filename, sha256)` pairs of the ONNX components used.
    #[must_use]
    pub fn from_package(manifest_sha256: [u8; 32], components: &[(&str, [u8; 32])]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(PACKAGE_HASH_DOMAIN);
        hasher.update(manifest_sha256);
        for &(name, hash) in components {
            hasher.update((name.len() as u64).to_le_bytes());
            hasher.update(name.as_bytes());
            hasher.update(hash);
        }
        Self {
            contract_version: PACKAGE_CONTRACT_VERSION,
            sha256: hasher.finalize().into(),
        }
    }

    /// Identity for a static WGSL graph from the SHA-256 digests of its
    /// `graph.json` and `weights.bin`.
    #[must_use]
    pub fn from_wgsl_graph(graph_sha256: [u8; 32], weights_sha256: [u8; 32]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(WGSL_GRAPH_HASH_DOMAIN);
        hasher.update(graph_sha256);
        hasher.update(weights_sha256);
        Self {
            contract_version: WGSL_GRAPH_CONTRACT_VERSION,
            sha256: hasher.finalize().into(),
        }
    }

    /// Lowercase hex of [`Self::sha256`].
    #[must_use]
    pub fn sha256_hex(&self) -> String {
        self.sha256
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

impl fmt::Display for ModelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "contract v{} sha256 {}",
            self.contract_version,
            self.sha256_hex()
        )
    }
}

/// Streaming SHA-256 of a file on disk without buffering the whole file in
/// memory.
pub fn hash_file(path: &Path) -> Result<[u8; 32], NeuralError> {
    let display = path.display().to_string();
    let mut file = std::fs::File::open(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => NeuralError::ModelMissing {
            path: display.clone(),
        },
        _ => NeuralError::ModelUnreadable {
            path: display.clone(),
            reason: error.to_string(),
        },
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; HASH_CHUNK_BYTES];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| NeuralError::ModelUnreadable {
                path: display.clone(),
                reason: error.to_string(),
            })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().into())
}

/// Model bytes and the identity derived from them.
pub struct ModelFile {
    id: ModelId,
    bytes: Vec<u8>,
}

impl ModelFile {
    #[must_use]
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self {
            id: ModelId {
                contract_version: CONTRACT_VERSION,
                sha256: Sha256::digest(&bytes).into(),
            },
            bytes,
        }
    }

    /// The identity that [`Self::read`] gives the model at `path`, without keeping its bytes.
    pub fn id_of(path: &Path) -> Result<ModelId, NeuralError> {
        Ok(ModelId {
            contract_version: CONTRACT_VERSION,
            sha256: hash_file(path)?,
        })
    }

    pub fn read(path: &Path) -> Result<Self, NeuralError> {
        let display = path.display().to_string();
        let bytes = std::fs::read(path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => NeuralError::ModelMissing {
                path: display.clone(),
            },
            _ => NeuralError::ModelUnreadable {
                path: display.clone(),
                reason: error.to_string(),
            },
        })?;
        Ok(Self::from_bytes(bytes))
    }

    #[must_use]
    pub const fn id(&self) -> ModelId {
        self.id
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl fmt::Debug for ModelFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelFile")
            .field("id", &self.id)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_id_is_the_sha256_of_the_bytes() {
        let model = ModelFile::from_bytes(b"abc".to_vec());
        assert_eq!(
            model.id().sha256_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(model.id().contract_version, CONTRACT_VERSION);
        assert_ne!(model.id(), ModelFile::from_bytes(b"abd".to_vec()).id());
    }

    #[test]
    fn a_missing_file_is_reported_as_missing() {
        let error = ModelFile::read(Path::new("/nonexistent/model.onnx")).expect_err("no file");
        assert!(matches!(error, NeuralError::ModelMissing { .. }));
        let hash_error = hash_file(Path::new("/nonexistent/model.onnx")).expect_err("no file");
        assert!(matches!(hash_error, NeuralError::ModelMissing { .. }));
    }

    #[test]
    fn hash_file_matches_in_memory_digest_across_multiple_chunks() {
        let dir = std::env::temp_dir().join(format!("rohditor-neural-hash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("payload.bin");
        // Larger than HASH_CHUNK_BYTES (64 KiB) to exercise multi-read streaming.
        let payload: Vec<u8> = (0..(HASH_CHUNK_BYTES * 2 + 123))
            .map(|i| (i % 251) as u8)
            .collect();
        std::fs::write(&file, &payload).expect("write payload");
        let streamed = hash_file(&file).expect("hash_file");
        let in_memory = ModelFile::from_bytes(payload).id().sha256;
        assert_eq!(streamed, in_memory);
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn package_model_id_changes_when_manifest_filename_order_or_weights_change() {
        let manifest_a = [1_u8; 32];
        let manifest_b = [2_u8; 32];
        let weights_a = [3_u8; 32];
        let weights_b = [4_u8; 32];

        let base =
            ModelId::from_package(manifest_a, &[("a.onnx", weights_a), ("b.onnx", weights_b)]);
        assert_eq!(base.contract_version, PACKAGE_CONTRACT_VERSION);
        assert_ne!(
            base,
            ModelId::from_package(manifest_b, &[("a.onnx", weights_a), ("b.onnx", weights_b)])
        );
        assert_ne!(
            base,
            ModelId::from_package(manifest_a, &[("c.onnx", weights_a), ("b.onnx", weights_b)])
        );
        assert_ne!(
            base,
            ModelId::from_package(manifest_a, &[("b.onnx", weights_b), ("a.onnx", weights_a)])
        );
        assert_ne!(
            base,
            ModelId::from_package(manifest_a, &[("a.onnx", weights_b), ("b.onnx", weights_b)])
        );
    }

    #[test]
    fn wgsl_graph_model_id_is_distinct_and_sensitive_to_both_digests() {
        let graph_a = [1_u8; 32];
        let graph_b = [2_u8; 32];
        let weights_a = [3_u8; 32];
        let weights_b = [4_u8; 32];

        let base = ModelId::from_wgsl_graph(graph_a, weights_a);
        assert_eq!(base.contract_version, WGSL_GRAPH_CONTRACT_VERSION);
        assert_ne!(base, ModelFile::from_bytes(b"abc".to_vec()).id());
        assert_ne!(base, ModelId::from_wgsl_graph(graph_b, weights_a));
        assert_ne!(base, ModelId::from_wgsl_graph(graph_a, weights_b));
        assert_ne!(
            base,
            ModelId::from_package(graph_a, &[("weights.bin", weights_a)])
        );
    }
}
