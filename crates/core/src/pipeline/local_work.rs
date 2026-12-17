//! Per-render preparation of the adjustment stage: local adjustments (mask layers) and the
//! scratch of the presence stage and the frame the plugin stage writes into.
//!
//! Resolved before the working-set check, so the bytes of prepared masks, tone tables,
//! per-thread row scratch, local detail copies and presence scratch count towards `MemoryEstimate` and the CPU
//! limit.

use rohditor_edit::EditRecipe;

use super::local_detail;
use super::memory::validate_working_set;
use super::prepare::DemosaicedBase;
use crate::cpu::{LocalStage, RefineSource, presence_stage_bytes, refine_peak_bytes};
use crate::plugin_stage::{PluginSet, plugin_stage_bytes};
use crate::{CancellationToken, PipelineError};

/// Mask layers of one render, prepared for the developed frame.
#[derive(Debug, Default)]
pub(super) struct LocalWork {
    pub(super) stage: Option<LocalStage>,
    detail_bytes: usize,
    presence_bytes: usize,
    plugin_bytes: usize,
}

impl LocalWork {
    pub(super) fn prepare(
        base: &DemosaicedBase,
        recipe: &EditRecipe,
        plugins: &PluginSet,
        cancellation: &CancellationToken,
    ) -> Result<Self, PipelineError> {
        let images = &base.local_detail;
        let (width, height) = (base.image.width(), base.image.height());
        // Refining a layer allocates several full-frame planes: refuse before the first one.
        let refine_peak = refine_peak_bytes(recipe, width, height);
        if refine_peak > 0 {
            validate_working_set(base.buffer_bytes().saturating_add(refine_peak))?;
        }
        let refine = RefineSource::new(&base.image, recipe, &base.refined_masks, cancellation);
        let stage = LocalStage::prepare(
            recipe,
            width,
            height,
            &|layer| local_detail::image_for_layer(images, recipe, layer),
            Some(&refine),
        )?;
        // Also when no layer is active any more, so the cache lets go of planes of removed ones.
        refine.finish();
        Ok(Self {
            stage,
            detail_bytes: local_detail::images_bytes(images),
            presence_bytes: presence_stage_bytes(recipe, base.image.width(), base.image.height()),
            plugin_bytes: plugin_stage_bytes(recipe, plugins, width, height),
        })
    }

    /// Bytes held beyond the image buffers while this work renders.
    pub(super) fn bytes(&self) -> usize {
        self.stage
            .as_ref()
            .map_or(0, LocalStage::bytes)
            .saturating_add(self.detail_bytes)
            .saturating_add(self.presence_bytes)
            .saturating_add(self.plugin_bytes)
    }
}
