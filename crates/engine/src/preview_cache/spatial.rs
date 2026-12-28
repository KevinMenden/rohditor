//! Budgeted camera-source and capture caches, before optics and reduction.
use super::*;
use rohditor_core::{
    CancellationToken, CapturedCameraSource, DemosaicedCameraSource, OutputPolicy, PipelineError,
};
use rohditor_gpu::{
    GpuCapturedSource, GpuPreviewError, GpuPreviewFrame, GpuPreviewProcessor, GpuSensorNoise,
    GpuSpatialFullSource, GpuSpatialPreview, GpuSpatialProcessor, SpatialMetrics,
};
use rohditor_neural::ModelId;

#[path = "detail_images.rs"]
mod detail_images;
use detail_images::DetailImage;

#[path = "demosaiced_image.rs"]
mod demosaiced_image;
use demosaiced_image::DemosaicedImage;

#[path = "gpu_reconstruction.rs"]
mod gpu_reconstruction;

const CACHE_BUDGET: usize = 768 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PreCaptureKey {
    decoded: DecodedRawKey,
    crop: RawCropPolicy,
    demosaic: DemosaicAlgorithm,
    neural_model: Option<ModelId>,
    highlight: HighlightKey,
    profile: CameraProfileKey,
    version: u8,
}

impl PreCaptureKey {
    fn new(keys: &PreviewCacheKeys, options: PreviewOptions, recipe: &EditRecipe) -> Self {
        Self {
            decoded: keys.decoded.clone(),
            crop: options.render.raw_crop_policy,
            demosaic: options.render.demosaic,
            neural_model: keys.reconstructed.neural_model,
            highlight: keys.reconstructed.highlight.clone(),
            profile: camera_profile_key(&recipe.color.camera_profile),
            version: keys.reconstructed.reconstruction_version,
        }
    }
}

/// Identity of a neural camera source: everything up to and including the
/// demosaic (decoded frame, crop, highlights, profile, model). Edits after
/// the demosaic keep it, so they reuse one neural pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeuralKey(PreCaptureKey);

impl NeuralKey {
    pub fn new(keys: &PreviewCacheKeys, options: PreviewOptions, recipe: &EditRecipe) -> Self {
        Self(PreCaptureKey::new(keys, options, recipe))
    }
}

/// The neural demosaic result for one camera-source key. Kept apart from the
/// general `source` slot: it costs seconds of inference, so it survives
/// stand-in previews (which replace `source`) and the general retention budget.
struct NeuralSource {
    key: PreCaptureKey,
    source: DemosaicedCameraSource,
}

/// A camera source after the detail stage. Unlike its `source` key, it covers
/// the neural denoise strength, which changes the source's image in place.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CaptureKey {
    source: PreCaptureKey,
    neural_denoise: Option<u32>,
    settings: DetailKey,
    ceilings: [u32; 3],
    gpu: bool,
}

impl CaptureKey {
    fn new(source: PreCaptureKey, keys: &PreviewCacheKeys, ceilings: [f32; 3], gpu: bool) -> Self {
        Self {
            source,
            neural_denoise: keys.reconstructed.neural_denoise,
            settings: keys.reconstructed.detail.clone(),
            ceilings: ceilings.map(f32::to_bits),
            gpu,
        }
    }
}

/// The full-resolution working base of a recipe with **Retouch spots**, kept so that the
/// sliders of Source 1:1 do not convert and retouch the photo again.
struct RetouchedSource {
    key: DemosaicedBaseKey,
    sensor_gpu: bool,
    source: GpuSpatialFullSource,
}

