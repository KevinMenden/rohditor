//! The reconstructed preview for a tool, read back from what the GPU developed.
//!
//! A picker or a mask overlay reads the photo on the CPU while the previews run on the GPU. The
//! camera planes the GPU keeps only have to be reduced and copied for that, so the first pick
//! does not develop the photo a second time.
use std::time::Instant;

use rohditor_core::{
    CancellationToken, CpuPipeline, PreviewOptions, ReconstructedPreview, SensorCameraMetadata,
    StageTimings, local_detail_variants,
};
use rohditor_edit::EditRecipe;
use rohditor_gpu::GpuPreviewError;
use rohditor_raw::RawFrame;

use super::{CaptureKey, PreCaptureKey, PreviewCacheKeys, SpatialCache, gpu_error};

impl SpatialCache {
    /// The reconstruction for `recipe` from the GPU's camera planes. `None` when they belong to
    /// other settings, or when the GPU could not do it: the CPU then develops the photo.
    ///
    /// A recipe with **Local detail** also gets `None`. Its copies are developed from the camera
    /// source that the CPU keeps when it develops the photo, and would each start over without it.
    pub(super) fn read_back_reconstruction(
        &self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        cancellation: &CancellationToken,
    ) -> Option<ReconstructedPreview> {
        if !local_detail_variants(recipe).is_empty() {
            return None;
        }
        self.reduce_and_read(cpu, frame, recipe, options, keys, cancellation)
            .unwrap_or_else(|error| {
                if !matches!(error, GpuPreviewError::Cancelled) {
                    tracing::debug!(%error, "cannot read the developed photo back from the GPU");
                }
                None
            })
    }

    fn reduce_and_read(
        &self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        cancellation: &CancellationToken,
    ) -> Result<Option<ReconstructedPreview>, GpuPreviewError> {
        let (Some((stored, source)), Some(spatial)) = (&self.sensor_source, &self.gpu) else {
            return Ok(None);
        };
        let contract = SensorCameraMetadata::new(frame, recipe, options)
            .and_then(|metadata| metadata.detail_contract())
            .map_err(gpu_error)?;
        let key = PreCaptureKey::new(keys, options, recipe);
        if *stored != CaptureKey::new(key, keys, contract.ceilings(), true) {
            return Ok(None);
        }
        let started = Instant::now();
        let description = source.describe(cpu, frame, recipe, options, cancellation)?;
        let (preview, metrics) =
            spatial.reduce_preview(source.captured(), description, cancellation)?;
        let timings = StageTimings {
            resampling: metrics.spatial,
            total: started.elapsed(),
            ..StageTimings::default()
        };
        spatial
            .read_reconstruction(&preview, timings, cancellation)
            .map(Some)
    }
}

#[cfg(test)]
#[path = "gpu_reconstruction_tests.rs"]
mod tests;
