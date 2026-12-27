//! The demosaiced image of a recipe with **Local detail**, kept on the GPU.
//!
//! Every image of such a recipe is this one after the detail stage, so a step of a local detail
//! slider runs only that stage. Next to the images of the recipe it needs a set of camera planes:
//!
//! - **Fit preview:** it replaces the planes of the image that was developed last, which are only
//!   needed until that image is reduced. Only developing takes more memory.
//! - **Source 1:1:** every image is a set of planes. This one is a further set, unless the photo
//!   itself has no detail settings and therefore is the demosaiced image.
//!
//! It gives way to everything else: what does not fit next to it is done again without it.
use rohditor_core::{CancellationToken, CpuPipeline, PreviewOptions, StageTimings};
use rohditor_edit::{DetailSettings, EditRecipe};
use rohditor_gpu::{GpuDevelopedSource, GpuPreviewError, SpatialMetrics};
use rohditor_raw::RawFrame;

use super::{PreCaptureKey, SpatialCache};

/// Whether to keep the demosaiced image, and the kept one.
#[derive(Default)]
pub(super) struct DemosaicedImage {
    enabled: bool,
    kept: Option<(PreCaptureKey, GpuDevelopedSource)>,
}

impl DemosaicedImage {
    /// Keep the image from now on, or drop it.
    pub(super) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.kept = None;
        }
    }

    pub(super) fn drop_image(&mut self) {
        self.kept = None;
    }

    pub(super) const fn is_kept(&self) -> bool {
        self.kept.is_some()
    }

    /// Drop an image of another camera source than `key`, and take over `developed` if it is the
    /// demosaiced image of this one.
    pub(super) fn update(
        &mut self,
        key: &PreCaptureKey,
        developed: Option<(&PreCaptureKey, &GpuDevelopedSource)>,
    ) {
        self.kept.take_if(|(kept, _)| kept != key);
        if self.enabled && self.kept.is_none() {
            self.kept = developed
                .filter(|(developed, source)| *developed == key && source.is_demosaiced_image())
                .map(|(_, source)| (key.clone(), source.clone()));
        }
    }
}

impl SpatialCache {
    /// Develop `recipe` on the GPU, from the kept demosaiced image if there is one. `key` is that
    /// of the camera source.
    pub(super) fn develop_sensor(
        &mut self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        key: &PreCaptureKey,
        cancellation: &CancellationToken,
    ) -> Result<(GpuDevelopedSource, SpatialMetrics), GpuPreviewError> {
        let sensor = self.sensor.as_ref().expect("sensor initialized");
        let noise = &mut self.sensor_noise;
        let mut demosaic = None;
        if self.demosaiced.enabled
            && self.demosaiced.kept.is_none()
            && sensor.fits_demosaiced_image(frame, recipe, options)
        {
            let plain = recipe.with_detail_settings(DetailSettings::default());
            let (image, metrics) =
                sensor.develop(cpu, frame, &plain, options, noise, cancellation)?;
            self.demosaiced.kept = Some((key.clone(), image));
            demosaic = Some(metrics);
        }
        if let Some((_, image)) = &self.demosaiced.kept {
            let earlier = match demosaic {
                Some(_) => image.initial_description().preparation_timings(),
                None => StageTimings::default(),
            };
            let developed = sensor.develop_detail(
                cpu,
                image,
                frame,
                recipe,
                options,
                noise,
                earlier,
                cancellation,
            );
            match developed {
                Ok((source, detail)) => {
                    let metrics = match demosaic {
                        Some(mut metrics) => {
                            metrics.capture = detail.capture;
                            metrics.submissions += detail.submissions;
                            metrics.estimated_gpu_bytes =
                                metrics.estimated_gpu_bytes.max(detail.estimated_gpu_bytes);
                            metrics
                        }
                        None => detail,
                    };
                    return Ok((source, metrics));
                }
                // No room for a second image, or not the image of this recipe after all.
                Err(GpuPreviewError::OverBudget { .. } | GpuPreviewError::BaseMismatch { .. }) => {
                    self.demosaiced.kept = None;
                }
                Err(error) => return Err(error),
            }
        }
        sensor.develop(cpu, frame, recipe, options, noise, cancellation)
    }

    /// Run `prepare`. If that does not fit the GPU memory while a demosaiced image is kept, drop
    /// that image and run it again.
    pub(super) fn with_room<T>(
        &mut self,
        mut prepare: impl FnMut(&mut Self) -> Result<T, GpuPreviewError>,
    ) -> Result<T, GpuPreviewError> {
        match prepare(self) {
            Err(GpuPreviewError::OverBudget { reason }) if self.demosaiced.is_kept() => {
                tracing::debug!(%reason, "dropping the kept demosaiced image");
                self.demosaiced.set_enabled(false);
                prepare(self)
            }
            result => result,
        }
    }
}
