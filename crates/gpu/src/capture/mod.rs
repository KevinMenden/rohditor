//! Full-resolution f32 detail bridge: false color, noise reduction and capture
//! sharpening on camera RGB. Scratch is local to one operation and reused
//! across tiles, then released before color export allocates its source.
use crate::GpuPreviewError;
use crate::memory::{MemoryBudget, MemoryPool};
use rohditor_core::{
    CAPTURE_SHARPENING_FLOOR, CAPTURE_SHARPENING_ITERATIONS, CPU_WORKING_SET_LIMIT_BYTES,
    CancellationToken, CaptureSharpeningContract, CpuPipeline, DemosaicedCameraSource,
    DetailContract, DetailProvenance, ReconstructedPreview,
};
use rohditor_detail::NoiseProfiles;
use rohditor_image::LinearRgbImage;
use std::sync::mpsc;
use std::time::{Duration, Instant};

mod detail;
#[cfg(test)]
mod detail_tests;
mod from_resident;
mod in_place;
#[cfg(test)]
mod in_place_tests;
mod noise;
mod processor;
#[cfg(test)]
mod qualification;
mod resident;
mod resources;
#[cfg(test)]
mod tests;
use resident::ResidentLoader;
use resources::{Resources, TilePlan};

const MAXIMUM_TILE_EDGE: usize = 512;

#[derive(Debug, Clone, Copy, Default)]
pub struct CaptureMetrics {
    pub combined_gpu_reservations: crate::GpuMemoryReservations,
    pub total: Duration,
    pub upload: Duration,
    pub compute_and_wait: Duration,
    pub readback: Duration,
    pub uploaded_bytes: u64,
    pub readback_bytes: u64,
    /// Queue submissions, each followed by one blocking wait: one per tile.
    pub submissions: u32,
    pub estimated_gpu_bytes: u64,
    pub estimated_host_bytes: usize,
    pub tile_edge: usize,
    pub halo: usize,
    pub tiles: usize,
}

pub struct GpuCaptureResult {
    pub image: LinearRgbImage<f32>,
    pub metrics: CaptureMetrics,
}

/// Supplied worker-owned device/queue; no presentation dependencies or resident
/// full-frame resources. Mutable access serializes capture operations.
pub struct GpuCaptureProcessor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    detail: detail::DetailPasses,
    budget: MemoryBudget,
    maximum_tile_edge: usize,
}

