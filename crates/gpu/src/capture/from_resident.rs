//! The detail stage from resident camera planes into other ones, for an input that is kept.
use super::*;
use crate::sensor::NoiseSlot;
use crate::spatial::{CaptureScatter, source::ResidentCameraPlanes};

impl GpuCaptureProcessor {
    /// Scratch bytes of [`Self::process_from_resident`] within `budget`.
    pub(crate) fn from_resident_bytes(
        contract: &DetailContract,
        (width, height): (usize, usize),
        budget: u64,
        limits: &wgpu::Limits,
    ) -> Result<u64, GpuPreviewError> {
        TilePlan::new_from_resident(width, height, contract, budget, limits, MAXIMUM_TILE_EDGE)
            .map(|plan| plan.gpu_bytes)
    }

    /// Run the detail stage on `source` and write its result to `target`, planes of the same size.
    /// The noise of `source` is in `noise` or goes there.
    pub(crate) fn process_from_resident(
        &self,
        contract: &DetailContract,
        source: &ResidentCameraPlanes,
        target: &ResidentCameraPlanes,
        noise: &NoiseSlot,
        cancellation: &CancellationToken,
    ) -> Result<CaptureMetrics, GpuPreviewError> {
        let dimensions = |planes: &ResidentCameraPlanes| {
            (planes.layout.width as usize, planes.layout.height as usize)
        };
        let (width, height) = dimensions(source);
        if dimensions(target) != (width, height) {
            return Err(error(
                "the detail stage needs target planes of its input's size",
            ));
        }
        let plan = TilePlan::new_from_resident(
            width,
            height,
            contract,
            self.budget.limit(),
            &self.device.limits(),
            self.maximum_tile_edge,
        )?;
        let noise = self.noise_of_resident(source, contract, noise, cancellation)?;
        let loader = ResidentLoader::new(&self.device);
        let scatter = CaptureScatter::new(&self.device);
        self.process_resident_tiles(
            (width, height),
            contract,
            &plan,
            noise,
            target,
            &scatter,
            cancellation,
            |encoder, buffer, x, y, width, height| {
                let region = [x, y, width, height];
                loader.encode(&self.device, &self.queue, encoder, source, buffer, region);
                Ok(0)
            },
        )
    }
}
