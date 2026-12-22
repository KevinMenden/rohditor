//! Full-quality export using the same color kernels and parameters as preview.
//!
//! The source is resident RGBA32F. Output is quantized directly from f32 in
//! bounded bands, with one band in flight. CPU code only packs integer samples
//! for the codec. There is no half-float or display-texture export intermediate.
//! The HDR rendition of a gain-map export (`gain_map.rs`) is read back through
//! the same bands as unquantized f32.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use rohditor_core::{
    CancellationToken, CpuPipeline, DitherMode, ExportColorSpace, ExportImage, OutputBitDepth,
    OutputGeometry, OutputPolicy, OutputSharpening, OutputSize, ReconstructedPreview,
    RenderOptions,
};
use rohditor_edit::EditRecipe;
use rohditor_image::{DisplayColorSpace, DisplayRgbImage, ExtendedLinearRgbImage};
use rohditor_raw::RawFrame;

use crate::masks::coverage::BandCoverage;
use crate::preview::parameters::{build_parameters, set_extended_rendition};
use crate::preview::processor::{GpuPreviewProcessor, WORKGROUP_EDGE};
use crate::{GpuCapabilities, GpuPreviewError, GpuPreviewUpload};
use readback::{BandImage, BandOutput};

mod gain_map;
#[cfg(test)]
mod gain_map_tests;
#[cfg(test)]
mod mask_tests;
#[cfg(test)]
mod memory_tests;
mod readback;
#[cfg(test)]
mod retouch_tests;
mod staged;
#[cfg(test)]
mod tests;

pub use gain_map::GpuGainMapResult;

const BAND_ROWS: u32 = 64;
/// Conservative per-export GPU allocation budget, including upload staging.
const MEMORY_BUDGET: u64 = 768 * 1024 * 1024;

/// Completed export pixels and separately measured preparation/GPU costs.
/// `I` is the image: the export's, or `()` once it has moved elsewhere.
pub struct GpuExportResult<I = ExportImage> {
    pub sensor_gpu: bool,
    pub combined_gpu_reservations: crate::GpuMemoryReservations,
    pub capture: crate::CaptureMetrics,
    pub image: I,
    pub preparation: rohditor_core::StageTimings,
    pub upload_time: Duration,
    /// Includes color execution, band readbacks, and integer packing.
    pub color_and_readback_time: Duration,
    pub estimated_gpu_bytes: u64,
    /// Conservative CPU buffer peak, including upload staging but not encoding.
    pub estimated_cpu_bytes: u64,
    pub uploaded_bytes: u64,
    pub readback_bytes: u64,
    pub submissions: u32,
}

impl<I> GpuExportResult<I> {
    /// The same result with its image replaced by `f(image)`.
    pub(crate) fn map_image<J>(self, f: impl FnOnce(I) -> J) -> GpuExportResult<J> {
        let (result, image) = self.into_parts();
        result.with_image(f(image))
    }

    /// The costs without the image, and the image.
    pub(crate) fn into_parts(self) -> (GpuExportResult<()>, I) {
        let Self {
            sensor_gpu,
            combined_gpu_reservations,
            capture,
            image,
            preparation,
            upload_time,
            color_and_readback_time,
            estimated_gpu_bytes,
            estimated_cpu_bytes,
            uploaded_bytes,
            readback_bytes,
            submissions,
        } = self;
        let result = GpuExportResult {
            sensor_gpu,
            combined_gpu_reservations,
            capture,
            image: (),
            preparation,
            upload_time,
            color_and_readback_time,
            estimated_gpu_bytes,
            estimated_cpu_bytes,
            uploaded_bytes,
            readback_bytes,
            submissions,
        };
        (result, image)
    }
}

impl GpuExportResult<()> {
    /// These costs with `image`.
    pub(crate) fn with_image<I>(self, image: I) -> GpuExportResult<I> {
        GpuExportResult {
            sensor_gpu: self.sensor_gpu,
            combined_gpu_reservations: self.combined_gpu_reservations,
            capture: self.capture,
            image,
            preparation: self.preparation,
            upload_time: self.upload_time,
            color_and_readback_time: self.color_and_readback_time,
            estimated_gpu_bytes: self.estimated_gpu_bytes,
            estimated_cpu_bytes: self.estimated_cpu_bytes,
            uploaded_bytes: self.uploaded_bytes,
            readback_bytes: self.readback_bytes,
            submissions: self.submissions,
        }
    }
}

