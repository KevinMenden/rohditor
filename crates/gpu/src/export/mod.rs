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
    OutputGeometry, OutputPolicy, OutputSharpening, OutputSize, RenderOptions,
};
use rohditor_edit::EditRecipe;
use rohditor_image::{DisplayColorSpace, DisplayRgbImage, ExtendedLinearRgbImage};
use rohditor_raw::RawFrame;

use crate::local_detail::FullImages;
use crate::masks::coverage::BandCoverage;
use crate::presence::{PresencePlanes, PresenceSource};
use crate::preview::parameters::{build_parameters, set_extended_rendition};
use crate::preview::processor::{CameraBindings, GpuPreviewProcessor, WORKGROUP_EDGE};
use crate::shaders::color_shader;
use crate::{GpuCapabilities, GpuPreviewError};
use readback::{BandImage, BandOutput};
use resident::{PassOutput, ResidentPass};

mod direct;
mod gain_map;
#[cfg(test)]
mod gain_map_tests;
#[cfg(test)]
mod lut_tests;
#[cfg(test)]
mod mask_tests;
#[cfg(test)]
mod memory_tests;
mod readback;
mod resident;
#[cfg(test)]
mod retouch_tests;
mod staged;
#[cfg(test)]
pub(crate) mod tests;

use crate::memory::{MemoryBudget, MemoryPool};

pub use gain_map::GpuGainMapResult;

