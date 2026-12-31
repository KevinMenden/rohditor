//! `CpuPipeline`: preview, source-scale, and export rendering on the CPU.

use super::camera_source::prepare_reconstructed_preview;
use super::local_detail;
use super::memory::{LocalWorkHeld, memory_estimate};
use super::prepare::{
    CpuPreviewWorkspace, DemosaicedBase, ReconstructedPreview, prepare_base,
    prepare_demosaiced_preview, prepare_demosaiced_preview_owned, validate_base_recipe,
};
use super::timings::StageTimings;
use super::types::{ExportRenderResult, PreviewOptions, RenderOptions, RenderResult};
use crate::analysis::Histogram;
use crate::base_render::{
    LocalWork, dimension_overflow, output_geometry, render_output, validate_working_set,
};
use crate::cpu::{
    DisplayOutput, PresenceOffsets, Rendition, apply_effects, apply_per_pixel_adjustments,
    apply_post_per_pixel_adjustments, render_display, render_sharpened_export,
};
use crate::export_resize::resize_for_export;
use crate::loaded_assets::{LoadedAssets, LutSet};
use crate::plugin_stage::{PluginSet, PluginStageCache, has_runnable_edits};
use crate::{
    CancellationToken, DitherMode, ExportColorSpace, ExportImage, OutputBitDepth, OutputPolicy,
    OutputSharpening, OutputSize, PipelineError, local_detail_variants,
};
use rohditor_edit::EditRecipe;
use rohditor_neural::{LazyDemosaicer, ModelId, NeuralDemosaicer};
use rohditor_optics::{OpticsProvenance, OpticsService};
use rohditor_raw::RawFrame;
use std::mem::size_of;
use std::sync::Arc;
use std::time::Instant;

/// Deterministic, headless CPU implementation of the Phase 2 reference pipeline.
#[derive(Debug, Clone)]
pub struct CpuPipeline {
    optics: Option<Arc<OpticsService>>,
    /// Model for [`DemosaicAlgorithm::Neural`], loaded on first use; without one, that
    /// algorithm fails with [`PipelineError::NeuralUnavailable`].
    neural: Option<LazyDemosaicer>,
    /// Plugins and LUTs of recipes; none unless the app runtime loaded some.
    pub(super) assets: LoadedAssets,
}

impl Default for CpuPipeline {
    fn default() -> Self {
        Self::without_optics()
    }
}

impl CpuPipeline {
    /// Construct a pipeline with one immutable optics database snapshot.
    #[must_use]
    pub fn new(optics: Arc<OpticsService>) -> Self {
        Self {
            optics: Some(optics),
            neural: None,
            assets: LoadedAssets::default(),
        }
    }

    /// Construct a pipeline for recipes whose optics profile is off.
    #[must_use]
    pub fn without_optics() -> Self {
        Self {
            optics: None,
            neural: None,
            assets: LoadedAssets::default(),
        }
    }

    /// Enable [`DemosaicAlgorithm::Neural`] with a loaded model.
    #[must_use]
    pub fn with_neural(self, neural: Arc<NeuralDemosaicer>) -> Self {
        self.with_neural_model(Some(neural.into()))
    }

    /// Use `model` for [`DemosaicAlgorithm::Neural`]. It is loaded when a photo first needs it.
    #[must_use]
    pub fn with_neural_model(mut self, model: Option<LazyDemosaicer>) -> Self {
        self.neural = model;
        self
    }

    /// The model of [`Self::with_neural_model`], loaded or not.
    #[must_use]
    pub const fn neural_model(&self) -> Option<&LazyDemosaicer> {
        self.neural.as_ref()
    }

    /// Run the plugin edits of recipes with `plugins`. Without them, plugin edits are kept in
    /// the recipe but not applied.
    #[must_use]
    pub fn with_plugins(mut self, plugins: PluginSet) -> Self {
        self.assets.plugins = plugins;
        self
    }

    /// The immutable plugin snapshot attached to this pipeline.
    #[must_use]
    pub const fn plugins(&self) -> &PluginSet {
        &self.assets.plugins
    }

    /// Apply the LUTs of recipes from `luts`. A LUT that is not among them is kept in the recipe
    /// but not applied.
    #[must_use]
    pub fn with_luts(mut self, luts: LutSet) -> Self {
        self.assets.luts = luts;
        self
    }

