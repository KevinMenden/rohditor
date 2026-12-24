//! Per-render preparation of the adjustment stage: local adjustments (mask layers) and the
//! scratch of the presence stage and the frame the plugin stage writes into.
//!
//! Resolved before the working-set check, so the bytes of prepared masks, tone tables,
//! per-thread row scratch, local detail copies and presence scratch count towards `MemoryEstimate` and the CPU
//! limit.

use rohditor_edit::EditRecipe;
use rohditor_image::LinearRgbImage;

use super::local_detail::{self, LocalDetailImage};
use super::working_set::validate_working_set;
use crate::cpu::{
    LocalStage, RefineSource, RefinedMaskCache, presence_stage_bytes, refine_peak_bytes,
};
use crate::plugin_stage::{PluginSet, plugin_stage_bytes};
use crate::{CancellationToken, PipelineError};

/// Mask layers of one render, prepared for the developed frame.
#[derive(Debug, Default)]
pub(crate) struct LocalWork {
    pub(crate) stage: Option<LocalStage>,
    detail_bytes: usize,
    presence_bytes: usize,
    plugin_bytes: usize,
}

impl LocalWork {
    /// `image` is the base, `local_detail` the developed copies its layers blend in, and
    /// `refined_masks` keeps refined mask planes of this image between renders.
    pub(crate) fn prepare(
        image: &LinearRgbImage<f32>,
        local_detail: &[LocalDetailImage],
        refined_masks: &RefinedMaskCache,
        recipe: &EditRecipe,
        plugins: &PluginSet,
        cancellation: &CancellationToken,
    ) -> Result<Self, PipelineError> {
        let (width, height) = (image.width(), image.height());
        // Refining a layer allocates several full-frame planes: refuse before the first one.
        let refine_peak = refine_peak_bytes(recipe, width, height);
        if refine_peak > 0 {
            let held = size_of_val(image.data())
                .saturating_add(local_detail::images_bytes(local_detail))
                .saturating_add(refined_masks.bytes());
            validate_working_set(held.saturating_add(refine_peak))?;
        }
        let refine = RefineSource::new(image, recipe, refined_masks, cancellation);
        let stage = LocalStage::prepare(
            recipe,
            width,
            height,
            &|layer| local_detail::image_for_layer(local_detail, recipe, layer),
            Some(&refine),
        )?;
        // Also when no layer is active any more, so the cache lets go of planes of removed ones.
        refine.finish();
        Ok(Self {
            stage,
            detail_bytes: local_detail::images_bytes(local_detail),
            presence_bytes: presence_stage_bytes(recipe, width, height),
            plugin_bytes: plugin_stage_bytes(recipe, plugins, width, height),
        })
    }

    /// The work left for a render that starts from a kept frame before the plugins: the mask
    /// layers are already applied to it. `retained_bytes` is what the base still holds for them.
    pub(crate) fn after_per_pixel(
        recipe: &EditRecipe,
        plugins: &PluginSet,
        width: usize,
        height: usize,
        retained_bytes: usize,
    ) -> Self {
        Self {
            stage: None,
            detail_bytes: retained_bytes,
            presence_bytes: presence_stage_bytes(recipe, width, height),
            plugin_bytes: plugin_stage_bytes(recipe, plugins, width, height),
        }
    }

    /// Bytes held beyond the image buffers while this work renders.
    pub(crate) fn bytes(&self) -> usize {
        self.stage
            .as_ref()
            .map_or(0, LocalStage::bytes)
            .saturating_add(self.detail_bytes)
            .saturating_add(self.presence_bytes)
            .saturating_add(self.plugin_bytes)
    }
}
