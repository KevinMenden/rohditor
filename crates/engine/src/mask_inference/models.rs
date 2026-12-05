//! Segmentation models in a directory the user installed them into.
//!
//! The layout is the output of `python -m rohditor_ml.masks.export`
//! (`ml/masks.md`): one folder per model with a `model.onnx`. Weights are never
//! shipped or downloaded; the frontend passes the directory in.

use std::path::{Path, PathBuf};

use rohditor_neural::{Backend, NeuralError, Segmenter};

use super::{AiMaskKind, MaskModelProvider, spec};

/// Loads the models of `<root>/birefnet-lite` and `<root>/skyseg`, on the GPU
/// when possible.
#[derive(Debug, Clone)]
pub struct MaskModelDirectory {
    root: PathBuf,
    backend: Backend,
}

impl MaskModelDirectory {
    #[must_use]
    pub fn new(root: &Path, backend: Backend) -> Self {
        Self {
            root: root.to_owned(),
            backend,
        }
    }

    /// Where the model of `kind` is (or would be) installed.
    #[must_use]
    pub fn path(&self, kind: AiMaskKind) -> PathBuf {
        let folder = match kind {
            AiMaskKind::Subject => "birefnet-lite",
            AiMaskKind::Sky => "skyseg",
        };
        self.root.join(folder).join("model.onnx")
    }
}

impl MaskModelProvider for MaskModelDirectory {
    fn load(&self, kind: AiMaskKind) -> Result<Segmenter, NeuralError> {
        Segmenter::load(&self.path(kind), spec(kind), self.backend)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_found_where_the_export_script_writes_them() {
        let directory = MaskModelDirectory::new(Path::new("/models"), Backend::Cpu);
        assert_eq!(
            directory.path(AiMaskKind::Subject),
            Path::new("/models/birefnet-lite/model.onnx")
        );
        assert_eq!(
            directory.path(AiMaskKind::Sky),
            Path::new("/models/skyseg/model.onnx")
        );
    }

    #[test]
    fn a_missing_model_is_reported_as_missing() {
        let directory = MaskModelDirectory::new(Path::new("/nonexistent"), Backend::Cpu);
        assert!(matches!(
            directory.load(AiMaskKind::Sky),
            Err(NeuralError::ModelMissing { .. })
        ));
    }
}