    /// The LUTs this pipeline can apply.
    #[must_use]
    pub fn luts(&self) -> &LutSet {
        &self.assets.luts
    }

    /// The neural demosaic model, if there is one that loads. The first call loads it, so ask only
    /// for a photo that needs it.
    #[must_use]
    pub fn neural(&self) -> Option<&NeuralDemosaicer> {
        self.neural.as_ref()?.get().ok()
    }

    /// Identity of the neural model, for cache keys over its results. Loads it like
    /// [`Self::neural`].
    #[must_use]
    pub fn neural_model_id(&self) -> Option<ModelId> {
        self.neural().map(NeuralDemosaicer::model_id)
    }

    /// The shared optics service, when this processor has one.
    #[must_use]
    pub fn optics_service(&self) -> Option<&Arc<OpticsService>> {
        self.optics.as_ref()
    }

    /// Resolve the plan identity used by a reconstructed camera-native cache
    /// entry without allocating or processing image pixels.
    #[must_use]
    pub fn optics_cache_provenance(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
    ) -> Option<OpticsProvenance> {
        crate::optics::cache_provenance(self.optics.as_deref(), frame, recipe, options)
    }

    pub fn render(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
    ) -> Result<RenderResult, PipelineError> {
        let total_started = Instant::now();
        let base = prepare_base(
            self,
            frame,
            recipe,
            options,
            LocalWorkHeld::ThroughOutput,
            &CancellationToken::new(),
        )?;
        let mut result = render_base(
            base,
            recipe,
            options.output_policy,
            &self.assets,
            &CancellationToken::new(),
        )?;
        result.timings.total = total_started.elapsed();
        Ok(result)
    }

    /// Build the stable linear base for an interactive preview.
    ///
    /// Only the recipe's white balance participates in the resulting pixels;
    /// downstream edits are validated but deliberately left for
    /// [`Self::render_preview_from_base`].
    ///
    /// # Errors
    ///
    /// Returns [`PipelineError`] for invalid metadata, recipes, dimensions,
    /// color transforms, allocation failures, working-set limits, or
    /// cancellation.
    pub fn prepare_preview_base(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        cancellation: &CancellationToken,
    ) -> Result<DemosaicedBase, PipelineError> {
        let variants = local_detail_variants(recipe);
        if !variants.is_empty() {
            return local_detail::prepare_base(
                self,
                frame,
                recipe,
                options,
                &variants,
                LocalWorkHeld::ThroughOutput,
                cancellation,
            );
        }
        let reconstructed =
            self.prepare_preview_reconstruction(frame, recipe, options, cancellation)?;
        let mut base =
            self.prepare_preview_base_from_reconstruction(&reconstructed, recipe, cancellation)?;
        base.timings.absorb_preparation(&reconstructed.timings);
        Ok(base)
    }

    /// Reconstruct and antialias a camera-native preview base for reuse across
    /// white-balance and downstream edit changes.
    pub fn prepare_preview_reconstruction(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        cancellation: &CancellationToken,
    ) -> Result<ReconstructedPreview, PipelineError> {
        prepare_reconstructed_preview(self, frame, recipe, options, cancellation)
    }

    /// Apply white balance and camera color conversion to a retained
    /// reconstructed preview.
    pub fn prepare_preview_base_from_reconstruction(
        &self,
        reconstructed: &ReconstructedPreview,
        recipe: &EditRecipe,
        cancellation: &CancellationToken,
    ) -> Result<DemosaicedBase, PipelineError> {
        prepare_demosaiced_preview(reconstructed, recipe, cancellation)
    }

    /// Apply downstream edits and output conversion to a reusable preview base.
    /// `workspace` keeps the scene-linear working allocation between calls.
    ///
    /// # Errors
    ///
    /// Returns [`PipelineError`] when the recipe is invalid, its white balance
    /// does not match the base, output conversion fails, the retained-base
    /// working set exceeds the configured limit, or the render is cancelled.
    pub fn render_preview_from_base(
        &self,
        base: &DemosaicedBase,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        workspace: &mut CpuPreviewWorkspace,
        cancellation: &CancellationToken,
    ) -> Result<RenderResult, PipelineError> {
        self.render_from_base(base, recipe, output_policy, workspace, None, cancellation)
    }