const BAND_ROWS: u32 = 64;
/// Conservative GPU allocation budget of the running exports, including upload staging.
const MEMORY_BUDGET: MemoryBudget = MemoryPool::Export.budget();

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
    pub(crate) processor: GpuPreviewProcessor,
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
        let processor = GpuPreviewProcessor::in_pool(
            adapter,
            device,
            queue,
            wgpu::TextureFormat::Rgba8Unorm,
            MemoryPool::Export,
        )?;
        let spatial_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rohditor direct spatial export shader"),
            source: wgpu::ShaderSource::Wgsl(
                color_shader!(
                    "spatial/spatial.wgsl",
                    "spatial/detail_planes.wgsl",
                    "spatial/developed_sample.wgsl",
                    "export/spatial_output.wgsl"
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
                color_shader!(
                    "spatial/spatial.wgsl",
                    "spatial/detail_planes.wgsl",
                    "spatial/developed_sample.wgsl",
                    "export/staged_output.wgsl"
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
        let spatial = crate::GpuSpatialProcessor::new(device, queue)?.in_pool(MemoryPool::Export);
        Ok(Self {
            sensor: None,
            adapter: adapter.clone(),
            capture: None,
            spatial,
            processor,
            spatial_pipeline,
            staged_pipeline,
        })
    }

    /// Create a hardware device on the platform's primary backend for a headless/background
    /// export. Unavailable hardware is an explicit error for the caller's CPU fallback.
    pub fn headless() -> Result<Self, GpuPreviewError> {
        let started = Instant::now();
        let (adapter, device, queue) = crate::request_hardware_device("rohditor headless export")
            .map_err(|reason| GpuPreviewError::Unsupported {
            reason: format!("export requires a hardware adapter: {reason}"),
        })?;
        let device_time = started.elapsed();
        let started = Instant::now();
        let processor = Self::new(&adapter, &device, &queue)?;
        tracing::info!(
            device_ms = device_time.as_millis(),
            programs_ms = started.elapsed().as_millis(),
            "GPU export set up"
        );
        Ok(processor)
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
            self.capture = Some(
                crate::GpuCaptureProcessor::new(&self.processor.device, &self.processor.queue)?
                    .in_pool(MemoryPool::Export),
            );
        }
        let processor = self
            .capture
            .as_mut()
            .expect("capture processor initialized");
        processor.set_remaining_budget(MEMORY_BUDGET.limit() - 64 * 1024);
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
            PassOutput {
                band: BandOutput::Display(bit_depth),
                dithering,
                size,
                sharpening,
                color_space: color_space.display(),
            },
            cancellation,
            metrics,
        )
        .map(|result| result.map_image(BandImage::into_display))
    }

    /// Develop `frame` into the resident full-resolution source that every
    /// export pass of `recipe` renders from, with the copies its mask layers
    /// blend in. Those passes apply the LUTs of `cpu`.
    pub(crate) fn develop_full_source(
        &mut self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        cancellation: &CancellationToken,
    ) -> Result<(crate::GpuSpatialFullSource, crate::SpatialMetrics), GpuPreviewError> {
        check_cancel(cancellation)?;
        self.processor.set_luts(cpu.luts().clone());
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
            let started = Instant::now();
            self.sensor = Some(
                crate::GpuSensorProcessor::new(
                    &self.adapter,
                    &self.processor.device,
                    &self.processor.queue,
                )?
                .in_pool(MemoryPool::Export),
            );
            tracing::info!(
                programs_ms = started.elapsed().as_millis(),
                "GPU export sensor programs set up"
            );
        }
        let variants = crate::full_resolution_detail_variants(recipe)?;
        let mut noise = crate::GpuSensorNoise::default();
        let (full, mut metrics) =
            self.develop_image(cpu, frame, recipe, options, &mut noise, cancellation)?;
        let started = Instant::now();
        let mut copies = Vec::new();
        for settings in variants {
            let recipe = recipe.with_detail_settings(settings);
            let resident_bytes = full.estimated_bytes() * (1 + copies.len() as u64);
            let (copy, copy_metrics) =
                self.develop_image(cpu, frame, &recipe, options, &mut noise, cancellation)?;
            metrics.add_detail_copy(&copy_metrics, resident_bytes);
            copies.push(copy);
        }
        if !copies.is_empty() {
            // On its own, because the metrics count some of the stages of the copies already.
            tracing::info!(
                copies = copies.len(),
                local_detail_ms = started.elapsed().as_millis(),
                "GPU export local detail copies developed"
            );
        }
        Ok((full.with_detail_copies(copies)?, metrics))
    }

    /// One full-resolution image: `frame` developed with the global detail settings of `recipe`,
    /// and its retouch spots applied.
    fn develop_image(
        &mut self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        noise: &mut crate::GpuSensorNoise,
        cancellation: &CancellationToken,
    ) -> Result<(crate::GpuSpatialFullSource, crate::SpatialMetrics), GpuPreviewError> {
        let (resident, mut metrics) = self.sensor.as_ref().expect("sensor initialized").develop(
            cpu,
            frame,
            recipe,
            rohditor_core::PreviewOptions {
                render: options,
                max_long_edge: frame.info.width.max(frame.info.height),
            },
            noise,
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

    /// Render one pass over a source that [`Self::develop_full_source`] made for `recipe`, with
    /// the `metrics` of that.
    fn render_spatial_source(
        &self,
        source: &crate::GpuSpatialFullSource,
        recipe: &EditRecipe,
        policy: OutputPolicy,
        output: PassOutput,
        cancellation: &CancellationToken,
        metrics: crate::SpatialMetrics,
    ) -> Result<GpuExportResult<BandImage>, GpuPreviewError> {
        check_cancel(cancellation)?;
        recipe.validate().map_err(input_error)?;
        let scopes = crate::error_scopes::ErrorScopes::push(&self.processor.device);
        let result =
            self.render_spatial_inner(source, recipe, policy, output, cancellation, metrics);
        // Drain scopes on every return path so allocation/device failures are
        // recoverable by the outer export workflow before any file is written.
        let gpu_error = scopes.finish();
        if let Some(error) = gpu_error {
            return Err(input_error(error));
        }
        result
    }

    fn render_spatial_inner(
        &self,
        source: &crate::GpuSpatialFullSource,
        recipe: &EditRecipe,
        policy: OutputPolicy,
        output: PassOutput,
        cancellation: &CancellationToken,
        metrics: crate::SpatialMetrics,
    ) -> Result<GpuExportResult<BandImage>, GpuPreviewError> {
        let description = &source.description;
        if !source.matches_recipe(recipe) {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "resident export source provenance does not match the recipe".into(),
            });
        }
        let color = source.render_color(recipe)?;
        let images = source.images_for(recipe)?;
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
            output.color_space,
            &color,
            self.processor.luts().active(recipe),
        );
        if let BandOutput::Extended { headroom } = output.band {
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
        if let BandOutput::Extended { headroom } = output.band {
            self.processor.upload_extended_rendering(recipe, headroom)?;
        }
        let refined = self.processor.prepare_refined_masks(
            PresenceSource::Full(images),
            (source_width, source_height),
            recipe,
            &planes,
            MEMORY_BUDGET,
            cancellation,
        )?;
        let presence = self.processor.prepare_presence(
            PresenceSource::Full(images),
            (source_width, source_height),
            recipe,
            &planes,
            &refined.view,
            cancellation,
        )?;
        let pass = ResidentPass {
            images,
            geometry,
            planes: &planes,
            refined: &refined,
            presence: &presence,
            output,
            cancellation,
            metrics,
        };
        let target = output.size.resolve(width, height);
        if target != (width, height) || output.sharpening.is_some() {
            self.render_staged(&pass, target)
        } else {
            self.render_direct(&pass)
        }
    }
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
