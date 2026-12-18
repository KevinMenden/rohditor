//! Rohditor's Subject and Sky segmentation models and the interactive model of object selection
//! from the model registry ([`crate::models`]), as the provider for a
//! [`MaskService`](super::MaskService).

use std::path::Path;
use std::sync::Arc;

use rohditor_neural::{Backend, InteractiveSegmenter, NeuralError, Segmenter};

use super::{AiMaskKind, MaskModelProvider, spec};
use crate::models::{ModelRegistry, ModelRole, PluginModels};

/// Loads the registry's Subject, Sky and interactive models, on the GPU when possible.
#[derive(Debug, Clone)]
pub struct RegistryMaskModels {
    registry: ModelRegistry,
    backend: Backend,
}

impl RegistryMaskModels {
    #[must_use]
    pub const fn new(registry: ModelRegistry, backend: Backend) -> Self {
        Self { registry, backend }
    }
}

/// The registry role of the model that makes masks of `kind`.
const fn role(kind: AiMaskKind) -> ModelRole {
    ModelRole::for_ai_mask(kind)
}

impl MaskModelProvider for RegistryMaskModels {
    fn load(&self, kind: AiMaskKind) -> Result<Segmenter, NeuralError> {
        let no_model = || NeuralError::Runtime {
            reason: format!("there is no model for {} masks", role(kind)),
        };
        let spec = spec(kind).ok_or_else(no_model)?;
        let path = self
            .registry
            .rohditor_path(role(kind))
            .ok_or_else(no_model)?;
        Segmenter::load(&path, spec, self.backend)
    }

    /// Interactive models only come as packages, so a missing one is reported with the models
    /// directory, where a package would be installed.
    fn load_interactive(
        &self,
        selected: Option<&str>,
    ) -> Result<InteractiveSegmenter, NeuralError> {
        let listing = self.registry.available();
        let model = listing
            .active(ModelRole::InteractiveMask, selected)
            .ok_or_else(|| NeuralError::ModelMissing {
                path: self.registry.directory().display().to_string(),
            })?;
        InteractiveSegmenter::load_package(&model.path, self.backend)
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
    installed_mask_models_with_plugins(data_directory, cpu_only, PluginModels::default())
}

/// The installed mask models plus a live view of enabled plugin model packs.
#[must_use]
pub fn installed_mask_models_with_plugins(
    data_directory: Option<&Path>,
    cpu_only: bool,
    plugins: PluginModels,
) -> Arc<dyn MaskModelProvider> {
    match data_directory {
        Some(directory) => {
            let backend = if cpu_only { Backend::Cpu } else { Backend::Gpu };
            Arc::new(RegistryMaskModels::new(
                ModelRegistry::new(directory).with_plugins(plugins),
                backend,
            ))
        }
        None => Arc::new(NoDataDirectory),
    }
}

/// The frontend could not tell where models would be installed.
struct NoDataDirectory;

impl NoDataDirectory {
    fn error() -> NeuralError {
        NeuralError::Runtime {
            reason: "the Rohditor data directory is unknown, so no mask models can be found"
                .to_owned(),
        }
    }
}

impl MaskModelProvider for NoDataDirectory {
    fn load(&self, _kind: AiMaskKind) -> Result<Segmenter, NeuralError> {
        Err(Self::error())
    }

    fn load_interactive(&self, _: Option<&str>) -> Result<InteractiveSegmenter, NeuralError> {
        Err(Self::error())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn models_are_found_where_the_export_script_writes_them() {
        let registry = ModelRegistry::new(Path::new("/data"));
        assert_eq!(
            registry.rohditor_path(role(AiMaskKind::Subject)).as_deref(),
            Some(Path::new("/data/models/masks/birefnet-lite/model.onnx"))
        );
        assert_eq!(
            registry.rohditor_path(role(AiMaskKind::Sky)).as_deref(),
            Some(Path::new("/data/models/masks/skyseg/model.onnx"))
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
        assert!(matches!(
            provider.load(AiMaskKind::Sky),
            Err(NeuralError::ModelMissing { .. })
        ));
        // Interactive models are packages: a missing one points at the models directory.
        match provider.load_interactive(None) {
            Err(NeuralError::ModelMissing { path }) => {
                assert_eq!(Path::new(&path), Path::new("/nonexistent/models"));
            }
            other => panic!("expected a missing model, got {other:?}"),
        }
        // Object masks come from clicks, never from the detecting models.
        assert!(provider.load(AiMaskKind::Object).is_err());
    }
}