    /// [`Self::render_preview_from_base`] that keeps the frame before the **Plugin stage** and a
    /// frame inside it in `plugin_cache`, so a changed plugin edit runs again only from there on.
    ///
    /// `plugin_cache` is empty or was filled from this `base` with the same per-pixel global and
    /// local adjustments. It ends up empty when no plugin edit runs, and a cancelled or failed
    /// render leaves it usable.
    ///
    /// # Errors
    ///
    /// Like [`Self::render_preview_from_base`].
    pub fn render_preview_with_plugin_cache(
        &self,
        base: &DemosaicedBase,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        workspace: &mut CpuPreviewWorkspace,
        plugin_cache: &mut PluginStageCache,
        cancellation: &CancellationToken,
    ) -> Result<RenderResult, PipelineError> {
        let plugin_cache = if has_runnable_edits(recipe, &self.assets.plugins) {
            Some(plugin_cache)
        } else {
            *plugin_cache = PluginStageCache::default();
            None
        };
        self.render_from_base(
            base,
            recipe,
            output_policy,
            workspace,
            plugin_cache,
            cancellation,
        )
    }

    fn render_from_base(
        &self,
        base: &DemosaicedBase,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        workspace: &mut CpuPreviewWorkspace,
        plugin_cache: Option<&mut PluginStageCache>,
        cancellation: &CancellationToken,
    ) -> Result<RenderResult, PipelineError> {
        let total_started = Instant::now();
        cancellation.checkpoint()?;
        validate_base_recipe(base, recipe)?;
        let retained_base_bytes = base
            .image
            .data()
            .len()
            .checked_mul(size_of::<f32>())
            .ok_or_else(|| dimension_overflow(base.image.width(), base.image.height()))?;
        let geometry = output_geometry(base.image(), base.source_orientation, recipe)?;
        let from_plugins = plugin_cache.as_ref().is_some_and(|cache| cache.has_input());
        let local = if from_plugins {
            let (width, height) = (base.image.width(), base.image.height());
            let retained = base.buffer_bytes().saturating_sub(retained_base_bytes);
            LocalWork::after_per_pixel(recipe, &self.assets.plugins, width, height, retained)
        } else {
            base.local_work(recipe, &self.assets.plugins, cancellation)?
        };
        // The two frames a plugin cache can hold, and the Presence planes it already does. When
        // this render fills it, `local` counts those.
        let kept_bytes = plugin_cache.as_ref().map_or(0, |cache| {
            let presence = cache.local_presence().map_or(0, PresenceOffsets::bytes);
            retained_base_bytes
                .saturating_mul(2)
                .saturating_add(presence)
        });
        let mut memory = memory_estimate(
            base,
            size_of::<u8>(),
            geometry,
            geometry.output_dimensions(),
            false,
            local.bytes().saturating_add(kept_bytes),
            LocalWorkHeld::ThroughOutput,
        )?;
        let retained_peak = base
            .decoded_raw_bytes
            .checked_add(retained_base_bytes)
            .and_then(|bytes| bytes.checked_add(retained_base_bytes))
            .and_then(|bytes| bytes.checked_add(memory.display_rgb_bytes))
            .and_then(|bytes| bytes.checked_add(memory.local_adjustment_bytes))
            .ok_or_else(|| dimension_overflow(base.image.width(), base.image.height()))?;
        memory.estimated_peak_bytes = memory.estimated_peak_bytes.max(retained_peak);
        validate_working_set(memory.estimated_peak_bytes)?;

        let working = if from_plugins {
            workspace.sized_like(base)
        } else {
            workspace.reset_from(base)
        };
        cancellation.checkpoint()?;
        let rendered = render_output(
            working,
            geometry,
            recipe,
            &local,
            &self.assets,
            output_policy,
            plugin_cache,
            cancellation,
        )?;
        let histogram = Histogram::from_display_rgb8(&rendered.image);
        let timings = StageTimings {
            adjustments: rendered.adjustments,
            output_conversion: rendered.output_conversion,
            total: total_started.elapsed(),
            ..StageTimings::default()
        };

        Ok(RenderResult {
            image: rendered.image,
            histogram,
            timings,
            highlight_diagnostics: base.highlight_diagnostics,
            detail: base.detail,
            output_gamut_diagnostics: rendered.gamut_diagnostics,
            highlight_stats: base.highlight_stats(),
            optics_provenance: base.optics_provenance.clone(),
            memory,
        })
    }

