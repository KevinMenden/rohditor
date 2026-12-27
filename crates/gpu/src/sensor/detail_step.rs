//! The step of a detail slider: the photo was demosaiced before and its image is still on the GPU,
//! so only the detail stage runs. It writes to other planes, which keeps that image for the next
//! step.
use rohditor_core::{
    CancellationToken, CpuPipeline, PreviewOptions, SensorCameraMetadata, StageTimings,
};
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;

use super::{
    GpuDevelopedSource, GpuSensorNoise, GpuSensorProcessor, develop::pipeline_error,
    normalize::invalid,
};
use crate::spatial::{resources::ResidentLayout, source::ResidentCameraPlanes};
use crate::{GpuCaptureProcessor, GpuCapturedSource, GpuPreviewError, SpatialMetrics};

impl GpuDevelopedSource {
    /// Whether the detail stage had nothing to do, so that this is the demosaiced image, which
    /// [`GpuSensorProcessor::develop_detail`] starts from.
    #[must_use]
    pub fn is_demosaiced_image(&self) -> bool {
        !self.captured.detail_contract.is_active()
    }
}

impl GpuSensorProcessor {
    /// Whether the demosaiced image of `frame` would fit the memory budget together with the image
    /// that [`Self::develop_detail`] makes from it for `recipe`. `false` as well when `recipe`
    /// leaves the detail stage nothing to do: [`Self::develop`] then gives the demosaiced image.
    #[must_use]
    pub fn fits_demosaiced_image(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
    ) -> bool {
        let Some(remaining) = self.budget.remaining() else {
            return false;
        };
        let limits = self.device.limits();
        let fits = Self::supported_metadata(frame, recipe, options).and_then(|metadata| {
            let dimensions = metadata.sensor().crop_dimensions();
            let contract = metadata.detail_contract().map_err(pipeline_error)?;
            let planes = self.detail_layout(dimensions, remaining)?.resident_bytes;
            let scratch = GpuCaptureProcessor::from_resident_bytes(
                &contract, dimensions, remaining, &limits,
            )?;
            Ok(contract.is_active() && 2 * planes + scratch <= remaining)
        });
        fits.unwrap_or(false)
    }

    /// Develop `frame` like [`Self::develop`] from its `demosaiced` image, which stays as it is.
    /// The result shares its planes if `recipe` leaves the detail stage nothing to do. `earlier` is
    /// what the stages before took, for the diagnostics, if they ran for this result.
    ///
    /// # Errors
    /// [`GpuPreviewError::BaseMismatch`] when `demosaiced` is not the demosaiced image of `recipe`,
    /// and [`GpuPreviewError::OverBudget`] when there is no room for a second image.
    #[allow(clippy::too_many_arguments)]
    pub fn develop_detail(
        &self,
        cpu: &CpuPipeline,
        demosaiced: &GpuDevelopedSource,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        noise: &mut GpuSensorNoise,
        earlier: StageTimings,
        cancellation: &CancellationToken,
    ) -> Result<(GpuDevelopedSource, SpatialMetrics), GpuPreviewError> {
        super::normalize::check_cancel(cancellation)?;
        let metadata = Self::supported_metadata(frame, recipe, options)?;
        if !demosaiced.is_demosaiced_image()
            || !demosaiced.metadata.has_same_camera_image(&metadata)
        {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "the kept image is not the demosaiced image of this recipe".into(),
            });
        }
        let contract = metadata.detail_contract().map_err(pipeline_error)?;
        let mut metrics = SpatialMetrics {
            sensor_gpu: true,
            estimated_gpu_bytes: demosaiced.captured.estimated_bytes(),
            ..Default::default()
        };
        let planes = if contract.is_active() {
            let scopes = crate::error_scopes::ErrorScopes::push(&self.device);
            let result = self.detail_planes(
                &demosaiced.captured.planes,
                &metadata,
                noise,
                &mut metrics,
                cancellation,
            );
            let gpu_error = scopes.finish();
            super::normalize::check_cancel(cancellation)?;
            if let Some(error) = gpu_error {
                return Err(invalid(&error.to_string()));
            }
            std::sync::Arc::new(result?)
        } else {
            std::sync::Arc::clone(&demosaiced.captured.planes)
        };
        let description = cpu
            .describe_sensor_completion(&metadata, demosaiced.diagnostics, earlier, cancellation)
            .map_err(pipeline_error)?;
        let source = GpuDevelopedSource {
            captured: GpuCapturedSource {
                planes,
                description,
                detail_contract: contract,
                uploaded_bytes: 0,
            },
            metadata,
            diagnostics: demosaiced.diagnostics,
        };
        Ok((source, metrics))
    }

    /// The result of the detail stage of `metadata` on `demosaiced`, in planes of its own.
    fn detail_planes(
        &self,
        demosaiced: &ResidentCameraPlanes,
        metadata: &SensorCameraMetadata,
        noise: &mut GpuSensorNoise,
        metrics: &mut SpatialMetrics,
        cancellation: &CancellationToken,
    ) -> Result<ResidentCameraPlanes, GpuPreviewError> {
        let contract = metadata.detail_contract().map_err(pipeline_error)?;
        let remaining = || self.budget.remaining().unwrap_or(0);
        let layout = self.detail_layout(metadata.sensor().crop_dimensions(), remaining())?;
        let planes = ResidentCameraPlanes::with_budget(&self.device, layout, self.budget)?;
        let mut processor =
            GpuCaptureProcessor::new(&self.device, &self.queue)?.in_pool(self.budget.pool());
        processor.set_remaining_budget(remaining());
        #[cfg(test)]
        processor.force_maximum_tile_edge(self.maximum_tile_edge as usize);
        metrics.capture = noise.develop_with(metadata, |noise| {
            processor.process_from_resident(&contract, demosaiced, &planes, noise, cancellation)
        })?;
        metrics.submissions = metrics.capture.submissions;
        metrics.estimated_gpu_bytes += metrics.capture.estimated_gpu_bytes;
        Ok(planes)
    }

    /// The layout of an image that the GPU fills from another one.
    fn detail_layout(
        &self,
        (width, height): (usize, usize),
        budget: u64,
    ) -> Result<ResidentLayout, GpuPreviewError> {
        let limits = self.device.limits();
        ResidentLayout::new_generated(width, height, 0, 0, budget, &limits, self.maximum_tile_edge)
    }
}
