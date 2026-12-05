//! Segmentation models in a directory the user installed them into.
//!
//! The layout is the output of `python -m rohditor_ml.masks.export`
//! (`ml/masks.md`): one folder per model with a `model.onnx`. Weights are never
//! shipped or downloaded; the frontend passes the directory in.

use std::path::{Path, PathBuf};
use std::sync::Arc;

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

    /// The models in `<data directory>/models/masks`, next to the neural demosaic model
    /// (`crate::models`), which the CLI shares.
    #[must_use]
    pub fn in_data_directory(data_directory: &Path, backend: Backend) -> Self {
        Self::new(&data_directory.join("models").join("masks"), backend)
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

/// The models a frontend installed into its data directory, as the provider for a
/// [`MaskService`](super::MaskService). They run on the GPU when ONNX Runtime can, unless
/// `cpu_only`. Without a data directory (`None`) every request fails saying so.
///
/// Nothing is read here: a missing model shows up when a request needs it, and installing one
/// later needs no restart (a failed load is not remembered by the service).
#[must_use]
pub fn installed_mask_models(
    data_directory: Option<&Path>,
    cpu_only: bool,
) -> Arc<dyn MaskModelProvider> {
    match data_directory {
        Some(directory) => {
            let backend = if cpu_only { Backend::Cpu } else { Backend::Gpu };
            Arc::new(MaskModelDirectory::in_data_directory(directory, backend))
        }
        None => Arc::new(NoDataDirectory),
    }
}

/// The frontend could not tell where models would be installed.
struct NoDataDirectory;

impl MaskModelProvider for NoDataDirectory {
    fn load(&self, _kind: AiMaskKind) -> Result<Segmenter, NeuralError> {
        Err(NeuralError::Runtime {
            reason: "the Rohditor data directory is unknown, so no mask models can be found"
                .to_owned(),
        })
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
    fn the_models_live_beside_the_neural_demosaic_model() {
        let directory = MaskModelDirectory::in_data_directory(Path::new("/data"), Backend::Cpu);
        assert_eq!(
            directory.path(AiMaskKind::Sky),
            Path::new("/data/models/masks/skyseg/model.onnx")
        );
    }

    #[test]
    fn without_a_data_directory_a_request_fails_saying_why() {
        let provider = installed_mask_models(None, false);
        let Err(error) = provider.load(AiMaskKind::Subject) else {
            panic!("there are no models without a data directory");
        };
        assert!(error.to_string().contains("data directory"), "{error}");
        // With one, a model that is not there is reported as missing, not as a broken setup.
        let provider = installed_mask_models(Some(Path::new("/nonexistent")), true);
        assert!(matches!(
            provider.load(AiMaskKind::Subject),
            Err(NeuralError::ModelMissing { .. })
        ));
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