    /// Render an sRGB8 preview after full-crop demosaic and antialiased linear
    /// reduction.
    pub fn render_preview(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
    ) -> Result<RenderResult, PipelineError> {
        let total_started = Instant::now();
        let base = self.prepare_preview_base(frame, recipe, options, &CancellationToken::new())?;
        let mut result = render_base(
            base,
            recipe,
            options.render.output_policy,
            &self.assets,
            &CancellationToken::new(),
        )?;
        result.timings.total = total_started.elapsed();
        Ok(result)
    }

    /// Render a cancellable full-resolution 8-bit display image for temporary
    /// one-source-pixel inspection in the desktop viewport.
    ///
    /// Unlike the retained preview-base path, this mutates one full-resolution
    /// linear buffer in place and releases it after output conversion. This
    /// keeps source-scale inspection within the Phase 9 transient-memory
    /// budget without making a 24 MP linear cache resident.
    pub fn render_source_scale_preview(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        cancellation: &CancellationToken,
    ) -> Result<RenderResult, PipelineError> {
        let total_started = Instant::now();
        let base = prepare_base(
            self,
            frame,
            recipe,
            options,
            LocalWorkHeld::ThroughOutput,
            cancellation,
        )?;
        let mut result = render_base(
            base,
            recipe,
            options.output_policy,
            &self.assets,
            cancellation,
        )?;
        result.timings.total = total_started.elapsed();
        Ok(result)
    }

    /// [`Self::render_source_scale_preview`] from a reconstruction at the size of the source, so
    /// a caller that keeps the camera source does not develop it again. Recipes with **Local
    /// detail** need copies that this does not make: they are refused.
    ///
    /// # Errors
    ///
    /// Returns [`PipelineError`] when the recipe is invalid or does not match the reconstruction,
    /// the working set exceeds the configured limit, or the render is cancelled.
    pub fn render_source_scale_from_reconstruction(
        &self,
        reconstructed: ReconstructedPreview,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        cancellation: &CancellationToken,
    ) -> Result<RenderResult, PipelineError> {
        let started = Instant::now();
        let preparation = reconstructed.timings;
        let mut base = prepare_demosaiced_preview_owned(reconstructed, recipe, cancellation)?;
        base.timings.absorb_preparation(&preparation);
        let mut result = render_base(base, recipe, output_policy, &self.assets, cancellation)?;
        result.timings.total = preparation.total + started.elapsed();
        Ok(result)
    }

    /// Bytes that the render step of a source-scale preview of `frame` holds at its peak, with the
    /// RAW, known before anything is allocated. Developing the photo and local detail copies are
    /// not in it.
    #[must_use]
    pub fn source_scale_render_bytes(&self, frame: &RawFrame, recipe: &EditRecipe) -> usize {
        let (width, height) = (frame.info.width, frame.info.height);
        let raw = size_of_val(&*frame.mosaic);
        let display = width.saturating_mul(height).saturating_mul(3);
        LocalWork::planned_render_bytes(
            recipe,
            &self.assets.plugins,
            (width, height),
            raw,
            0,
            false,
        )
        .saturating_add(display)
    }

