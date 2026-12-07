//! `CpuPipeline`: preview, source-scale, and export rendering on the CPU.

use super::camera_source::prepare_reconstructed_preview;
use super::local_detail;
use super::local_detail::local_detail_variants;
use super::local_work::LocalWork;
use super::memory::{dimension_overflow, memory_estimate, validate_working_set};
use super::prepare::{
    CpuPreviewWorkspace, DemosaicedBase, ReconstructedPreview, prepare_base,
    prepare_base_cancellable, prepare_demosaiced_preview, validate_base_recipe,
};
use super::timings::StageTimings;
use super::types::{ExportRenderResult, OutputPolicy, PreviewOptions, RenderOptions, RenderResult};
use crate::analysis::Histogram;
use crate::cpu::{
    Rendition, apply_adjustments_with_local, render_display_srgb8_cancellable_with_geometry,
    render_display_srgb8_dithered_with_geometry_and_diagnostics,
    render_display_srgb16_with_geometry_and_diagnostics, render_sharpened_export,
};
use crate::export_resize::crop_and_resize;
use crate::{
    CancellationToken, DitherMode, ExportImage, OutputBitDepth, OutputGeometry, OutputSharpening,
    OutputSize, PipelineError,
};
use rohditor_edit::EditRecipe;
use rohditor_image::{LinearRgbImage, Orientation};
use rohditor_neural::{ModelId, NeuralDemosaicer};
use rohditor_optics::{OpticsProvenance, OpticsService};
use rohditor_raw::RawFrame;
use std::mem::size_of;
use std::sync::Arc;
use std::time::Instant;