#[derive(Default)]
pub(super) struct SpatialCache {
    pub recovery: Option<String>,
    source: Option<(PreCaptureKey, DemosaicedCameraSource)>,
    captured: Option<(CaptureKey, CapturedCameraSource)>,
    neural: Option<NeuralSource>,
    gpu_captured: Option<(CaptureKey, GpuCapturedSource)>,
    sensor_source: Option<(CaptureKey, rohditor_gpu::GpuDevelopedSource)>,
    /// Outlives `sensor_source`, which every step of a detail slider replaces.
    sensor_noise: GpuSensorNoise,
    /// What the images of a recipe with local detail are developed from.
    demosaiced: DemosaicedImage,
    /// Never kept next to `gpu_captured` or `sensor_source`: see [`Self::retouch_full`].
    retouched: Option<RetouchedSource>,
    /// Only filled for a recipe with local detail.
    detail_images: Vec<DetailImage>,
    sensor: Option<rohditor_gpu::GpuSensorProcessor>,
    gpu: Option<GpuSpatialProcessor>,
    gpu_display: Option<GpuPreviewProcessor>,
    device: Option<(wgpu::Device, wgpu::Queue)>,
    display: Option<(wgpu::Adapter, wgpu::TextureFormat)>,
}

impl std::fmt::Debug for SpatialCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpatialCache")
            .field("resident_bytes", &self.resident_bytes())
            .finish_non_exhaustive()
    }
}

impl SpatialCache {
    pub fn configure(
        &mut self,
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) {
        self.gpu = None;
        self.sensor = None;
        self.gpu_display = None;
        self.device = Some((device, queue));
        self.display = Some((adapter, target_format));
        self.clear_images();
    }

    pub fn clear_images(&mut self) {
        self.source = None;
        self.neural = None;
        self.captured = None;
        self.gpu_captured = None;
        self.sensor_source = None;
        self.sensor_noise = GpuSensorNoise::default();
        self.demosaiced.drop_image();
        self.retouched = None;
        self.detail_images.clear();
        self.recovery = None;
    }
    /// Previews moved to the CPU, by choice or after a GPU failure.
    pub fn release_gpu_images(&mut self) {
        self.gpu_captured = None;
        self.gpu = None;
        self.sensor_source = None;
        self.demosaiced.drop_image();
        self.retouched = None;
        self.detail_images.clear();
        self.gpu_display = None;
        self.recovery = None;
    }
    pub fn resident_bytes(&self) -> usize {
        self.source.as_ref().map_or(0, |(_, s)| s.buffer_bytes())
            + self.captured.as_ref().map_or(0, |(_, s)| s.buffer_bytes())
            + self.neural.as_ref().map_or(0, |n| n.source.buffer_bytes())
    }

    /// Whether a camera source of `bytes` may stay in memory next to `retained_bytes` of other
    /// buffers. Reserves room for reference capture scratch, copy-on-write completion, optics, and
    /// existing preview buffers.
    fn retains(bytes: usize, retained_bytes: usize) -> bool {
        bytes
            .checked_mul(6)
            .and_then(|n| n.checked_add(retained_bytes))
            .is_some_and(|n| n <= rohditor_core::CPU_WORKING_SET_LIMIT_BYTES)
            && bytes <= CACHE_BUDGET / 2
    }

    /// Whether a CPU source-scale preview can start from a kept camera source: the sources stay in
    /// memory next to `retained_bytes` of other buffers, also while the preview renders with
    /// `render_bytes`. `key` names the camera source; a neural one that is ready is always kept,
    /// so nothing else has to be.
    pub fn fits_source_scale(
        &self,
        key: &NeuralKey,
        frame: &RawFrame,
        recipe: &EditRecipe,
        render_bytes: usize,
        retained_bytes: usize,
    ) -> bool {
        let limit = rohditor_core::CPU_WORKING_SET_LIMIT_BYTES;
        let image = (frame.info.width)
            .saturating_mul(frame.info.height)
            .saturating_mul(3 * size_of::<f32>());
        let neural = self.neural.as_ref().map_or(0, |n| n.source.buffer_bytes());
        let retained = retained_bytes.saturating_add(neural);
        let (source, develops) = if self.has_neural(key) {
            // The image at another denoise strength, its capture, and the output of optics.
            let developing = image.saturating_mul(3).saturating_add(retained);
            (0, developing <= limit)
        } else {
            (image, Self::retains(image, retained))
        };
        // The capture shares the camera source's image while no detail setting changes it.
        let captured = if rohditor_core::detail_is_active(recipe) {
            image
        } else {
            0
        };
        let rendering = [source, captured, render_bytes]
            .into_iter()
            .fold(retained, usize::saturating_add);
        develops && rendering <= limit
    }