/// The CPU timings of `description` plus the GPU stages before color.
fn preparation_timings(
    description: &rohditor_core::SpatialCompletionDescription,
    metrics: &crate::SpatialMetrics,
) -> rohditor_core::StageTimings {
    let mut timings = description.preparation_timings();
    timings.capture_sharpening = metrics.capture.total;
    timings.retouch = metrics.retouch;
    timings.total += metrics.capture.total + metrics.retouch;
    if !metrics.sensor_gpu {
        timings.total += metrics.upload;
    }
    timings
}

/// A presentation-independent export processor. Use a dedicated instance per
/// worker; mutable rendering prevents concurrent writes to shared uniforms.
pub struct GpuExportProcessor {
    sensor: Option<crate::GpuSensorProcessor>,
    adapter: wgpu::Adapter,
    capture: Option<crate::GpuCaptureProcessor>,
    spatial: crate::GpuSpatialProcessor,
    processor: GpuPreviewProcessor,
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    spatial_pipeline: wgpu::ComputePipeline,
    staged_pipeline: wgpu::ComputePipeline,
}

impl GpuExportProcessor {
    /// Supply a device without depending on a UI toolkit or a window/surface.
    pub fn new(
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<Self, GpuPreviewError> {
        let processor =
            GpuPreviewProcessor::new(adapter, device, queue, wgpu::TextureFormat::Rgba8Unorm)?;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rohditor shared color export shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../preview.wgsl"),
                    "\n",
                    include_str!("../color_adjustments.wgsl"),
                    "\n",
                    include_str!("../effects.wgsl"),
                    "\n",
                    include_str!("../masks/masks.wgsl"),
                    "\n",
                    include_str!("output.wgsl")
                )
                .into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("rohditor full-quality GPU color export"),
            layout: None,
            module: &shader,
            entry_point: Some("develop_export"),
            compilation_options: Default::default(),
            cache: None,
        });
        let layout = pipeline.get_bind_group_layout(0);
        let spatial_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rohditor direct spatial export shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../preview.wgsl"),
                    "\n",
                    include_str!("../color_adjustments.wgsl"),
                    "\n",
                    include_str!("../effects.wgsl"),
                    "\n",
                    include_str!("../masks/masks.wgsl"),
                    "\n",
                    include_str!("../spatial/spatial.wgsl"),
                    "\n",
                    include_str!("../spatial/developed_sample.wgsl"),
                    "\n",
                    include_str!("spatial_output.wgsl")
                )
                .into(),
            ),
        });
        let spatial_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("rohditor direct resident GPU export"),
            layout: None,
            module: &spatial_shader,
            entry_point: Some("develop_spatial_export"),
            compilation_options: Default::default(),
            cache: None,
        });
        let staged_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rohditor staged resize and sharpening export shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../preview.wgsl"),
                    "\n",
                    include_str!("../color_adjustments.wgsl"),
                    "\n",
                    include_str!("../effects.wgsl"),
                    "\n",
                    include_str!("../masks/masks.wgsl"),
                    "\n",
                    include_str!("../spatial/spatial.wgsl"),
                    "\n",
                    include_str!("../spatial/developed_sample.wgsl"),
                    "\n",
                    include_str!("staged_output.wgsl")
                )
                .into(),
            ),
        });
        let staged_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("rohditor staged resident GPU export"),
            layout: None,
            module: &staged_shader,
            entry_point: Some("staged_export"),
            compilation_options: Default::default(),
            cache: None,
        });
        let spatial = crate::GpuSpatialProcessor::new(device, queue)?;
        Ok(Self {
            sensor: None,
            adapter: adapter.clone(),
            capture: None,
            spatial,
            processor,
            pipeline,
            layout,
            spatial_pipeline,
            staged_pipeline,
        })
    }

    /// Create a hardware device on the platform's primary backend for a headless/background
    /// export. Unavailable hardware is an explicit error for the caller's CPU fallback.
    pub fn headless() -> Result<Self, GpuPreviewError> {
        let (adapter, device, queue) = crate::request_hardware_device("rohditor headless export")
            .map_err(|reason| GpuPreviewError::Unsupported {
            reason: format!("export requires a hardware adapter: {reason}"),
        })?;
        Self::new(&adapter, &device, &queue)
    }

    pub fn capabilities(&self) -> &GpuCapabilities {
        self.processor.capabilities()
    }

    /// Shared spatial executor on this worker's supplied device. Scratch is
    /// released before returning; no color source is allocated here.
    pub fn capture_source(
        &mut self,
        source: rohditor_core::DemosaicedCameraSource,
        cancellation: &CancellationToken,
    ) -> Result<(rohditor_core::CapturedCameraSource, crate::CaptureMetrics), GpuPreviewError> {
        if !source.detail_contract().map_err(input_error)?.is_active() {
            return Ok((
                source.capture_cpu(cancellation).map_err(input_error)?,
                crate::CaptureMetrics::default(),
            ));
        }
        if self.capture.is_none() {
            self.capture = Some(crate::GpuCaptureProcessor::new(
                &self.processor.device,
                &self.processor.queue,
            )?);
        }
        let processor = self
            .capture
            .as_mut()
            .expect("capture processor initialized");
        processor.set_remaining_budget(MEMORY_BUDGET - 64 * 1024);
        processor.capture_source(source, cancellation)
    }

    /// Develop supported RAW sensor methods on the GPU at full resolution.
    /// Any error returns before encoding; the caller owns the backend policy.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        bit_depth: OutputBitDepth,
        dithering: DitherMode,
        size: OutputSize,
        sharpening: Option<OutputSharpening>,
        color_space: ExportColorSpace,
        cancellation: &CancellationToken,
    ) -> Result<GpuExportResult, GpuPreviewError> {
        size.validate().map_err(input_error)?;
        let (full, metrics) =
            self.develop_full_source(cpu, frame, recipe, options, cancellation)?;
        self.render_spatial_source(
            &full,
            recipe,
            options.output_policy,
            BandOutput::Display(bit_depth),
            dithering,
            (size, sharpening, color_space.display()),
            cancellation,
            metrics,
        )
        .map(|result| result.map_image(BandImage::into_display))
    }

    /// Develop `frame` into the resident full-resolution source that every
    /// export pass of `recipe` renders from.
    fn develop_full_source(
        &mut self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        cancellation: &CancellationToken,
    ) -> Result<(crate::GpuSpatialFullSource, crate::SpatialMetrics), GpuPreviewError> {
        check_cancel(cancellation)?;
        if let Some(reason) = rohditor_core::cpu_only_stage_reason(recipe) {
            return Err(GpuPreviewError::UnsupportedEdits {
                reason: reason.to_owned(),
            });
        }
        let (width, height) =
            rohditor_core::raw_crop_dimensions(&frame.info, options.raw_crop_policy)
                .map_err(input_error)?;
        self.processor
            .capabilities
            .validate_dimensions(width, height)?;
        if self.sensor.is_none() {
            self.sensor = Some(crate::GpuSensorProcessor::new(
                &self.adapter,
                &self.processor.device,
                &self.processor.queue,
            )?);
        }
        let (resident, mut metrics) = self.sensor.as_ref().expect("sensor initialized").develop(
            cpu,
            frame,
            recipe,
            rohditor_core::PreviewOptions {
                render: options,
                max_long_edge: frame.info.width.max(frame.info.height),
            },
            cancellation,
        )?;
        let description = resident.initial_description().clone();
        let full =
            self.spatial
                .full_resolution_source(resident.captured(), description, cancellation)?;
        // Frees the camera-native planes, or leaves them to `full` alone, for the retouch.
        drop(resident);
        let full = self
            .spatial
            .retouch_full(full, recipe, &mut metrics, cancellation)?;
        Ok((full, metrics))
    }

    /// Export an already prepared camera source as sRGB, including
    /// matched-resolution preview/export qualification. Exact source
    /// provenance is mandatory.
    pub fn render_prepared(
        &mut self,
        prepared: &ReconstructedPreview,
        recipe: &EditRecipe,
        policy: OutputPolicy,
        depth: OutputBitDepth,
        dithering: DitherMode,
        cancellation: &CancellationToken,
    ) -> Result<GpuExportResult, GpuPreviewError> {
        check_cancel(cancellation)?;
        recipe.validate().map_err(input_error)?;
        let estimated_gpu_bytes =
            self.validate_memory(prepared.image().width(), prepared.image().height())?;
        let device = &self.processor.device;
        let scopes = crate::error_scopes::ErrorScopes::push(device);
        let result = self.render_inner(
            prepared,
            recipe,
            policy,
            depth,
            dithering,
            cancellation,
            estimated_gpu_bytes,
        );
        // Drain scopes on every return path so allocation/device failures are
        // recoverable by the outer export workflow before any file is written.
        let gpu_error = scopes.finish();
        if let Some(error) = gpu_error {
            return Err(input_error(error));
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn render_spatial_source(
        &self,
        source: &crate::GpuSpatialFullSource,
        recipe: &EditRecipe,
        policy: OutputPolicy,
        band_output: BandOutput,
        dithering: DitherMode,
        output: (OutputSize, Option<OutputSharpening>, DisplayColorSpace),
        cancellation: &CancellationToken,
        spatial_metrics: crate::SpatialMetrics,
    ) -> Result<GpuExportResult<BandImage>, GpuPreviewError> {
        check_cancel(cancellation)?;
        recipe.validate().map_err(input_error)?;
        let device = &self.processor.device;
        let scopes = crate::error_scopes::ErrorScopes::push(device);
        let result = self.render_spatial_inner(
            source,
            recipe,
            policy,
            band_output,
            dithering,
            output,
            cancellation,
            spatial_metrics,
        );
        let gpu_error = scopes.finish();
        if let Some(error) = gpu_error {
            return Err(input_error(error));
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn render_spatial_inner(
        &self,
        source: &crate::GpuSpatialFullSource,
        recipe: &EditRecipe,
        policy: OutputPolicy,
        band_output: BandOutput,
        dithering: DitherMode,
        (size, sharpening, color_space): (OutputSize, Option<OutputSharpening>, DisplayColorSpace),
        cancellation: &CancellationToken,
        spatial_metrics: crate::SpatialMetrics,
    ) -> Result<GpuExportResult<BandImage>, GpuPreviewError> {
        let description = &source.description;
        if !source.matches_recipe(recipe) {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "resident export source provenance does not match the recipe".into(),
            });
        }
        let color = source.render_color(recipe)?;
        let source_dimensions = description.source_dimensions();
        let geometry = OutputGeometry::adjusted(
            source_dimensions,
            description.source_orientation(),
            &recipe.geometry,
        )
        .map_err(input_error)?;
        let (width, height) = geometry.output_dimensions();
        let (source_width, source_height) = (
            u32::try_from(source_dimensions.0).map_err(input_error)?,
            u32::try_from(source_dimensions.1).map_err(input_error)?,
        );
        self.processor
            .capabilities
            .validate_dimensions(width, height)?;
        let mut parameters = build_parameters(
            (source_width, source_height),
            geometry,
            recipe,
            policy,
            color_space,
            &color,
        );
        if let BandOutput::Extended { headroom } = band_output {
            set_extended_rendition(&mut parameters, headroom);
        }
        let queue = &self.processor.queue;
        queue.write_buffer(
            &self.processor.parameters,
            0,
            bytemuck::cast_slice(&parameters),
        );
        let planes = self.processor.upload_recipe_tables(
            recipe,
            color.profile_look.as_ref(),
            (source_width, source_height),
        )?;
        if let BandOutput::Extended { headroom } = band_output {
            self.processor.upload_extended_rendering(recipe, headroom)?;
        }
        let target = size.resolve(width, height);
        if target != (width, height) || sharpening.is_some() {
            return self.render_staged(
                source,
                geometry,
                &planes,
                target,
                band_output,
                color_space,
                dithering,
                sharpening,
                cancellation,
                spatial_metrics,
            );
        }
        let mut coverage = BandCoverage::new(
            &self.processor.device,
            &planes,
            (source_width, source_height),
            geometry,
            BAND_ROWS,
            MEMORY_BUDGET,
        )?;

        let band_bytes = width as u64 * u64::from(BAND_ROWS) * 12;
        let output_peak = source
            .estimated_bytes()
            .saturating_add(band_bytes.saturating_mul(2))
            .saturating_add(64 * 1024);
        let estimated_gpu_bytes = output_peak
            .saturating_add(coverage.reserved_bytes())
            .max(spatial_metrics.estimated_gpu_bytes)
            .max(spatial_metrics.capture.estimated_gpu_bytes);
        if estimated_gpu_bytes > MEMORY_BUDGET {
            return Err(GpuPreviewError::OverBudget {
                reason: format!(
                    "resident export needs an estimated {estimated_gpu_bytes} GPU bytes; budget is {MEMORY_BUDGET}"
                ),
            });
        }
        let output_pixels = width as u64 * height as u64;
        let source_pixels = source_dimensions.0 as u64 * source_dimensions.1 as u64;
        let estimated_cpu_bytes = description.decoded_raw_bytes() as u64
            + description.normalized_mosaic_bytes() as u64
            + description.highlight_scratch_bytes() as u64
            + if spatial_metrics.sensor_gpu {
                0
            } else {
                source_pixels * 12
            }
            + output_pixels * 3 * band_output.sample_bytes()
            + band_bytes
            + coverage.cpu_bytes();
        if estimated_cpu_bytes > rohditor_core::CPU_WORKING_SET_LIMIT_BYTES as u64 {
            return Err(GpuPreviewError::OverBudget {
                reason: format!(
                    "export CPU buffers need {estimated_cpu_bytes} bytes, exceeding the CPU working-set budget"
                ),
            });
        }
        let _reservation = crate::memory::Reservation::try_new(
            band_bytes.saturating_mul(2).saturating_add(64 * 1024),
            MEMORY_BUDGET,
        )?;
        let device = &self.processor.device;
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("resident spatial export integer band"),
            size: band_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("resident spatial export band readback"),
            size: band_bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let band_parameters = crate::memory::initialized_buffer(
            device,
            queue,
            &wgpu::util::BufferInitDescriptor {
                label: Some("resident spatial export band parameters"),
                contents: &[0; 16],
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            },
        );
        let shared = self.shared_bindings(&self.spatial_pipeline, source, coverage.view());
        let output_bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("resident export output bindings"),
            layout: &self.spatial_pipeline.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: output.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: band_parameters.as_entire_binding(),
                },
            ],
        });
        let started = Instant::now();
        let image = self.read_bands_with_pipeline(
            width,
            height,
            band_output,
            color_space,
            dithering,
            cancellation,
            &output,
            &staging,
            &band_parameters,
            &self.spatial_pipeline,
            &[
                (0, &shared.color),
                (1, &output_bindings),
                (2, &shared.camera),
            ],
            &mut coverage,
        )?;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("resident export failure readback"),
        });
        encoder.copy_buffer_to_buffer(&shared.failure, 0, &shared.failure_staging, 0, 4);
        queue.submit([encoder.finish()]);
        crate::spatial::reduction::read_failure(device, &shared.failure_staging, cancellation)?;
        Ok(GpuExportResult {
            sensor_gpu: spatial_metrics.sensor_gpu,
            combined_gpu_reservations: crate::gpu_memory_reservations(),
            capture: spatial_metrics.capture,
            image,
            preparation: preparation_timings(description, &spatial_metrics),
            upload_time: spatial_metrics.upload,
            color_and_readback_time: started.elapsed(),
            estimated_gpu_bytes,
            estimated_cpu_bytes,
            uploaded_bytes: spatial_metrics.uploaded_bytes + coverage.uploaded_bytes(),
            readback_bytes: output_pixels * 12 + 4 + spatial_metrics.readback_bytes,
            submissions: spatial_metrics.submissions + (height as u32).div_ceil(BAND_ROWS) + 1,
        })
    }

    /// Color and camera-source bindings shared by the resident export
    /// pipelines, built against the layouts of `pipeline`.
    fn shared_bindings(
        &self,
        pipeline: &wgpu::ComputePipeline,
        source: &crate::GpuSpatialFullSource,
        coverage: Option<&wgpu::TextureView>,
    ) -> SharedBindings {
        let device = &self.processor.device;
        let queue = &self.processor.queue;
        let optics = crate::memory::initialized_buffer(
            device,
            queue,
            &wgpu::util::BufferInitDescriptor {
                label: Some("resident export optics parameters"),
                contents: bytemuck::cast_slice(&crate::spatial::reduction::pack_optics_parameters(
                    &source.planes.layout,
                    source.description.optics().execution(),
                )),
                usage: wgpu::BufferUsages::UNIFORM,
            },
        );
        let failure = crate::memory::initialized_buffer(
            device,
            queue,
            &wgpu::util::BufferInitDescriptor {
                label: Some("resident export spatial failure"),
                contents: &[0; 4],
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            },
        );
        let failure_staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("resident export spatial failure readback"),
            size: 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let color = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("resident export color bindings"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.processor.parameters.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.processor.adjustment_tables.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.processor.base_rendering_lut.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: self.processor.profile_tables.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(
                        coverage.unwrap_or(&self.processor.empty_coverage),
                    ),
                },
            ],
        });
        let plane_entries = source.planes.sampled_entries();
        let camera = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("resident export camera bindings"),
            layout: &pipeline.get_bind_group_layout(2),
            entries: &[
                plane_entries[0].clone(),
                plane_entries[1].clone(),
                plane_entries[2].clone(),
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: optics.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: failure.as_entire_binding(),
                },
            ],
        });
        SharedBindings {
            color,
            camera,
            failure,
            failure_staging,
            _optics: optics,
        }
    }

    fn validate_memory(&self, width: usize, height: usize) -> Result<u64, GpuPreviewError> {
        let (w, h) = self
            .processor
            .capabilities
            .validate_dimensions(width, height)?;
        let limits = self.processor.device.limits();
        let band = u64::from(w.max(h)) * u64::from(BAND_ROWS) * 12;
        // Source + upload staging + output/readback band + uniforms/LUTs.
        let bytes = u64::from(w) * u64::from(h) * 32 + band * 2 + 64 * 1024;
        if bytes > MEMORY_BUDGET
            || band > limits.max_buffer_size
            || band > limits.max_storage_buffer_binding_size
            || w.max(h).div_ceil(WORKGROUP_EDGE) > limits.max_compute_workgroups_per_dimension
        {
            return Err(GpuPreviewError::OverBudget {
                reason: format!(
                    "export {w}x{h} needs an estimated {bytes} GPU bytes; budget is {MEMORY_BUDGET}, or a buffer/dispatch limit was exceeded"
                ),
            });
        }
        Ok(bytes)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_inner(
        &self,
        prepared: &ReconstructedPreview,
        recipe: &EditRecipe,
        policy: OutputPolicy,
        depth: OutputBitDepth,
        dithering: DitherMode,
        cancellation: &CancellationToken,
        estimated_gpu_bytes: u64,
    ) -> Result<GpuExportResult, GpuPreviewError> {
        let upload_started = Instant::now();
        // Dimensions have already passed device limits. Conservatively include
        // source RGB, both packed upload and staging, full integer output, and
        // a mapped band, even though their lifetimes do not all overlap.
        let pixels = prepared.image().width() as u64 * prepared.image().height() as u64;
        // Source/upload and processor constants have their own reservations.
        let _reservation = crate::memory::Reservation::try_new(
            estimated_gpu_bytes - pixels * 32 - 64 * 1024,
            MEMORY_BUDGET,
        )?;
        let estimated_cpu_bytes = (prepared.decoded_raw_bytes() as u64
            + pixels * (12 + 32 + 3 * u64::from(depth.bits() / 8))
            + prepared.image().width().max(prepared.image().height()) as u64
                * u64::from(BAND_ROWS)
                * 12)
            .max(prepared.preparation_peak_bytes() as u64);
        if estimated_cpu_bytes > rohditor_core::CPU_WORKING_SET_LIMIT_BYTES as u64 {
            return Err(GpuPreviewError::OverBudget {
                reason: format!(
                    "export CPU buffers need {estimated_cpu_bytes} bytes, exceeding the CPU working-set budget"
                ),
            });
        }
        let upload = GpuPreviewUpload::from_reconstructed_preview_for_recipe(
            prepared,
            recipe,
            cancellation,
        )?;
        let source = self.processor.upload_prepared(upload)?;
        self.processor.wait_for_queue()?;
        let upload_time = upload_started.elapsed();
        let started = Instant::now();
        if !source.optics_matches_recipe(&recipe.optics) {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "export optics differ from prepared source".into(),
            });
        }
        let color = source.resolve_recipe_color(recipe, false)?;
        let geometry = OutputGeometry::adjusted(
            (source.width as usize, source.height as usize),
            source.source_orientation,
            &recipe.geometry,
        )
        .map_err(input_error)?;
        let (width, height) = geometry.output_dimensions();
        let parameters = build_parameters(
            source.source_dimensions(),
            geometry,
            recipe,
            policy,
            DisplayColorSpace::SRGB,
            &color,
        );
        let device = &self.processor.device;
        let queue = &self.processor.queue;
        queue.write_buffer(
            &self.processor.parameters,
            0,
            bytemuck::cast_slice(&parameters),
        );
        let planes = self.processor.upload_recipe_tables(
            recipe,
            color.profile_look.as_ref(),
            source.source_dimensions(),
        )?;
        let mut coverage = BandCoverage::new(
            &self.processor.device,
            &planes,
            source.source_dimensions(),
            geometry,
            BAND_ROWS,
            MEMORY_BUDGET,
        )?;
        let band_bytes = width as u64 * u64::from(BAND_ROWS) * 12;
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rohditor export integer band"),
            size: band_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rohditor export band readback"),
            size: band_bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let band_parameters = crate::memory::initialized_buffer(
            device,
            queue,
            &wgpu::util::BufferInitDescriptor {
                label: Some("rohditor export band parameters"),
                contents: &[0; 16],
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            },
        );
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rohditor export bindings"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&source.view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: output.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: band_parameters.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.processor.parameters.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.processor.adjustment_tables.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.processor.base_rendering_lut.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: self.processor.profile_tables.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(
                        coverage.view().unwrap_or(&self.processor.empty_coverage),
                    ),
                },
            ],
        });
        let image = self.read_bands(
            width,
            height,
            depth,
            DisplayColorSpace::SRGB,
            dithering,
            cancellation,
            &output,
            &staging,
            &band_parameters,
            &bindings,
            &mut coverage,
        )?;
        Ok(GpuExportResult {
            combined_gpu_reservations: crate::gpu_memory_reservations(),
            sensor_gpu: false,
            capture: crate::CaptureMetrics::default(),
            image,
            preparation: prepared.timings(),
            upload_time,
            color_and_readback_time: started.elapsed(),
            estimated_gpu_bytes: estimated_gpu_bytes + coverage.reserved_bytes(),
            estimated_cpu_bytes: estimated_cpu_bytes + coverage.cpu_bytes(),
            uploaded_bytes: u64::from(source.width) * u64::from(source.height) * 16
                + coverage.uploaded_bytes(),
            readback_bytes: width as u64 * height as u64 * 12,
            submissions: (height as u32).div_ceil(BAND_ROWS),
        })
    }
}

/// Bind groups of the color and camera-source groups, plus the failure flag
/// the optics sampling raises.
struct SharedBindings {
    color: wgpu::BindGroup,
    camera: wgpu::BindGroup,
    failure: wgpu::Buffer,
    failure_staging: wgpu::Buffer,
    _optics: wgpu::Buffer,
}

fn input_error(error: impl std::fmt::Display) -> GpuPreviewError {
    GpuPreviewError::InvalidInput {
        reason: error.to_string(),
    }
}

fn check_cancel(token: &CancellationToken) -> Result<(), GpuPreviewError> {
    if token.is_cancelled() {
        Err(GpuPreviewError::Cancelled)
    } else {
        Ok(())
    }
}
