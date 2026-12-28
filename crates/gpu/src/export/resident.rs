//! What the two exports of a resident source share: the direct one (`direct.rs`) and the one with
//! a resize or output sharpening (`staged.rs`).

use rohditor_edit::MaskShape;

use super::*;
use crate::masks::refine::RefinedMaskPlanes;

/// How an export pass writes the image.
#[derive(Debug, Clone, Copy)]
pub(super) struct PassOutput {
    pub(super) band: BandOutput,
    pub(super) dithering: DitherMode,
    pub(super) size: OutputSize,
    pub(super) sharpening: Option<OutputSharpening>,
    pub(super) color_space: DisplayColorSpace,
}

/// One export pass over a resident source, whose recipe tables, masks and presence planes are on
/// the GPU already.
pub(super) struct ResidentPass<'a> {
    pub(super) images: FullImages<'a>,
    /// Of the image before a resize.
    pub(super) geometry: OutputGeometry,
    pub(super) planes: &'a [&'a MaskShape],
    pub(super) refined: &'a RefinedMaskPlanes,
    pub(super) presence: &'a PresencePlanes,
    pub(super) output: PassOutput,
    pub(super) cancellation: &'a CancellationToken,
    /// What developing the source took.
    pub(super) metrics: crate::SpatialMetrics,
}

/// The memory a pass is estimated to need, which is within the budgets.
#[derive(Debug, Clone, Copy)]
pub(super) struct PassMemory {
    gpu_bytes: u64,
    cpu_bytes: u64,
}

impl ResidentPass<'_> {
    /// The mask coverage of up to `rows` rows of the image before a resize.
    pub(super) fn coverage(
        &self,
        device: &wgpu::Device,
        rows: u32,
    ) -> Result<BandCoverage, GpuPreviewError> {
        let (width, height) = self.images.source.description.source_dimensions();
        BandCoverage::new(
            device,
            self.planes,
            (width as u32, height as u32),
            self.geometry,
            rows,
            MEMORY_BUDGET,
        )
    }

    /// Check that an image of `size` fits in the GPU and CPU budgets, where the pass allocates
    /// `working_bytes` on the GPU and reads back bands of `band_bytes`.
    pub(super) fn check_memory(
        &self,
        size: (usize, usize),
        working_bytes: u64,
        band_bytes: u64,
        coverage: &BandCoverage,
    ) -> Result<PassMemory, GpuPreviewError> {
        let source = self.images.source;
        let gpu_bytes = source
            .estimated_bytes()
            .saturating_add(working_bytes)
            .saturating_add(coverage.reserved_bytes())
            .saturating_add(self.refined.reserved_bytes())
            .saturating_add(self.presence.reserved_bytes())
            .max(self.metrics.estimated_gpu_bytes)
            .max(self.metrics.capture.estimated_gpu_bytes);
        if gpu_bytes > MEMORY_BUDGET.limit() {
            return Err(GpuPreviewError::OverBudget {
                reason: format!(
                    "resident export needs an estimated {gpu_bytes} GPU bytes; budget is {}",
                    MEMORY_BUDGET.limit()
                ),
            });
        }
        let description = &source.description;
        // Without the GPU's sensor stages, the CPU held the demosaiced source.
        let demosaiced_bytes = if self.metrics.sensor_gpu {
            0
        } else {
            pixel_count(description.source_dimensions()) * 12
        };
        let cpu_bytes = description.decoded_raw_bytes() as u64
            + description.normalized_mosaic_bytes() as u64
            + description.highlight_scratch_bytes() as u64
            + demosaiced_bytes
            + pixel_count(size) * 3 * self.output.band.sample_bytes()
            + band_bytes
            + coverage.cpu_bytes();
        if cpu_bytes > rohditor_core::CPU_WORKING_SET_LIMIT_BYTES as u64 {
            return Err(GpuPreviewError::OverBudget {
                reason: format!(
                    "export CPU buffers need {cpu_bytes} bytes, exceeding the CPU working-set budget"
                ),
            });
        }
        Ok(PassMemory {
            gpu_bytes,
            cpu_bytes,
        })
    }
}

/// Bind groups of the color and camera-source groups, as both export pipelines bind them.
pub(super) struct SharedBindings {
    pub(super) color: wgpu::BindGroup,
    pub(super) camera: CameraBindings,
}

impl GpuExportProcessor {
    /// The bindings of `pass` for `pipeline`.
    pub(super) fn shared_bindings(
        &self,
        pipeline: &wgpu::ComputePipeline,
        pass: &ResidentPass<'_>,
        coverage: &BandCoverage,
    ) -> SharedBindings {
        let lut = self.processor.lut_view();
        let color = (self.processor.device).create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("resident export color bindings"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &self.processor.color_entries(
                coverage.view(),
                &pass.refined.view,
                &lut,
                &pass.presence.views,
            ),
        });
        let camera =
            (self.processor).camera_bindings(&pipeline.get_bind_group_layout(2), pass.images);
        SharedBindings { color, camera }
    }

    /// Check that no shader invocation of `pass` failed, and add its costs to the `image` it read
    /// back since `started`.
    pub(super) fn finish_export(
        &self,
        pass: &ResidentPass<'_>,
        image: (BandImage, (usize, usize)),
        started: Instant,
        camera: &CameraBindings,
        coverage: &BandCoverage,
        memory: PassMemory,
    ) -> Result<GpuExportResult<BandImage>, GpuPreviewError> {
        let device = &self.processor.device;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("resident export failure readback"),
        });
        encoder.copy_buffer_to_buffer(&camera.failure, 0, &camera.failure_staging, 0, 4);
        self.processor.queue.submit([encoder.finish()]);
        crate::spatial::reduction::read_failure(
            device,
            &camera.failure_staging,
            pass.cancellation,
        )?;
        let (image, size) = image;
        let metrics = &pass.metrics;
        Ok(GpuExportResult {
            sensor_gpu: metrics.sensor_gpu,
            combined_gpu_reservations: crate::gpu_memory_reservations(),
            capture: metrics.capture,
            image,
            preparation: preparation_timings(&pass.images.source.description, metrics),
            upload_time: metrics.upload,
            color_and_readback_time: started.elapsed(),
            estimated_gpu_bytes: memory.gpu_bytes,
            estimated_cpu_bytes: memory.cpu_bytes,
            uploaded_bytes: metrics.uploaded_bytes + coverage.uploaded_bytes(),
            readback_bytes: pixel_count(size) * 12 + 4 + metrics.readback_bytes,
            // One per band, and the failure readback.
            submissions: metrics.submissions + (size.1 as u32).div_ceil(BAND_ROWS) + 1,
        })
    }
}

const fn pixel_count((width, height): (usize, usize)) -> u64 {
    width as u64 * height as u64
}
