//! GPU images of a recipe with **Local detail**: the photo and the copies that mask layers
//! blend in, each developed with its own detail settings.
//!
//! All of them stay on the GPU between previews, so that a mask or color edit develops nothing
//! and a local detail slider develops only its own copy, from the demosaiced image kept in
//! `demosaiced_image.rs`.
use rohditor_core::{CancellationToken, CpuPipeline, PreviewOptions, local_detail_variants};
use rohditor_edit::EditRecipe;
use rohditor_gpu::{GpuPreviewError, SpatialMetrics, full_resolution_detail_variants};
use rohditor_raw::RawFrame;

use super::{DemosaicedBaseKey, PreparedSpatial, PreviewCacheKeys, SpatialCache};

/// One developed image without its copies.
pub(super) struct DetailImage {
    /// Of the recipe that this image alone was developed from.
    key: DemosaicedBaseKey,
    image: PreparedSpatial,
    sensor_gpu: bool,
    /// Why the sensor stages ran on the CPU, if they did.
    recovery: Option<String>,
}

/// A recipe to develop one image from, and its keys.
struct Request {
    recipe: EditRecipe,
    keys: PreviewCacheKeys,
}

impl SpatialCache {
    /// The source for `recipe` with the copies its mask layers need.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_gpu_images(
        &mut self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        cancellation: &CancellationToken,
        full_resolution: bool,
    ) -> Result<(PreparedSpatial, SpatialMetrics), GpuPreviewError> {
        let variants = if full_resolution {
            full_resolution_detail_variants(recipe)?
        } else {
            local_detail_variants(recipe)
        };
        if variants.is_empty() {
            self.detail_images.clear();
            self.demosaiced.set_enabled(false);
            return self.prepare_gpu_inner(
                cpu,
                frame,
                recipe,
                options,
                keys,
                cancellation,
                full_resolution,
            );
        }
        // Retouched images at full resolution need the room of the planes they are made from.
        self.demosaiced
            .set_enabled(!(full_resolution && recipe.retouch.is_active()));
        let requests: Vec<Request> = std::iter::once(recipe.detail_settings())
            .chain(variants)
            .map(|settings| {
                let recipe = recipe.with_detail_settings(settings);
                let document_id = keys.decoded.document_id;
                let keys =
                    PreviewCacheKeys::new_for_pipeline(document_id, frame, &recipe, options, cpu);
                Request { recipe, keys }
            })
            .collect();

        // Dropped before anything is developed, so that it fits into their memory.
        self.detail_images.retain(|kept| {
            kept.image.is_full_resolution() == full_resolution
                && requests.iter().any(|request| request.serves(kept))
        });
        let metrics = self.develop_missing_images(
            cpu,
            frame,
            &requests,
            options,
            cancellation,
            full_resolution,
        )?;
        if !full_resolution && self.demosaiced.is_kept() {
            // The image is reduced, and the kept one can make these planes again.
            self.sensor_source = None;
        }
        let mut images = requests.iter().map(|request| {
            self.detail_images
                .iter()
                .find(|kept| request.serves(kept))
                .expect("every requested image was developed")
                .image
                .clone()
        });
        let photo = images.next().expect("the photo itself is requested");
        Ok((photo.with_detail_copies(images)?, metrics))
    }

    /// Develop the images of `requests` that are not kept yet, one after the other: only the
    /// planes of the last one stay next to the finished images.
    fn develop_missing_images(
        &mut self,
        cpu: &CpuPipeline,
        frame: &RawFrame,
        requests: &[Request],
        options: PreviewOptions,
        cancellation: &CancellationToken,
        full_resolution: bool,
    ) -> Result<SpatialMetrics, GpuPreviewError> {
        let mut missing: Vec<&Request> = requests
            .iter()
            .filter(|request| !self.detail_images.iter().any(|kept| request.serves(kept)))
            .collect();
        // Resident planes serve their image without developing it, but only until the next one.
        missing.sort_by_key(|request| !self.has_resident_planes(&request.keys));

        let mut metrics: Option<SpatialMetrics> = None;
        for Request { recipe, keys } in missing {
            let resident = self.detail_image_bytes();
            let (image, developed) = self.prepare_gpu_inner(
                cpu,
                frame,
                recipe,
                options,
                keys,
                cancellation,
                full_resolution,
            )?;
            self.detail_images.push(DetailImage {
                key: keys.demosaiced.clone(),
                image,
                sensor_gpu: developed.sensor_gpu,
                recovery: self.recovery.take(),
            });
            match &mut metrics {
                Some(metrics) => metrics.add_detail_copy(&developed, resident),
                None => metrics = Some(developed),
            }
        }
        let mut metrics = metrics.unwrap_or_default();
        metrics.estimated_gpu_bytes = metrics.estimated_gpu_bytes.max(self.detail_image_bytes());
        metrics.sensor_gpu = self.detail_images.iter().all(|kept| kept.sensor_gpu);
        self.recovery = self
            .detail_images
            .iter()
            .find_map(|kept| kept.recovery.clone());
        Ok(metrics)
    }

    /// Whether the resident camera planes were developed with the detail settings of `keys`.
    fn has_resident_planes(&self, keys: &PreviewCacheKeys) -> bool {
        let planes = self.sensor_source.as_ref().map(|(key, _)| key);
        let planes = planes.or(self.gpu_captured.as_ref().map(|(key, _)| key));
        planes.is_some_and(|key| key.settings == keys.reconstructed.detail)
    }

    fn detail_image_bytes(&self) -> u64 {
        self.detail_images
            .iter()
            .map(|kept| kept.image.estimated_bytes())
            .sum()
    }
}

impl Request {
    fn serves(&self, kept: &DetailImage) -> bool {
        kept.key == self.keys.demosaiced
    }
}

#[cfg(test)]
#[path = "detail_images_tests.rs"]
pub(super) mod tests;
