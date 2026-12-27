//! Rohditor's Subject and Sky segmentation models and the interactive model of object selection
//! from the model registry ([`crate::models`]), as the provider for a
//! [`MaskService`](super::MaskService).

use std::path::Path;
use std::sync::Arc;

use rohditor_neural::{Backend, InteractiveSegmenter, NeuralError, Segmenter};

use super::{AiMaskKind, LoadedSegmenter, MaskGpuAccess, MaskModelProvider, spec};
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
        self.load_with_gpu(kind, &MaskGpuAccess::none())
            .map(|loaded| loaded.into_parts().0)
    }

    fn load_with_gpu(
        &self,
        kind: AiMaskKind,
        gpu: &MaskGpuAccess<'_>,
    ) -> Result<LoadedSegmenter, NeuralError> {
        let no_model = || NeuralError::Runtime {
            reason: format!("there is no model for {} masks", role(kind)),
        };
        let spec = spec(kind).ok_or_else(no_model)?;
        let path = self
            .registry
            .rohditor_path(role(kind))
            .ok_or_else(no_model)?;
        if self.backend == Backend::Gpu
            && let Some(dir) = path.parent()
            && rohditor_neural_gpu::has_graph(dir)
        {
            // Never let a leftover graph override a removed or unreadable model.onnx.
            let digest = rohditor_neural::hash_file(&path)?;
            let source_sha256: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
            if let Some(lease) = gpu.borrow() {
                let loaded = rohditor_neural_gpu::WgslRunner::load_for_source(
                    dir,
                    &source_sha256,
                    lease.device().clone(),
                    lease.queue().clone(),
                );
                match loaded {
                    Ok(Some(runner)) => {
                        let id = runner.model_id();
                        tracing::info!(
                            dir = %dir.display(),
                            backend = %rohditor_neural::TileRunner::description(&runner),
                            id = %id,
                            "segmentation model loaded"
                        );
                        // Keep the lease held inside `LoadedSegmenter` until the runner drops.
                        return Ok(LoadedSegmenter::gpu(
                            Segmenter::new(Box::new(runner), spec, id),
                            lease,
                        ));
                    }
                    Ok(None) => {
                        drop(lease);
                        tracing::warn!(
                            dir = %dir.display(),
                            onnx = %path.display(),
                            "WGSL graph does not match model.onnx checksum; falling back to ONNX Runtime"
                        );
                    }
                    Err(error) => {
                        drop(lease);
                        tracing::warn!(
                            dir = %dir.display(),
                            %error,
                            "WGSL mask runner failed to load; falling back to ONNX Runtime"
                        );
                    }
                }
            }
        }
        Segmenter::load(&path, spec, self.backend).map(LoadedSegmenter::cpu)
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

    fn optional_gpu_device() -> Option<super::super::MaskGpuDevice> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .ok()?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
        Some(super::super::MaskGpuDevice { device, queue })
    }

    #[test]
    fn cpu_backend_ignores_wgsl_graph_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sky_dir = dir.path().join("models/masks/skyseg");
        std::fs::create_dir_all(&sky_dir).expect("create sky dir");
        std::fs::write(sky_dir.join(rohditor_neural_gpu::GRAPH_FILE), b"not json").expect("graph");
        std::fs::write(sky_dir.join(rohditor_neural_gpu::WEIGHTS_FILE), b"").expect("weights");

        let provider = installed_mask_models(Some(dir.path()), true);
        let result = provider.load_with_gpu(AiMaskKind::Sky, &MaskGpuAccess::none());
        assert!(matches!(result, Err(NeuralError::ModelMissing { .. })));
    }

    #[test]
    #[ignore = "needs a wgpu adapter"]
    fn corrupt_wgsl_graph_falls_back_to_onnx_runtime() {
        let _guard = crate::preview_cache::test_support::gpu_test_guard();
        let Some(gpu) = optional_gpu_device() else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let sky_dir = dir.path().join("models/masks/skyseg");
        std::fs::create_dir_all(&sky_dir).expect("create sky dir");
        std::fs::write(sky_dir.join("model.onnx"), b"not an onnx model").expect("onnx");
        std::fs::write(sky_dir.join(rohditor_neural_gpu::GRAPH_FILE), b"{bad json").expect("graph");
        std::fs::write(sky_dir.join(rohditor_neural_gpu::WEIGHTS_FILE), b"").expect("weights");

        let provider = installed_mask_models(Some(dir.path()), false);
        let result = provider.load_with_gpu(AiMaskKind::Sky, &MaskGpuAccess::from_device(&gpu));
        assert!(matches!(result, Err(NeuralError::Runtime { .. })));
    }

    #[test]
    #[ignore = "needs a wgpu adapter"]
    fn leftover_wgsl_graph_without_model_onnx_reports_missing() {
        let _guard = crate::preview_cache::test_support::gpu_test_guard();
        let Some(gpu) = optional_gpu_device() else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let sky_dir = dir.path().join("models/masks/skyseg");
        std::fs::create_dir_all(&sky_dir).expect("create sky dir");
        let graph = r#"{"format":"rohditor-wgsl-graph","version":1,"sha256":"0000","input":0,"output":1,"tensors":[{"name":"in","shape":[1,3,4,4]},{"name":"out","shape":[1,1,4,4]}],"ops":[{"op":"conv","input":0,"output":1,"residual":null,"kernel":[1,1],"dilation":[1,1],"pads":[0,0,0,0],"relu":false,"weight":[0,3],"bias":[12,1]}]}"#;
        std::fs::write(sky_dir.join(rohditor_neural_gpu::GRAPH_FILE), graph).expect("graph");
        std::fs::write(sky_dir.join(rohditor_neural_gpu::WEIGHTS_FILE), [0_u8; 16])
            .expect("weights");

        let provider = installed_mask_models(Some(dir.path()), false);
        let result = provider.load_with_gpu(AiMaskKind::Sky, &MaskGpuAccess::from_device(&gpu));
        assert!(matches!(result, Err(NeuralError::ModelMissing { .. })));
    }

    #[test]
    #[ignore = "needs a wgpu adapter"]
    fn mismatched_wgsl_graph_sha256_falls_back_to_onnx_runtime() {
        let _guard = crate::preview_cache::test_support::gpu_test_guard();
        let Some(gpu) = optional_gpu_device() else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let sky_dir = dir.path().join("models/masks/skyseg");
        std::fs::create_dir_all(&sky_dir).expect("create sky dir");
        std::fs::write(sky_dir.join("model.onnx"), b"new model bytes").expect("onnx");
        let graph = r#"{"format":"rohditor-wgsl-graph","version":1,"sha256":"deadbeef","input":0,"output":1,"tensors":[{"name":"in","shape":[1,3,4,4]},{"name":"out","shape":[1,1,4,4]}],"ops":[{"op":"conv","input":0,"output":1,"residual":null,"kernel":[1,1],"dilation":[1,1],"pads":[0,0,0,0],"relu":false,"weight":[0,3],"bias":[12,1]}]}"#;
        std::fs::write(sky_dir.join(rohditor_neural_gpu::GRAPH_FILE), graph).expect("graph");
        std::fs::write(sky_dir.join(rohditor_neural_gpu::WEIGHTS_FILE), [0_u8; 16])
            .expect("weights");

        let provider = installed_mask_models(Some(dir.path()), false);
        // Should ignore the stale WGSL graph and try to load `model.onnx` via ORT.
        let result = provider.load_with_gpu(AiMaskKind::Sky, &MaskGpuAccess::from_device(&gpu));
        assert!(matches!(result, Err(NeuralError::Runtime { .. })));
    }

    #[test]
    #[ignore = "needs a wgpu adapter"]
    fn gpu_backend_loads_wgsl_graph_with_wgsl_model_id() {
        let _guard = crate::preview_cache::test_support::gpu_test_guard();
        let Some(gpu) = optional_gpu_device() else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let sky_dir = dir.path().join("models/masks/skyseg");
        std::fs::create_dir_all(&sky_dir).expect("create sky dir");
        let onnx_path = sky_dir.join("model.onnx");
        std::fs::write(&onnx_path, b"skyseg source bytes").expect("onnx");
        let digest = rohditor_neural::hash_file(&onnx_path).expect("hash onnx");
        let sha256: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let graph = format!(
            r#"{{"format":"rohditor-wgsl-graph","version":1,"sha256":"{sha256}","input":0,"output":1,"tensors":[{{"name":"in","shape":[1,3,4,4]}},{{"name":"out","shape":[1,1,4,4]}}],"ops":[{{"op":"conv","input":0,"output":1,"residual":null,"kernel":[1,1],"dilation":[1,1],"pads":[0,0,0,0],"relu":false,"weight":[0,3],"bias":[12,1]}}]}}"#
        );
        std::fs::write(sky_dir.join(rohditor_neural_gpu::GRAPH_FILE), graph).expect("graph");
        std::fs::write(sky_dir.join(rohditor_neural_gpu::WEIGHTS_FILE), [0_u8; 16])
            .expect("weights");

        let provider = installed_mask_models(Some(dir.path()), false);
        let loaded = provider
            .load_with_gpu(AiMaskKind::Sky, &MaskGpuAccess::from_device(&gpu))
            .expect("loads WGSL runner");
        assert!(loaded.uses_frontend_gpu());
        let segmenter = loaded.into_parts().0;
        assert_eq!(segmenter.execution_provider(), "GPU (WGSL)");
        assert_eq!(
            segmenter.model_id().contract_version,
            rohditor_neural::WGSL_GRAPH_CONTRACT_VERSION
        );
    }
}