/// Deterministic, headless CPU implementation of the Phase 2 reference pipeline.
#[derive(Debug, Clone)]
pub struct CpuPipeline {
    optics: Option<Arc<OpticsService>>,
    /// Loaded model for [`DemosaicAlgorithm::Neural`]; without one, that
    /// algorithm fails with [`PipelineError::NeuralUnavailable`].
    neural: Option<Arc<NeuralDemosaicer>>,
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
        }
    }

    /// Construct a pipeline for recipes whose optics profile is off.
    #[must_use]
    pub const fn without_optics() -> Self {
        Self {
            optics: None,
            neural: None,
        }
    }

    /// Enable [`DemosaicAlgorithm::Neural`] with a loaded model.
    #[must_use]
    pub fn with_neural(mut self, neural: Arc<NeuralDemosaicer>) -> Self {
        self.neural = Some(neural);
        self
    }

    /// The neural demosaic model, when one is loaded.
    #[must_use]
    pub fn neural(&self) -> Option<&NeuralDemosaicer> {
        self.neural.as_deref()
    }

    /// Identity of the loaded neural model, for cache keys over its results.
    #[must_use]
    pub fn neural_model_id(&self) -> Option<ModelId> {
        self.neural.as_ref().map(|neural| neural.model_id())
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
        let base = prepare_base(self, frame, recipe, options)?;
        let mut result = render_base(base, recipe, options)?;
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
    /// color transforms, allocation failures, or working-set limits.
    pub fn prepare_preview_base(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
    ) -> Result<DemosaicedBase, PipelineError> {
        self.prepare_preview_base_cancellable(frame, recipe, options, &CancellationToken::new())
    }

    /// Build the preview base while observing a cooperative cancellation token.
    pub fn prepare_preview_base_cancellable(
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
                cancellation,
            );
        }
        let reconstructed =
            self.prepare_preview_reconstruction_cancellable(frame, recipe, options, cancellation)?;
        let mut base = self.prepare_preview_base_from_reconstruction_cancellable(
            &reconstructed,
            recipe,
            cancellation,
        )?;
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
    ) -> Result<ReconstructedPreview, PipelineError> {
        self.prepare_preview_reconstruction_cancellable(
            frame,
            recipe,
            options,
            &CancellationToken::new(),
        )
    }

    /// Cancellable form of [`Self::prepare_preview_reconstruction`].
    pub fn prepare_preview_reconstruction_cancellable(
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
    ) -> Result<DemosaicedBase, PipelineError> {
        self.prepare_preview_base_from_reconstruction_cancellable(
            reconstructed,
            recipe,
            &CancellationToken::new(),
        )
    }

    /// Cancellable form of [`Self::prepare_preview_base_from_reconstruction`].
    pub fn prepare_preview_base_from_reconstruction_cancellable(
        &self,
        reconstructed: &ReconstructedPreview,
        recipe: &EditRecipe,
        cancellation: &CancellationToken,
    ) -> Result<DemosaicedBase, PipelineError> {
        prepare_demosaiced_preview(reconstructed, recipe, cancellation)
    }

    /// Apply downstream edits and output conversion to a reusable preview base.
    ///
    /// # Errors
    ///
    /// Returns [`PipelineError`] when the recipe is invalid, its white balance
    /// does not match the base, output conversion fails, or the retained-base
    /// working set exceeds the configured limit.
    pub fn render_preview_from_base(
        &self,
        base: &DemosaicedBase,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
    ) -> Result<RenderResult, PipelineError> {
        self.render_preview_from_base_reusing(
            base,
            recipe,
            output_policy,
            &mut CpuPreviewWorkspace::default(),
        )
    }

    /// Apply downstream edits using a retained scene-linear working allocation.
    pub fn render_preview_from_base_reusing(
        &self,
        base: &DemosaicedBase,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        workspace: &mut CpuPreviewWorkspace,
    ) -> Result<RenderResult, PipelineError> {
        self.render_preview_from_base_reusing_cancellable(
            base,
            recipe,
            output_policy,
            workspace,
            &CancellationToken::new(),
        )
    }

    /// Cancellable form of [`Self::render_preview_from_base_reusing`].
    pub fn render_preview_from_base_reusing_cancellable(
        &self,
        base: &DemosaicedBase,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        workspace: &mut CpuPreviewWorkspace,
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
        let local = LocalWork::prepare(base, recipe, cancellation)?;
        let mut memory = memory_estimate(
            base,
            size_of::<u8>(),
            geometry,
            geometry.output_dimensions(),
            false,
            local.bytes(),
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

        let working = workspace.reset_from(base);
        cancellation.checkpoint()?;
        let mut timings = StageTimings::default();
        let adjustments_started = Instant::now();
        apply_adjustments_with_local(
            working,
            recipe,
            local.stage.as_ref(),
            Rendition::Sdr,
            cancellation,
        )?;
        timings.adjustments = adjustments_started.elapsed();

        let output_started = Instant::now();
        let (image, output_gamut_diagnostics) = render_display_srgb8_cancellable_with_geometry(
            working,
            geometry,
            output_policy,
            cancellation,
        )?;
        let histogram = Histogram::from_display_rgb8(&image);
        timings.output_conversion = output_started.elapsed();
        timings.total = total_started.elapsed();

        Ok(RenderResult {
            image,
            histogram,
            timings,
            highlight_diagnostics: base.highlight_diagnostics,
            detail: base.detail,
            output_gamut_diagnostics,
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
        let base = self.prepare_preview_base(frame, recipe, options)?;
        let mut result = render_base(base, recipe, options.render)?;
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
    pub fn render_source_scale_preview_cancellable(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
        cancellation: &CancellationToken,
    ) -> Result<RenderResult, PipelineError> {
        let total_started = Instant::now();
        let mut base = prepare_base_cancellable(self, frame, recipe, options, cancellation)?;
        let geometry = output_geometry(&base.image, base.source_orientation, recipe)?;
        let local = LocalWork::prepare(&base, recipe, cancellation)?;
        let memory = memory_estimate(
            &base,
            size_of::<u8>(),
            geometry,
            geometry.output_dimensions(),
            false,
            local.bytes(),
        )?;
        let adjustments_started = Instant::now();
        apply_adjustments_with_local(
            &mut base.image,
            recipe,
            local.stage.as_ref(),
            Rendition::Sdr,
            cancellation,
        )?;
        base.timings.adjustments = adjustments_started.elapsed();
        let output_started = Instant::now();
        let (image, output_gamut_diagnostics) = render_display_srgb8_cancellable_with_geometry(
            &base.image,
            geometry,
            options.output_policy,
            cancellation,
        )?;
        let histogram = Histogram::from_display_rgb8(&image);
        base.timings.output_conversion = output_started.elapsed();
        base.timings.total = total_started.elapsed();
        Ok(RenderResult {
            image,
            histogram,
            timings: base.timings,
            highlight_diagnostics: base.highlight_diagnostics,
            detail: base.detail,
            output_gamut_diagnostics,
            highlight_stats: base.highlight_stats(),
            optics_provenance: base.optics_provenance.clone(),
            memory,
        })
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
        self.prepare_preview_reconstruction_cancellable(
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
    ) -> Result<ExportRenderResult, PipelineError> {
        let total_started = Instant::now();
        let mut base = prepare_base(self, frame, recipe, options)?;
        let mut geometry = output_geometry(&base.image, base.source_orientation, recipe)?;
        let (output_width, output_height) = geometry.output_dimensions();
        let target = size.resolve(output_width, output_height);
        let local = LocalWork::prepare(&base, recipe, &CancellationToken::new())?;
        let memory = memory_estimate(
            &base,
            bit_depth.bytes_per_sample(),
            geometry,
            target,
            sharpening.is_some(),
            local.bytes(),
        )?;
        let adjustments_started = Instant::now();
        apply_adjustments_with_local(
            &mut base.image,
            recipe,
            local.stage.as_ref(),
            Rendition::Sdr,
            &CancellationToken::new(),
        )?;
        base.timings.adjustments = adjustments_started.elapsed();
        // The local detail copies are blended in; don't hold them through encoding.
        drop(local);
        base.local_detail = Vec::new();
        let output_started = Instant::now();
        // Resize in linear light on the cropped, oriented image; the
        // result is already in output orientation, so encoding uses an
        // identity geometry. An unchanged size keeps the fused path.
        let resized = if target == (output_width, output_height) {
            None
        } else {
            let resized =
                crop_and_resize(&base.image, geometry, target, &CancellationToken::new())?;
            geometry = OutputGeometry::new(target.0, target.1, Orientation::Normal, None)?;
            Some(resized)
        };
        let source = resized.as_ref().unwrap_or(&base.image);
        let (image, output_gamut_diagnostics) = if let Some(sharpening) = sharpening {
            // Needs the float-encoded image between encode and quantize.
            render_sharpened_export(
                source,
                geometry,
                options.output_policy,
                dithering,
                bit_depth,
                sharpening.params(),
                &CancellationToken::new(),
            )?
        } else {
            match bit_depth {
                OutputBitDepth::Eight => {
                    let (image, diagnostics) =
                        render_display_srgb8_dithered_with_geometry_and_diagnostics(
                            source,
                            geometry,
                            options.output_policy,
                            dithering,
                        )?;
                    (ExportImage::Rgb8(image), diagnostics)
                }
                OutputBitDepth::Sixteen => {
                    let (image, diagnostics) = render_display_srgb16_with_geometry_and_diagnostics(
                        source,
                        geometry,
                        options.output_policy,
                        dithering,
                    )?;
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
            highlight_stats: base.highlight_stats(),
            optics_provenance: base.optics_provenance,
            memory,
        })
    }
}

fn render_base(
    mut base: DemosaicedBase,
    recipe: &EditRecipe,
    options: RenderOptions,
) -> Result<RenderResult, PipelineError> {
    validate_base_recipe(&base, recipe)?;
    let output_policy = options.output_policy;
    let geometry = output_geometry(&base.image, base.source_orientation, recipe)?;
    let local = LocalWork::prepare(&base, recipe, &CancellationToken::new())?;
    let memory = memory_estimate(
        &base,
        size_of::<u8>(),
        geometry,
        geometry.output_dimensions(),
        false,
        local.bytes(),
    )?;

    let adjustments_started = Instant::now();
    apply_adjustments_with_local(
        &mut base.image,
        recipe,
        local.stage.as_ref(),
        Rendition::Sdr,
        &CancellationToken::new(),
    )?;
    base.timings.adjustments = adjustments_started.elapsed();

    let output_started = Instant::now();
    let (image, output_gamut_diagnostics) =
        render_display_srgb8_dithered_with_geometry_and_diagnostics(
            &base.image,
            geometry,
            output_policy,
            DitherMode::None,
        )?;
    base.timings.output_conversion = output_started.elapsed();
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
        + base.timings.adjustments
        + base.timings.output_conversion;

    Ok(RenderResult {
        histogram: Histogram::from_display_rgb8(&image),
        image,
        timings: base.timings,
        highlight_diagnostics: base.highlight_diagnostics,
        detail: base.detail,
        output_gamut_diagnostics,
        highlight_stats: base.highlight_stats(),
        optics_provenance: base.optics_provenance.clone(),
        memory,
    })
}

pub(super) fn output_geometry(
    image: &LinearRgbImage<f32>,
    source_orientation: Orientation,
    recipe: &EditRecipe,
) -> Result<OutputGeometry, PipelineError> {
    let developed = (image.width(), image.height());
    OutputGeometry::adjusted(developed, source_orientation, &recipe.geometry)
}