impl GpuCaptureProcessor {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Self, GpuPreviewError> {
        let scopes = crate::error_scopes::ErrorScopes::push(device);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("capture f32 shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("capture.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("capture f32 passes"),
            layout: None,
            module: &shader,
            entry_point: Some("capture"),
            compilation_options: Default::default(),
            cache: None,
        });
        let detail = detail::DetailPasses::new(device);
        let gpu_error = scopes.finish();
        if let Some(e) = gpu_error {
            return Err(error(e));
        }
        Ok(Self {
            device: device.clone(),
            queue: queue.clone(),
            pipeline,
            detail,
            budget: MemoryPool::Preview.budget(),
            maximum_tile_edge: MAXIMUM_TILE_EDGE,
        })
    }

    /// Count this processor's memory in `pool`.
    pub(crate) fn in_pool(mut self, pool: MemoryPool) -> Self {
        self.budget = pool.budget();
        self
    }

    /// Account for other allocations on this device before choosing tile size.
    pub fn set_remaining_budget(&mut self, bytes: u64) {
        self.budget = self.budget.with_limit(bytes);
    }

    #[cfg(test)]
    pub(crate) fn force_maximum_tile_edge(&mut self, edge: usize) {
        self.maximum_tile_edge = edge.max(1);
    }

    pub fn prepare(
        &mut self,
        cpu: &CpuPipeline,
        source: DemosaicedCameraSource,
        cancellation: &CancellationToken,
    ) -> Result<(ReconstructedPreview, CaptureMetrics), GpuPreviewError> {
        let (captured, metrics) = self.capture_source(source, cancellation)?;
        let prepared = cpu
            .complete_camera_source(captured, cancellation)
            .map_err(pipeline_error)?;
        Ok((prepared, metrics))
    }

    pub fn capture_source(
        &mut self,
        source: DemosaicedCameraSource,
        cancellation: &CancellationToken,
    ) -> Result<(rohditor_core::CapturedCameraSource, CaptureMetrics), GpuPreviewError> {
        if let Some(reason) = rohditor_core::cpu_only_stage_reason(source.recipe()) {
            return Err(GpuPreviewError::UnsupportedEdits {
                reason: reason.to_owned(),
            });
        }
        let contract = source.detail_contract().map_err(error)?;
        let provenance = DetailProvenance::for_recipe(source.recipe());
        let (captured, metrics) = match self.process(
            source.image(),
            &contract,
            source.decoded_raw_bytes(),
            cancellation,
        )? {
            None => (
                source.capture_cpu(cancellation).map_err(pipeline_error)?,
                CaptureMetrics::default(),
            ),
            Some(result) => {
                let metrics = result.metrics;
                (
                    source
                        .with_capture_result(
                            result.image,
                            provenance,
                            metrics.total,
                            metrics.estimated_host_bytes,
                            cancellation,
                        )
                        .map_err(pipeline_error)?,
                    metrics,
                )
            }
        };
        Ok((captured, metrics))
    }

    /// None is the exact bypass: no capture allocation, upload, or dispatch.
    /// On failure the immutable source remains suitable for CPU recovery.
    pub fn process(
        &mut self,
        image: &LinearRgbImage<f32>,
        contract: &DetailContract,
        retained_host_bytes: usize,
        cancellation: &CancellationToken,
    ) -> Result<Option<GpuCaptureResult>, GpuPreviewError> {
        check_cancel(cancellation)?;
        contract.capture().settings().validate().map_err(error)?;
        if !contract.is_active() {
            return Ok(None);
        }
        if image.space() != rohditor_image::LinearRgbSpace::CameraNative {
            return Err(error(
                "capture requires camera-native RGB before white balance and optics",
            ));
        }
        let noise = noise::estimate_from_image(image, contract, cancellation)?;
        let plan = TilePlan::new(
            image.width(),
            image.height(),
            contract,
            self.budget.limit(),
            &self.device.limits(),
            self.maximum_tile_edge,
        )?;
        let host = image
            .data()
            .len()
            .checked_mul(8)
            .and_then(|n| n.checked_add(retained_host_bytes))
            .and_then(|n| n.checked_add(plan.host_bytes))
            .ok_or_else(|| error("capture host allocation overflow"))?;
        if host > CPU_WORKING_SET_LIMIT_BYTES {
            return Err(error(
                "capture source, result and staging exceed CPU working-set limit",
            ));
        }
        let scopes = crate::error_scopes::ErrorScopes::push(&self.device);
        let result = self.process_inner(image, contract, &plan, noise, cancellation);
        let gpu_error = scopes.finish();
        check_cancel(cancellation)?;
        if let Some(e) = gpu_error {
            return Err(error(e));
        }
        result.map(Some)
    }

    /// `noise` is that of `image`, `None` when noise reduction is off or `image` is too small to
    /// profile.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn process_to_resident(
        &mut self,
        image: &LinearRgbImage<f32>,
        contract: &DetailContract,
        noise: Option<NoiseProfiles>,
        retained_host_bytes: usize,
        resident: &crate::spatial::source::ResidentCameraPlanes,
        scatter: &crate::spatial::CaptureScatter,
        cancellation: &CancellationToken,
    ) -> Result<CaptureMetrics, GpuPreviewError> {
        check_cancel(cancellation)?;
        contract.capture().settings().validate().map_err(error)?;
        if !contract.is_active() {
            return Err(error(
                "active detail contract required for resident execution",
            ));
        }
        if image.space() != rohditor_image::LinearRgbSpace::CameraNative {
            return Err(error(
                "capture requires camera-native RGB before white balance and optics",
            ));
        }
        if (image.width(), image.height())
            != (
                resident.layout.width as usize,
                resident.layout.height as usize,
            )
        {
            return Err(error(
                "resident capture target dimensions do not match the source",
            ));
        }
        let plan = TilePlan::new_resident(
            image.width(),
            image.height(),
            contract,
            self.budget.limit(),
            &self.device.limits(),
            self.maximum_tile_edge,
        )?;
        let host = image
            .data()
            .len()
            .checked_mul(4)
            .and_then(|value| value.checked_add(retained_host_bytes))
            .and_then(|value| value.checked_add(plan.host_bytes))
            .ok_or_else(|| error("resident capture host allocation overflow"))?;
        if host > CPU_WORKING_SET_LIMIT_BYTES {
            return Err(error(
                "resident capture source and staging exceed CPU working-set limit",
            ));
        }
        let scopes = crate::error_scopes::ErrorScopes::push(&self.device);
        let result = self.process_resident_inner(
            image,
            contract,
            &plan,
            noise,
            resident,
            scatter,
            cancellation,
        );
        let gpu_error = scopes.finish();
        check_cancel(cancellation)?;
        if let Some(error_value) = gpu_error {
            return Err(error(error_value));
        }
        result
    }
}

fn error(e: impl std::fmt::Display) -> GpuPreviewError {
    GpuPreviewError::InvalidInput {
        reason: e.to_string(),
    }
}

fn pipeline_error(e: rohditor_core::PipelineError) -> GpuPreviewError {
    if matches!(e, rohditor_core::PipelineError::Cancelled) {
        GpuPreviewError::Cancelled
    } else {
        error(e)
    }
}
fn check_cancel(token: &CancellationToken) -> Result<(), GpuPreviewError> {
    if token.is_cancelled() {
        Err(GpuPreviewError::Cancelled)
    } else {
        Ok(())
    }
}