    /// Render full-resolution output samples for a subsequent file export.
    /// Prepare full-resolution camera RGB before white balance and color
    /// conversion. This preserves the preview RAW, sharpening, and optics
    /// contracts without reducing the image for display.
    pub fn prepare_export_source(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        cancellation: &CancellationToken,
    ) -> Result<ReconstructedPreview, PipelineError> {
        self.prepare_preview_reconstruction(
            frame,
            recipe,
            PreviewOptions {
                render: options,
                max_long_edge: frame.info.width.max(frame.info.height),
            },
            cancellation,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_export(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        bit_depth: OutputBitDepth,
        dithering: DitherMode,
        size: OutputSize,
        sharpening: Option<OutputSharpening>,
        color_space: ExportColorSpace,
    ) -> Result<ExportRenderResult, PipelineError> {
        let color_space = color_space.display();
        let total_started = Instant::now();
        let mut base = prepare_base(
            self,
            frame,
            recipe,
            options,
            LocalWorkHeld::UntilAdjusted,
            &CancellationToken::new(),
        )?;
        let geometry = output_geometry(&base.image, base.source_orientation, recipe)?;
        let (output_width, output_height) = geometry.output_dimensions();
        let target = size.resolve(output_width, output_height);
        let local = base.local_work(recipe, &self.assets.plugins, &CancellationToken::new())?;
        let memory = memory_estimate(
            &base,
            bit_depth.bytes_per_sample(),
            geometry,
            target,
            sharpening.is_some(),
            local.until_adjusted_bytes(),
            LocalWorkHeld::UntilAdjusted,
        )?;
        let adjustments_started = Instant::now();
        let cancellation = CancellationToken::new();
        let local_presence = apply_per_pixel_adjustments(
            &mut base.image,
            recipe,
            local.stage.as_ref(),
            Rendition::Sdr,
            &self.assets,
            &cancellation,
        )?;
        base.release_local_work(local);
        apply_post_per_pixel_adjustments(
            &mut base.image,
            recipe,
            local_presence.as_ref(),
            &self.assets,
            &cancellation,
        )?;
        drop(local_presence);
        base.timings.adjustments = adjustments_started.elapsed();
        let output_started = Instant::now();
        let highlight_stats = base.highlight_stats();
        // Resizes in linear light. Takes the image, so it is freed as soon as it is not needed.
        let (mut source, mut geometry) =
            resize_for_export(base.image, geometry, target, &cancellation)?;
        // Effects follow the output, so they run on the resized image.
        apply_effects(
            &mut source,
            &mut geometry,
            &recipe.effects,
            &CancellationToken::new(),
        )?;
        let (image, output_gamut_diagnostics) = if let Some(sharpening) = sharpening {
            // Needs the float-encoded image between encode and quantize.
            render_sharpened_export(
                source,
                geometry,
                color_space,
                options.output_policy,
                dithering,
                bit_depth,
                sharpening.params(),
                &CancellationToken::new(),
            )?
        } else {
            let output = DisplayOutput {
                geometry,
                color_space,
                output_policy: options.output_policy,
                dithering,
            };
            let cancellation = CancellationToken::new();
            match bit_depth {
                OutputBitDepth::Eight => {
                    let (image, diagnostics) = render_display(&source, &output, &cancellation)?;
                    (ExportImage::Rgb8(image), diagnostics)
                }
                OutputBitDepth::Sixteen => {
                    let (image, diagnostics) = render_display(&source, &output, &cancellation)?;
                    (ExportImage::Rgb16(image), diagnostics)
                }
            }
        };
        base.timings.output_conversion = output_started.elapsed();
        base.timings.total = total_started.elapsed();

        Ok(ExportRenderResult {
            image,
            timings: base.timings,
            highlight_diagnostics: base.highlight_diagnostics,
            detail: base.detail,
            output_gamut_diagnostics,
            highlight_stats,
            optics_provenance: base.optics_provenance,
            memory,
        })
    }
}

fn render_base(
    mut base: DemosaicedBase,
    recipe: &EditRecipe,
    output_policy: OutputPolicy,
    assets: &LoadedAssets,
    cancellation: &CancellationToken,
) -> Result<RenderResult, PipelineError> {
    validate_base_recipe(&base, recipe)?;
    let geometry = output_geometry(&base.image, base.source_orientation, recipe)?;
    let local = base.local_work(recipe, &assets.plugins, cancellation)?;
    let memory = memory_estimate(
        &base,
        size_of::<u8>(),
        geometry,
        geometry.output_dimensions(),
        false,
        local.bytes(),
        LocalWorkHeld::ThroughOutput,
    )?;

    let rendered = render_output(
        &mut base.image,
        geometry,
        recipe,
        &local,
        assets,
        output_policy,
        None,
        cancellation,
    )?;
    base.timings.adjustments = rendered.adjustments;
    base.timings.output_conversion = rendered.output_conversion;
    base.timings.total = base.timings.metadata
        + base.timings.normalization
        + base.timings.highlight_processing
        + base.timings.false_color
        + base.timings.chroma_noise_reduction
        + base.timings.luminance_noise_reduction
        + base.timings.capture_sharpening
        + base.timings.local_detail
        + base.timings.demosaic
        + base.timings.optics
        + base.timings.defringe
        + base.timings.resampling
        + base.timings.color_conversion
        + base.timings.retouch
        + base.timings.adjustments
        + base.timings.output_conversion;

    Ok(RenderResult {
        histogram: Histogram::from_display_rgb8(&rendered.image),
        image: rendered.image,
        timings: base.timings,
        highlight_diagnostics: base.highlight_diagnostics,
        detail: base.detail,
        output_gamut_diagnostics: rendered.gamut_diagnostics,
        highlight_stats: base.highlight_stats(),
        optics_provenance: base.optics_provenance.clone(),
        memory,
    })
}