    /// Whether the neural camera source for `key` is ready.
    pub fn has_neural(&self, key: &NeuralKey) -> bool {
        self.neural
            .as_ref()
            .is_some_and(|neural| neural.key == key.0)
    }

    /// Keep a finished neural camera source.
    pub fn install_neural(&mut self, key: NeuralKey, source: DemosaicedCameraSource) {
        self.neural = Some(NeuralSource { key: key.0, source });
    }

    /// The retained neural source for `key`, relabelled for `recipe`.
    fn neural_for(
        &self,
        key: &PreCaptureKey,
        recipe: &EditRecipe,
        options: PreviewOptions,
    ) -> Option<Result<DemosaicedCameraSource, PipelineError>> {
        self.neural
            .as_ref()
            .filter(|neural| neural.key == *key)
            .map(|neural| neural.source.clone().with_recipe(recipe, options))
    }

    /// The reconstruction for `recipe`, developed on the CPU: for a CPU preview, and for a tool
    /// that reads the developed photo (a picker, a mask overlay) while previews run on the GPU,
    /// if [`Self::read_back_reconstruction`] has nothing for it.
    /// What the GPU holds therefore stays; [`Self::release_gpu_images`] drops it.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &mut self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        _prefer_gpu: bool,
        retained_bytes: usize,
        cancellation: &CancellationToken,
    ) -> Result<ReconstructedPreview, PipelineError> {
        cancellation.checkpoint()?;
        let key = PreCaptureKey::new(keys, options, recipe);
        if self.source.as_ref().is_none_or(|(k, _)| k != &key) {
            self.source = None;
            self.captured = None;
            // An upload belongs to the camera source it was made from.
            self.gpu_captured = None;
        }
        let source = if let Some((_, source)) = &self.source {
            source.clone().with_recipe(recipe, options)?
        } else if let Some(neural) = self.neural_for(&key, recipe, options) {
            neural?
        } else {
            cpu.prepare_camera_source(frame, recipe, options, cancellation)?
        };
        let contract = source.detail_contract()?;
        let capture_key = CaptureKey::new(key.clone(), keys, contract.ceilings(), false);
        if self
            .captured
            .as_ref()
            .is_some_and(|(k, _)| k != &capture_key)
        {
            self.captured = None;
        }

        let retain = Self::retains(source.buffer_bytes(), retained_bytes);
        if !retain {
            self.source = None;
            self.captured = None;
        }
        if let Some((_, captured)) = &self.captured {
            let captured = captured.clone().with_recipe(recipe, options)?;
            return cpu.complete_camera_source(captured, cancellation);
        }
        if retain {
            self.source = Some((key, source.clone()));
        }
        let captured = source.capture_cpu(cancellation)?;
        cancellation.checkpoint()?;
        if retain {
            self.captured = Some((capture_key, captured.clone()));
        }
        cpu.complete_camera_source(captured, cancellation)
    }

    /// A local detail copy of the image: the same camera source, other detail settings.
    pub fn prepare_local_detail(
        &self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        variant: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        cancellation: &CancellationToken,
    ) -> Result<ReconstructedPreview, PipelineError> {
        let key = PreCaptureKey::new(keys, options, variant);
        let source = match &self.source {
            Some((stored, source)) if *stored == key => {
                source.clone().with_recipe(variant, options)?
            }
            _ => match self.neural_for(&key, variant, options) {
                Some(neural) => neural?,
                None => cpu.prepare_camera_source(frame, variant, options, cancellation)?,
            },
        };
        cpu.complete_camera_source(source.capture_cpu(cancellation)?, cancellation)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare_gpu(
        &mut self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        cancellation: &CancellationToken,
    ) -> Result<(GpuSpatialPreview, SpatialMetrics), GpuPreviewError> {
        let result =
            self.prepare_gpu_images(cpu, frame, recipe, options, keys, cancellation, false);
        self.record_gpu_result(&result);
        result.map(|(source, metrics)| match source {
            PreparedSpatial::Preview(preview) => (preview, metrics),
            PreparedSpatial::Full(_) => unreachable!("preview preparation returned a full source"),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare_gpu_full(
        &mut self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        cancellation: &CancellationToken,
    ) -> Result<(GpuSpatialFullSource, SpatialMetrics), GpuPreviewError> {
        let result = self.prepare_gpu_images(cpu, frame, recipe, options, keys, cancellation, true);
        self.record_gpu_result(&result);
        result.map(|(source, metrics)| match source {
            PreparedSpatial::Full(source) => (source, metrics),
            PreparedSpatial::Preview(_) => unreachable!("full preparation returned a preview"),
        })
    }

    /// Render `source` with the LUTs of `cpu`.
    pub fn render_gpu_full(
        &mut self,
        cpu: &CpuPipeline,
        source: &GpuSpatialFullSource,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        cancellation: &CancellationToken,
    ) -> Result<GpuPreviewFrame, GpuPreviewError> {
        let result = self.with_room(|cache| {
            if cache.gpu_display.is_none() {
                let (adapter, target_format) =
                    cache
                        .display
                        .as_ref()
                        .ok_or_else(|| GpuPreviewError::Unsupported {
                            reason: "preview display device is unavailable".into(),
                        })?;
                let (device, queue) =
                    cache
                        .device
                        .as_ref()
                        .ok_or_else(|| GpuPreviewError::Unsupported {
                            reason: "preview display device is unavailable".into(),
                        })?;
                cache.gpu_display = Some(GpuPreviewProcessor::new(
                    adapter,
                    device,
                    queue,
                    *target_format,
                )?);
            }
            let display = cache
                .gpu_display
                .as_mut()
                .expect("display processor initialized");
            display.set_luts(cpu.luts().clone());
            display.render_spatial_full_cancellable(
                source,
                recipe,
                output_policy,
                None,
                cancellation,
            )
        });
        self.record_gpu_result(&result);
        result
    }

    /// The source for `recipe` without the copies that mask layers blend in, see
    /// [`Self::prepare_gpu_images`].
    #[allow(clippy::too_many_arguments)]
    fn prepare_gpu_inner(
        &mut self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        cancellation: &CancellationToken,
        full_resolution: bool,
    ) -> Result<(PreparedSpatial, SpatialMetrics), GpuPreviewError> {
        if cancellation.is_cancelled() {
            return Err(GpuPreviewError::Cancelled);
        }
        // Dropped before anything else is allocated; the fit preview has no use for it.
        self.retouched = self
            .retouched
            .take()
            .filter(|retouched| full_resolution && retouched.key == keys.demosaiced);
        if let Some(retouched) = &self.retouched {
            return Ok((
                PreparedSpatial::Full(retouched.source.clone()),
                SpatialMetrics {
                    sensor_gpu: retouched.sensor_gpu,
                    estimated_gpu_bytes: retouched.source.estimated_bytes(),
                    ..SpatialMetrics::default()
                },
            ));
        }
        let key = PreCaptureKey::new(keys, options, recipe);
        let sensor_result = self.with_room(|cache| {
            cache.prepare_sensor(
                cpu,
                frame,
                recipe,
                options,
                keys,
                key.clone(),
                cancellation,
                full_resolution,
            )
        });
        let sensor_failure = match sensor_result {
            Ok(result) => {
                self.recovery = None;
                return Ok(result);
            }
            Err(GpuPreviewError::Cancelled) => return Err(GpuPreviewError::Cancelled),
            Err(error) => {
                self.sensor_source = None;
                self.demosaiced.drop_image();
                // Routing answers (an unsupported recipe, or one that does not fit the
                // budget) leave the device healthy, so its processors stay.
                if !error.is_routing() {
                    self.sensor = None;
                    self.gpu = None;
                    self.gpu_display = None;
                }
                tracing::warn!(%error, "GPU sensor development unavailable; using CPU sensor with GPU spatial/color processing");
                Some(error.to_string())
            }
        };
        if self
            .source
            .as_ref()
            .is_some_and(|(stored, _)| stored != &key)
        {
            self.source = None;
            self.captured = None;
            self.gpu_captured = None;
        }
        let source = if let Some((_, source)) = &self.source {
            source
                .clone()
                .with_recipe(recipe, options)
                .map_err(gpu_error)?
        } else {
            // Without the retained immutable camera source, the newly prepared
            // description has a new identity and cannot relabel an old upload.
            self.gpu_captured = None;
            match self.neural_for(&key, recipe, options) {
                Some(neural) => neural.map_err(gpu_error)?,
                None => cpu
                    .prepare_camera_source(frame, recipe, options, cancellation)
                    .map_err(gpu_error)?,
            }
        };
        let contract = source.detail_contract().map_err(gpu_error)?;
        let capture_key = CaptureKey::new(key.clone(), keys, contract.ceilings(), true);
        if self
            .gpu_captured
            .as_ref()
            .is_some_and(|(stored, _)| stored != &capture_key)
        {
            self.gpu_captured = None;
        }
        let description = cpu
            .describe_spatial_completion(&source, cancellation)
            .map_err(gpu_error)?;
        // Retaining the CPU source is an optimization, not a requirement for
        // resident GPU reuse. Leave room for subsequent CPU fallback scratch.
        if source.buffer_bytes() <= CACHE_BUDGET / 2
            && source
                .buffer_bytes()
                .checked_mul(6)
                .is_some_and(|bytes| bytes <= rohditor_core::CPU_WORKING_SET_LIMIT_BYTES)
        {
            self.source = Some((key, source.clone()));
        } else {
            self.source = None;
        }
        self.captured = None;
        if self.gpu.is_none() {
            let (device, queue) =
                self.device
                    .as_ref()
                    .ok_or_else(|| GpuPreviewError::Unsupported {
                        reason: "preview spatial device is unavailable".into(),
                    })?;
            self.gpu = Some(GpuSpatialProcessor::new(device, queue)?);
        }
        let mut source_metrics = SpatialMetrics::default();
        if self.gpu_captured.is_none() {
            let (resident, metrics) = self
                .gpu
                .as_mut()
                .expect("spatial processor initialized")
                .upload_captured_source(cpu, &source, cancellation)?;
            source_metrics = metrics;
            self.gpu_captured = Some((capture_key, resident));
        }
        let (_, resident) = self
            .gpu_captured
            .as_ref()
            .expect("resident source initialized");
        let spatial = self.gpu.as_mut().expect("spatial processor initialized");
        let (prepared, mut metrics) = if full_resolution {
            let mut metrics = SpatialMetrics {
                estimated_gpu_bytes: resident.estimated_bytes(),
                ..SpatialMetrics::default()
            };
            let full = spatial.full_resolution_source(resident, description, cancellation)?;
            let full = self.retouch_full(full, recipe, keys, &mut metrics, cancellation)?;
            (PreparedSpatial::Full(full), metrics)
        } else {
            let (preview, mut metrics) =
                spatial.reduce_preview(resident, description, cancellation)?;
            let preview = spatial.retouch_preview(preview, recipe, &mut metrics, cancellation)?;
            (PreparedSpatial::Preview(preview), metrics)
        };
        metrics.capture = source_metrics.capture;
        metrics.upload = source_metrics.upload;
        metrics.uploaded_bytes = source_metrics.uploaded_bytes;
        metrics.estimated_gpu_bytes = metrics
            .estimated_gpu_bytes
            .max(source_metrics.estimated_gpu_bytes);
        self.recovery = sensor_failure;
        Ok((prepared, metrics))
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_sensor(
        &mut self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        key: PreCaptureKey,
        cancellation: &CancellationToken,
        full_resolution: bool,
    ) -> Result<(PreparedSpatial, SpatialMetrics), GpuPreviewError> {
        let metadata =
            rohditor_core::SensorCameraMetadata::new(frame, recipe, options).map_err(gpu_error)?;
        if !rohditor_gpu::GpuSensorProcessor::supports(metadata.sensor()) {
            return Err(GpuPreviewError::UnsupportedEdits {
                reason: format!(
                    "GPU sensor {} / {} is unavailable",
                    metadata.sensor().highlight_execution().stable_name(),
                    metadata.sensor().demosaic().stable_name()
                ),
            });
        }
        let contract = metadata.detail_contract().map_err(gpu_error)?;
        let developed = self.sensor_source.as_ref();
        self.demosaiced.update(
            &key,
            developed.map(|(stored, source)| (&stored.source, source)),
        );
        let key = CaptureKey::new(key, keys, contract.ceilings(), true);
        if self
            .sensor_source
            .as_ref()
            .is_some_and(|(stored, _)| stored != &key)
        {
            self.sensor_source = None;
        }
        self.source = None;
        self.captured = None;
        self.gpu_captured = None;
        let (device, queue) = self
            .device
            .as_ref()
            .ok_or_else(|| GpuPreviewError::Unsupported {
                reason: "GPU sensor device unavailable".into(),
            })?;
        if self.sensor.is_none() {
            let (adapter, _) =
                self.display
                    .as_ref()
                    .ok_or_else(|| GpuPreviewError::Unsupported {
                        reason: "GPU sensor adapter unavailable".into(),
                    })?;
            self.sensor = Some(rohditor_gpu::GpuSensorProcessor::new(
                adapter, device, queue,
            )?);
        }
        if self.gpu.is_none() {
            self.gpu = Some(GpuSpatialProcessor::new(device, queue)?);
        }
        let mut metrics = SpatialMetrics {
            sensor_gpu: true,
            ..Default::default()
        };
        let cached_description = match self
            .sensor_source
            .as_ref()
            .map(|(_, source)| source.describe(cpu, frame, recipe, options, cancellation))
        {
            Some(Ok(description)) => Some(description),
            Some(Err(GpuPreviewError::BaseMismatch { .. })) => {
                self.sensor_source = None;
                None
            }
            Some(Err(error)) => return Err(error),
            None => None,
        };
        let description = if let Some(description) = cached_description {
            description
        } else {
            let (source, preparation) =
                self.develop_sensor(cpu, frame, recipe, options, &key.source, cancellation)?;
            metrics = preparation;
            let description = source.initial_description().clone();
            self.sensor_source = Some((key, source));
            description
        };
        let resident = self
            .sensor_source
            .as_ref()
            .expect("sensor source initialized")
            .1
            .captured();
        let spatial = self.gpu.as_mut().expect("spatial initialized");
        if full_resolution {
            metrics.estimated_gpu_bytes =
                metrics.estimated_gpu_bytes.max(resident.estimated_bytes());
            let full = spatial.full_resolution_source(resident, description, cancellation)?;
            let full = self.retouch_full(full, recipe, keys, &mut metrics, cancellation)?;
            Ok((PreparedSpatial::Full(full), metrics))
        } else {
            let (preview, mut reduction) =
                spatial.reduce_preview(resident, description, cancellation)?;
            let preview = spatial.retouch_preview(preview, recipe, &mut reduction, cancellation)?;
            metrics.spatial = reduction.spatial;
            metrics.retouch = reduction.retouch;
            metrics.readback_bytes += reduction.readback_bytes;
            metrics.submissions += reduction.submissions;
            metrics.estimated_gpu_bytes = metrics
                .estimated_gpu_bytes
                .max(reduction.estimated_gpu_bytes);
            Ok((PreparedSpatial::Preview(preview), metrics))
        }
    }

    /// `full` with the visible retouch spots of `recipe` applied, kept for the next render of
    /// the same base. `full` itself when there are none.
    fn retouch_full(
        &mut self,
        full: GpuSpatialFullSource,
        recipe: &EditRecipe,
        keys: &PreviewCacheKeys,
        metrics: &mut SpatialMetrics,
        cancellation: &CancellationToken,
    ) -> Result<GpuSpatialFullSource, GpuPreviewError> {
        if !recipe.retouch.is_active() {
            return Ok(full);
        }
        // Two sets of full-resolution planes and the displayed frames would exceed the GPU
        // budget from about 24 MP, so the camera-native source makes room for the retouched one
        // (which can then reuse its planes). A changed spot develops the sensor data again.
        self.sensor_source = None;
        self.gpu_captured = None;
        let source = self
            .gpu
            .as_mut()
            .expect("spatial processor initialized")
            .retouch_full(full, recipe, metrics, cancellation)?;
        self.retouched = Some(RetouchedSource {
            key: keys.demosaiced.clone(),
            sensor_gpu: metrics.sensor_gpu,
            source: source.clone(),
        });
        Ok(source)
    }

    fn record_gpu_result<T>(&mut self, result: &Result<T, GpuPreviewError>) {
        if let Err(error) = result
            && !matches!(error, GpuPreviewError::Cancelled)
        {
            self.recovery = Some(error.to_string());
            self.gpu_captured = None;
            self.sensor_source = None;
            self.demosaiced.drop_image();
            self.retouched = None;
            self.detail_images.clear();
            if !error.is_routing() {
                self.sensor = None;
                self.gpu = None;
                self.gpu_display = None;
            }
        }
    }
}

/// A clone shares the pixels on the GPU.
#[derive(Clone)]
enum PreparedSpatial {
    Preview(GpuSpatialPreview),
    Full(GpuSpatialFullSource),
}

impl PreparedSpatial {
    const fn is_full_resolution(&self) -> bool {
        matches!(self, Self::Full(_))
    }

    fn estimated_bytes(&self) -> u64 {
        match self {
            Self::Preview(preview) => preview.estimated_bytes(),
            Self::Full(source) => source.estimated_bytes(),
        }
    }

    /// This image with `copies` of the same kind, see [`GpuSpatialPreview::with_detail_copies`].
    fn with_detail_copies(
        self,
        copies: impl Iterator<Item = Self>,
    ) -> Result<Self, GpuPreviewError> {
        match self {
            Self::Preview(preview) => {
                let copies = copies.filter_map(|copy| match copy {
                    Self::Preview(copy) => Some(copy),
                    Self::Full(_) => None,
                });
                preview
                    .with_detail_copies(copies.collect())
                    .map(Self::Preview)
            }
            Self::Full(source) => {
                let copies = copies.filter_map(|copy| match copy {
                    Self::Full(copy) => Some(copy),
                    Self::Preview(_) => None,
                });
                source.with_detail_copies(copies.collect()).map(Self::Full)
            }
        }
    }
}

fn gpu_error(error: PipelineError) -> GpuPreviewError {
    if matches!(error, PipelineError::Cancelled) {
        GpuPreviewError::Cancelled
    } else {
        GpuPreviewError::InvalidInput {
            reason: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_failures_schedule_cpu_recovery_but_cancellation_does_not_evict() {
        let mut cache = SpatialCache::default();
        cache.record_gpu_result::<()>(&Err(GpuPreviewError::Cancelled));
        assert!(cache.recovery.is_none());

        cache.record_gpu_result::<()>(&Err(GpuPreviewError::Unsupported {
            reason: "simulated device loss".into(),
        }));
        assert_eq!(
            cache.recovery.as_deref(),
            Some("the selected wgpu device cannot support GPU processing: simulated device loss")
        );
        assert!(cache.gpu.is_none());
        assert!(cache.gpu_display.is_none());
        assert!(cache.gpu_captured.is_none());
    }

    #[test]
    fn a_recipe_over_budget_schedules_cpu_recovery_and_drops_resident_images() {
        let mut cache = SpatialCache::default();
        cache.record_gpu_result::<()>(&Err(GpuPreviewError::OverBudget {
            reason: "48 MP with defringe".into(),
        }));
        assert!(
            cache
                .recovery
                .as_deref()
                .is_some_and(|reason| reason.contains("48 MP with defringe"))
        );
        assert!(cache.gpu_captured.is_none());
        assert!(cache.sensor_source.is_none());
    }

    #[test]
    fn source_scale_starts_from_a_kept_source_only_while_everything_fits() {
        const GIB: usize = 1 << 30;
        let mut frame = crate::preview_cache::test_support::frame();
        let recipe = EditRecipe::default();
        let options = PreviewOptions::default();
        let mut fits = |cache: &SpatialCache, megapixels: usize, render_bytes, retained_bytes| {
            (frame.info.width, frame.info.height) = (1_000, megapixels * 1_000);
            let key = key_for(&frame, &recipe, options);
            cache.fits_source_scale(&key, &frame, &recipe, render_bytes, retained_bytes)
        };
        let cache = SpatialCache::default();
        assert!(fits(&cache, 24, GIB / 2, GIB / 4));
        assert!(!fits(&cache, 24, 2 * GIB, 0), "the render needs the room");
        assert!(!fits(&cache, 24, 0, GIB), "the other buffers need the room");
        assert!(!fits(&cache, 61, 0, 0));
    }

    /// Dropping a finished neural source would run the network again for the next step.
    #[test]
    fn a_ready_neural_source_of_24_mp_is_used_at_source_scale() {
        // At 24 MP a neural source and the levels of the fit view take about this much.
        const HELD: usize = 850_000_000;
        const RENDER: usize = 410_000_000;
        let mut frame = crate::preview_cache::test_support::developable_frame();
        let recipe = EditRecipe::default();
        let options = PreviewOptions::default();
        // Any source will do: the fixture has no model, and only the key and size count.
        let source = CpuPipeline::default()
            .prepare_camera_source(&frame, &recipe, options, &CancellationToken::new())
            .expect("the fixture develops");
        (frame.info.width, frame.info.height) = (6_000, 4_000);
        let key = key_for(&frame, &recipe, options);
        let mut cache = SpatialCache::default();
        assert!(!cache.fits_source_scale(&key, &frame, &recipe, RENDER, HELD));

        cache.install_neural(key.clone(), source);
        assert!(cache.fits_source_scale(&key, &frame, &recipe, RENDER, HELD));
        assert!(!cache.fits_source_scale(&key, &frame, &recipe, 2 * RENDER, 2 * HELD));
    }

    fn key_for(frame: &RawFrame, recipe: &EditRecipe, options: PreviewOptions) -> NeuralKey {
        let keys = PreviewCacheKeys::new(1, frame, recipe, options);
        NeuralKey::new(&keys, options, recipe)
    }
}

#[cfg(test)]
#[path = "sensor_tests.rs"]
mod sensor_tests;

#[cfg(test)]
#[path = "detail_latency_tests.rs"]
mod detail_latency_tests;
