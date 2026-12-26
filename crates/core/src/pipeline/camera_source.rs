//! Typed full-resolution camera-native preparation, capture, and CPU completion.

use super::detail::{DetailContext, MeasuredNoise, NoiseSlot};
use super::memory::{DevelopmentBuffers, SpatialWork, validate_preview_working_set};
use super::neural_frame::NeuralFrame;
use super::prepare::{
    DemosaicedBase, ReconstructedPreview, highlight_adjustments_match,
    prepare_demosaiced_preview_owned, validate_optics_crop,
};
use super::render::CpuPipeline;
use super::sensor::SensorDevelopmentDescription;
use super::timings::StageTimings;
use super::types::{
    CameraSourceIdentity, PreviewOptions, RenderOptions, SpatialCompletionDescription,
    SpatialOptics,
};
use crate::base_render::{dimension_overflow, validate_working_set, working_set_left};
use crate::color::{camera_profile_key, resolve_camera_color};
use crate::cpu::preview_dimensions;
use crate::demosaic::Demosaiced;
use crate::highlight::HighlightDiagnostics;
use crate::resample::{resize_area_borrowed_cancellable, resize_area_with_plan_cancellable};
use crate::{CancellationToken, DetailContract, DetailProvenance, PipelineError};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_detail::NoiseProfiles;
use rohditor_edit::{EditRecipe, HighlightMethod};
use rohditor_image::{CameraCalibration, LinearRgbImage, WhiteBalanceGains};
use rohditor_optics::OpticsService;
use rohditor_raw::{RawFileInfo, RawFrame};
use std::mem::size_of;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Immutable unsharpened camera RGB. No WB, optics, or reduction has run.
#[derive(Debug, Clone)]
pub struct DemosaicedCameraSource {
    identity: CameraSourceIdentity,
    /// For the neural demosaic, at the recipe's denoise strength.
    image: Arc<LinearRgbImage<f32>>,
    /// The noise of `image`. Clones share it, so a changed detail setting does not measure it again.
    noise: Arc<NoiseSlot>,
    /// The size optics is planned for: that of the RAW crop, which `image` has too unless it
    /// was [reduced](Self::reduced).
    optics_dimensions: (usize, usize),
    /// The neural demosaic's full-strength frame and grain, so a new strength
    /// does not run the network again. Only interactive sources keep it.
    neural: Option<NeuralFrame>,
    info: RawFileInfo,
    recipe: EditRecipe,
    options: PreviewOptions,
    calibration: CameraCalibration,
    highlight_diagnostics: HighlightDiagnostics,
    decoded_raw_bytes: usize,
    normalized_mosaic_bytes: usize,
    highlight_scratch_bytes: usize,
    timings: StageTimings,
    gains: WhiteBalanceGains,
    /// As-shot balance; fixed by the calibration, so noise reduction never
    /// depends on white-balance edits.
    demosaic_balance: WhiteBalanceGains,
}

/// Capture-completed source; only this state can enter optics/reduction.
#[derive(Debug, Clone)]
pub struct CapturedCameraSource {
    source: DemosaicedCameraSource,
    stage: super::detail::DetailStage,
}

impl DemosaicedCameraSource {
    pub fn buffer_bytes(&self) -> usize {
        std::mem::size_of_val(self.image.data())
            + self
                .neural
                .as_ref()
                .map_or(0, |neural| neural.extra_bytes(&self.image))
    }

    /// Reuse demosaic only if every reconstruction dependency still matches.
    /// A neural source is recomposed at the recipe's denoise strength.
    pub fn with_recipe(
        mut self,
        recipe: &EditRecipe,
        options: PreviewOptions,
    ) -> Result<Self, PipelineError> {
        recipe.validate()?;
        validate_optics_crop(options.render.raw_crop_policy, recipe)?;
        if self.options.render.raw_crop_policy != options.render.raw_crop_policy
            || self.options.render.demosaic != options.render.demosaic
            || !highlight_adjustments_match(self.recipe.raw.highlights, recipe.raw.highlights)
            || (recipe.raw.highlights.method == HighlightMethod::Clip
                && (self.recipe.color.white_balance != recipe.color.white_balance
                    || self.recipe.color.camera_profile != recipe.color.camera_profile))
        {
            return Err(PipelineError::InvalidRecipe {
                field: "raw.highlights",
                reason: "camera source reconstruction dependencies changed".into(),
            });
        }
        self.gains = resolve_camera_color(
            &self.calibration,
            &recipe.color.camera_profile,
            recipe.color.white_balance,
        )?
        .white_balance_gains;
        if let Some(neural) = &mut self.neural
            && let Some(image) = neural.recompose(recipe.noise_reduction.neural)?
        {
            self.image = image;
            self.noise = Arc::default();
        }
        self.recipe = recipe.clone();
        self.options = options;
        self.timings = StageTimings::default();
        Ok(self)
    }
    pub fn image(&self) -> &LinearRgbImage<f32> {
        &self.image
    }
    /// The recipe this source was prepared for.
    pub fn recipe(&self) -> &EditRecipe {
        &self.recipe
    }
    pub fn decoded_raw_bytes(&self) -> usize {
        self.decoded_raw_bytes
    }
    /// The neural denoise strength of `image`; `None` without the neural demosaic.
    fn neural_denoise(&self) -> Option<f32> {
        (self.options.render.demosaic == DemosaicAlgorithm::Neural)
            .then_some(self.recipe.noise_reduction.neural)
    }
    pub fn detail_contract(&self) -> Result<DetailContract, PipelineError> {
        DetailContract::new(&self.recipe, self.demosaic_balance, self.gains)
    }

    /// This source shrunk to its preview size, so that optics corrects the small frame. Much
    /// cheaper than the usual order, for a render too small to show the difference.
    pub(super) fn reduced(self, cancellation: &CancellationToken) -> Result<Self, PipelineError> {
        let (width, height) = (self.image.width(), self.image.height());
        let (target_width, target_height) =
            preview_dimensions(width, height, self.options.max_long_edge)?;
        if (target_width, target_height) == (width, height) {
            return Ok(self);
        }
        let plan = crate::AreaReductionPlan::new(width, height, target_width, target_height)?;
        let image = resize_area_borrowed_cancellable(&self.image, &plan, cancellation)?;
        Ok(Self {
            identity: CameraSourceIdentity::default(),
            image: Arc::new(image),
            noise: Arc::default(),
            neural: None,
            ..self
        })
    }

    /// The noise the detail stage works with, `None` if the image is too small to profile. It
    /// depends on the demosaiced image alone, so sources that differ in their detail settings
    /// share it: only the first call for an image measures it.
    pub fn noise_profiles(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<Option<NoiseProfiles>, PipelineError> {
        let balance = self.demosaic_balance;
        let balance = [balance.red, balance.green, balance.blue];
        self.noise
            .get_or_measure(&self.image, balance, cancellation)
            .map(MeasuredNoise::profiles)
    }

    /// Where the noise of this source is kept, for [`Self::with_noise`].
    pub(super) fn noise_slot(&self) -> Arc<NoiseSlot> {
        Arc::clone(&self.noise)
    }

    /// This source with the noise measured on another one of the same RAW and reconstruction,
    /// whose image is identical.
    pub(super) fn with_noise(mut self, noise: Arc<NoiseSlot>) -> Self {
        self.noise = noise;
        self
    }

    pub fn capture_cpu(
        self,
        cancellation: &CancellationToken,
    ) -> Result<CapturedCameraSource, PipelineError> {
        self.capture_cpu_beside(0, cancellation)
    }

    /// [`Self::capture_cpu`] while `held_bytes` of other buffers are alive, besides the RAW and
    /// an image this source shares.
    pub(super) fn capture_cpu_beside(
        mut self,
        held_bytes: usize,
        cancellation: &CancellationToken,
    ) -> Result<CapturedCameraSource, PipelineError> {
        let stage = if crate::detail_is_active(&self.recipe) {
            let (width, height) = (self.image.width(), self.image.height());
            let live = self
                .decoded_raw_bytes
                .checked_add(
                    self.buffer_bytes()
                        * if Arc::strong_count(&self.image) > 1 {
                            2
                        } else {
                            1
                        },
                )
                .and_then(|n| n.checked_add(held_bytes))
                .ok_or_else(|| dimension_overflow(width, height))?;
            // The stage overwrites the image, so the result gets a slot of its own.
            let noise = std::mem::take(&mut self.noise);
            let context = DetailContext {
                available: working_set_left(live),
                noise: Some(&noise),
            };
            let scratch = context.scratch_bytes(&self.recipe, width, height)?;
            validate_working_set(live.saturating_add(scratch))?;
            super::detail::apply(
                Arc::make_mut(&mut self.image),
                &self.recipe,
                self.demosaic_balance,
                self.gains,
                context,
                cancellation,
            )?
        } else {
            cancellation.checkpoint()?;
            super::detail::DetailStage::skipped()
        };
        Ok(CapturedCameraSource {
            source: self,
            stage,
        })
    }

    /// Accept a privately assembled executor result for this exact source and
    /// contract. The caller must execute the contract before transferring it.
    pub fn with_capture_result(
        mut self,
        image: LinearRgbImage<f32>,
        provenance: Option<DetailProvenance>,
        elapsed: Duration,
        scratch_bytes: usize,
        cancellation: &CancellationToken,
    ) -> Result<CapturedCameraSource, PipelineError> {
        cancellation.checkpoint()?;
        if provenance != DetailProvenance::for_recipe(&self.recipe)
            || image.width() != self.image.width()
            || image.height() != self.image.height()
            || image.row_stride() != self.image.row_stride()
            || image.space() != rohditor_image::LinearRgbSpace::CameraNative
        {
            return Err(PipelineError::InvalidRecipe {
                field: "detail",
                reason: "capture result does not match its camera source".into(),
            });
        }
        self.image = Arc::new(image);
        self.noise = Arc::default();
        Ok(CapturedCameraSource {
            source: self,
            // An executor outside the CPU reports its detail stage as one time.
            stage: super::detail::DetailStage {
                provenance,
                scratch_bytes,
                false_color: Duration::ZERO,
                chroma_noise_reduction: Duration::ZERO,
                luminance_noise_reduction: Duration::ZERO,
                capture_sharpening: elapsed,
            },
        })
    }
}

impl CapturedCameraSource {
    pub fn buffer_bytes(&self) -> usize {
        self.source.buffer_bytes()
    }

    #[cfg(test)]
    pub(super) fn detail_scratch_bytes(&self) -> usize {
        self.stage.scratch_bytes
    }

    /// Bytes `source`, which this was captured from, holds next to it. Zero while both share one
    /// image: completing this capture counts that itself.
    pub(super) fn bytes_held_by(&self, source: &DemosaicedCameraSource) -> usize {
        if Arc::ptr_eq(&self.source.image, &source.image) {
            0
        } else {
            source.buffer_bytes()
        }
    }

    pub fn with_recipe(
        mut self,
        recipe: &EditRecipe,
        options: PreviewOptions,
    ) -> Result<Self, PipelineError> {
        let previous = self.source.detail_contract()?;
        self.source = self.source.with_recipe(recipe, options)?;
        let next = self.source.detail_contract()?;
        if self.stage.provenance != DetailProvenance::for_recipe(recipe)
            || previous.ceilings() != next.ceilings()
        {
            return Err(PipelineError::InvalidRecipe {
                field: "detail",
                reason: "detail settings or ceilings changed".into(),
            });
        }
        self.stage.false_color = Duration::ZERO;
        self.stage.chroma_noise_reduction = Duration::ZERO;
        self.stage.luminance_noise_reduction = Duration::ZERO;
        self.stage.capture_sharpening = Duration::ZERO;
        Ok(self)
    }
}

impl CpuPipeline {
    /// Resolve the immutable sensor-development contract without allocating
    /// normalized mosaic or camera RGB storage. CPU preparation consumes this
    /// contract today; GPU sensor execution will use the same boundary.
    pub fn describe_sensor_development(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: RenderOptions,
    ) -> Result<SensorDevelopmentDescription, PipelineError> {
        SensorDevelopmentDescription::from_frame(frame, recipe, options)
    }

    pub fn prepare_camera_source(
        &self,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        cancellation: &CancellationToken,
    ) -> Result<DemosaicedCameraSource, PipelineError> {
        prepare_camera_source(self, frame, recipe, options, true, cancellation)
    }

    pub fn complete_camera_source(
        &self,
        captured: CapturedCameraSource,
        cancellation: &CancellationToken,
    ) -> Result<ReconstructedPreview, PipelineError> {
        complete_camera_source(
            self.optics_service().map(AsRef::as_ref),
            captured,
            0,
            cancellation,
        )
    }

    /// Resolve the immutable spatial contract without allocating output pixel
    /// storage. CPU and GPU completion consume this same description.
    pub fn describe_spatial_completion(
        &self,
        source: &DemosaicedCameraSource,
        cancellation: &CancellationToken,
    ) -> Result<SpatialCompletionDescription, PipelineError> {
        describe_spatial_completion(
            self.optics_service().map(AsRef::as_ref),
            source,
            cancellation,
        )
    }
}

fn describe_spatial_completion(
    optics: Option<&OpticsService>,
    source: &DemosaicedCameraSource,
    cancellation: &CancellationToken,
) -> Result<SpatialCompletionDescription, PipelineError> {
    cancellation.checkpoint()?;
    let source_dimensions = (source.image.width(), source.image.height());
    let target_dimensions = preview_dimensions(
        source_dimensions.0,
        source_dimensions.1,
        source.options.max_long_edge,
    )?;
    let mut execution = crate::optics::resolve_execution(
        optics,
        &source.info,
        &source.recipe.optics,
        source.optics_dimensions.0,
        source.optics_dimensions.1,
    )?;
    if source.optics_dimensions != source_dimensions
        && let Some(full) = &execution
    {
        let (width, height) = source_dimensions;
        execution = Some(crate::optics::reduce_execution(full, width, height)?);
    }
    let area_reduction = crate::AreaReductionPlan::new(
        source_dimensions.0,
        source_dimensions.1,
        target_dimensions.0,
        target_dimensions.1,
    )?;
    cancellation.checkpoint()?;
    Ok(SpatialCompletionDescription {
        source_identity: source.identity.clone(),
        source_dimensions,
        target_dimensions,
        optics: execution.map_or(SpatialOptics::Off, |execution| {
            SpatialOptics::Enabled(Box::new(execution))
        }),
        area_reduction,
        calibration: source.calibration.clone(),
        source_orientation: source.info.orientation,
        profile_selection: source.recipe.color.camera_profile.clone(),
        camera_profile: camera_profile_key(&source.recipe.color.camera_profile),
        highlight_adjustments: source.recipe.raw.highlights,
        highlight_white_balance: source.recipe.color.white_balance,
        highlight_diagnostics: source.highlight_diagnostics,
        detail: DetailProvenance::for_recipe(&source.recipe),
        neural_denoise: source.neural_denoise(),
        defringe: crate::DefringeProvenance::for_recipe(&source.recipe),
        defringe_baked: false,
        preparation_timings: source.timings,
        decoded_raw_bytes: source.decoded_raw_bytes,
        normalized_mosaic_bytes: source.normalized_mosaic_bytes,
        highlight_scratch_bytes: source.highlight_scratch_bytes,
    })
}

/// With `keep_grain`, a neural source keeps what it needs to change its
/// denoise strength later (see [`NeuralFrame`]); otherwise it is composed at
/// the recipe's strength once.
pub(super) fn prepare_camera_source(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: PreviewOptions,
    keep_grain: bool,
    cancellation: &CancellationToken,
) -> Result<DemosaicedCameraSource, PipelineError> {
    let total_started = Instant::now();
    cancellation.checkpoint()?;
    validate_preview_working_set(
        frame,
        options.max_long_edge,
        recipe.raw.highlights.method,
        crate::optics::optics_enabled(&recipe.optics),
    )?;

    let metadata_started = Instant::now();
    let metadata_span = tracing::info_span!(
        "cpu.metadata",
        width = frame.info.width,
        height = frame.info.height,
        purpose = "preview reconstruction"
    );
    let metadata_guard = metadata_span.enter();
    let sensor = SensorDevelopmentDescription::from_frame(frame, recipe, options.render)?;
    validate_optics_crop(options.render.raw_crop_policy, recipe)?;
    let calibration = sensor.calibration().clone();
    let gains = sensor.white_balance_gains();
    let metadata = metadata_started.elapsed();
    drop(metadata_guard);

    let decoded_raw_bytes = frame
        .mosaic
        .len()
        .checked_mul(size_of::<u16>())
        .ok_or_else(|| dimension_overflow(frame.info.width, frame.info.height))?;
    let strength = recipe.noise_reduction.neural;
    let developed = super::sensor_rgb::develop(
        pipeline,
        frame,
        recipe,
        &sensor,
        keep_grain || strength < 1.0,
        cancellation,
    )?;
    let normalization = developed.normalization;
    let normalized_mosaic_bytes = developed.normalized_bytes;
    let highlight_processing = developed.highlight_processing;
    let highlight_diagnostics = developed.highlight_diagnostics;
    let highlight_scratch_bytes = developed.highlight_scratch_bytes;
    let demosaiced = developed.demosaiced;
    let (image, neural) = match demosaiced.grain {
        Some(grain) if keep_grain => {
            let (neural, image) = NeuralFrame::new(demosaiced.image, grain, strength)?;
            (image, Some(neural))
        }
        grain => {
            let demosaiced = Demosaiced {
                image: demosaiced.image,
                grain,
            };
            (Arc::new(demosaiced.at_strength(strength)?), None)
        }
    };
    let demosaic = developed.demosaic;

    Ok(DemosaicedCameraSource {
        identity: CameraSourceIdentity::default(),
        optics_dimensions: (image.width(), image.height()),
        image,
        noise: Arc::default(),
        neural,
        info: frame.info.clone(),
        recipe: recipe.clone(),
        options,
        calibration,
        highlight_diagnostics,
        decoded_raw_bytes,
        normalized_mosaic_bytes,
        highlight_scratch_bytes,
        gains,
        demosaic_balance: sensor.demosaic_balance(),
        timings: StageTimings {
            metadata,
            normalization,
            highlight_processing,
            highlight_clipping: highlight_processing,
            demosaic,
            total: total_started.elapsed(),
            ..StageTimings::default()
        },
    })
}

pub(super) fn prepare_full_capture_base(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: RenderOptions,
    cancellation: &CancellationToken,
) -> Result<DemosaicedBase, PipelineError> {
    let source = prepare_reconstructed_preview(
        pipeline,
        frame,
        recipe,
        PreviewOptions {
            render: options,
            max_long_edge: frame.info.width.max(frame.info.height),
        },
        cancellation,
    )?;
    let preparation = source.timings;
    let mut base = prepare_demosaiced_preview_owned(source, recipe, cancellation)?;
    let StageTimings {
        color_conversion: color,
        retouch,
        ..
    } = base.timings;
    base.timings = preparation;
    base.timings.color_conversion = color;
    base.timings.retouch = retouch;
    base.timings.total += color + retouch;
    Ok(base)
}

pub(super) fn prepare_reconstructed_preview(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: PreviewOptions,
    cancellation: &CancellationToken,
) -> Result<ReconstructedPreview, PipelineError> {
    super::detail::validate_working_set(frame, recipe)?;
    let source = prepare_camera_source(pipeline, frame, recipe, options, false, cancellation)?;
    complete_camera_source(
        pipeline.optics_service().map(AsRef::as_ref),
        source.capture_cpu(cancellation)?,
        0,
        cancellation,
    )
}

/// `held_bytes` are other live buffers, besides the RAW and an image `captured` shares.
pub(super) fn complete_camera_source(
    optics: Option<&OpticsService>,
    captured: CapturedCameraSource,
    held_bytes: usize,
    cancellation: &CancellationToken,
) -> Result<ReconstructedPreview, PipelineError> {
    cancellation.checkpoint()?;
    let total_started = Instant::now();
    let description = describe_spatial_completion(optics, &captured.source, cancellation)?;
    let CapturedCameraSource {
        source,
        stage: capture,
    } = captured;
    let DemosaicedCameraSource {
        image: full_linear,
        neural,
        info,
        recipe,
        options: _,
        calibration,
        highlight_diagnostics,
        decoded_raw_bytes,
        normalized_mosaic_bytes,
        highlight_scratch_bytes,
        timings,
        gains,
        demosaic_balance,
        ..
    } = source;
    // Its full-strength frame may share the image, which would force a copy below.
    drop(neural);
    // Validate before copy-on-write, optics, or reduction allocate. A retained
    // capture cache adds a buffer at the same lifetime.
    let image_bytes = std::mem::size_of_val(full_linear.data());
    let retained_bytes = if Arc::strong_count(&full_linear) > 1 {
        image_bytes
    } else {
        0
    };
    let overflow = || dimension_overflow(full_linear.width(), full_linear.height());
    let live = image_bytes
        .checked_add(retained_bytes)
        .and_then(|n| n.checked_add(decoded_raw_bytes))
        .and_then(|n| n.checked_add(held_bytes))
        .ok_or_else(overflow)?;
    let source_dimensions = (full_linear.width(), full_linear.height());
    // Optics is done when defringe runs, so both get what is left next to the same buffers.
    let available = working_set_left(live);
    let defringe_scratch_bytes = super::defringe::scratch_bytes(
        &recipe,
        source_dimensions.0,
        source_dimensions.1,
        available,
    )?;
    let spatial = SpatialWork::plan(
        source_dimensions,
        description.optics.execution().is_some(),
        description.target_dimensions != source_dimensions,
        defringe_scratch_bytes,
        available,
    )?;
    validate_working_set(live.saturating_add(spatial.bytes))?;
    let full_linear = match Arc::try_unwrap(full_linear) {
        Ok(image) => image,
        Err(image) => {
            let mut data = Vec::new();
            data.try_reserve_exact(image.data().len())
                .map_err(|_| PipelineError::Allocation {
                    elements: image.data().len(),
                })?;
            data.extend_from_slice(image.data());
            LinearRgbImage::new(
                image.width(),
                image.height(),
                image.row_stride(),
                image.space(),
                data,
            )?
        }
    };
    let recipe = &recipe;
    let (source_width, source_height) = source_dimensions;
    let StageTimings {
        metadata,
        normalization,
        highlight_processing,
        demosaic,
        total: prior_total,
        ..
    } = timings;
    let optics_started = Instant::now();
    let optics_result = crate::optics::apply_execution_cancellable(
        description.optics.execution(),
        full_linear,
        spatial.optics_by_channel,
        cancellation,
    )?;
    let mut optics = optics_result.image;
    let optics_provenance = optics_result.provenance;
    let optics_output_bytes = optics_result.output_bytes;
    let optics_scratch_bytes = optics_result.scratch_bytes;
    let optics_timing = optics_started.elapsed();
    let defringe_timing = super::defringe::apply(
        &mut optics,
        recipe,
        &calibration,
        demosaic_balance,
        gains,
        available,
        cancellation,
    )?;

    let (target_width, target_height) = description.target_dimensions;
    let unchanged_dimensions = source_width == target_width && source_height == target_height;
    let resample_intermediate_bytes = if unchanged_dimensions {
        0
    } else {
        target_width
            .checked_mul(source_height)
            .and_then(|pixels| pixels.checked_mul(3 * size_of::<f32>()))
            .ok_or_else(|| dimension_overflow(target_width, source_height))?
    };
    let reduced_linear_bytes = target_width
        .checked_mul(target_height)
        .and_then(|pixels| pixels.checked_mul(3 * size_of::<f32>()))
        .ok_or_else(|| dimension_overflow(target_width, target_height))?;
    let full_linear_bytes = source_width
        .checked_mul(source_height)
        .and_then(|pixels| pixels.checked_mul(3 * size_of::<f32>()))
        .ok_or_else(|| dimension_overflow(source_width, source_height))?;
    let buffers = DevelopmentBuffers {
        decoded_raw: decoded_raw_bytes,
        normalized_mosaic: normalized_mosaic_bytes,
        highlight_scratch: highlight_scratch_bytes,
        linear: full_linear_bytes,
        optics_output: optics_output_bytes,
        optics_scratch: optics_scratch_bytes,
        detail_scratch: capture.scratch_bytes.max(defringe_scratch_bytes),
    };
    let mut preparation_peak_bytes = buffers.peak()?;
    if !unchanged_dimensions {
        preparation_peak_bytes = preparation_peak_bytes
            .max(buffers.reduction_peak(resample_intermediate_bytes, reduced_linear_bytes)?);
    }
    validate_working_set(preparation_peak_bytes)?;

    let resampling_started = Instant::now();
    let image =
        resize_area_with_plan_cancellable(optics, &description.area_reduction, cancellation)?;
    let resampling = resampling_started.elapsed();
    let timings = StageTimings {
        metadata,
        normalization,
        highlight_processing,
        highlight_clipping: highlight_processing,
        demosaic,
        false_color: capture.false_color,
        chroma_noise_reduction: capture.chroma_noise_reduction,
        luminance_noise_reduction: capture.luminance_noise_reduction,
        capture_sharpening: capture.capture_sharpening,
        optics: optics_timing,
        defringe: defringe_timing,
        resampling,
        total: prior_total
            + capture.false_color
            + capture.chroma_noise_reduction
            + capture.luminance_noise_reduction
            + capture.capture_sharpening
            + total_started.elapsed(),
        ..StageTimings::default()
    };

    Ok(ReconstructedPreview {
        image,
        calibration,
        source_orientation: info.orientation,
        profile_selection: recipe.color.camera_profile.clone(),
        camera_profile: camera_profile_key(&recipe.color.camera_profile),
        highlight_adjustments: recipe.raw.highlights,
        highlight_white_balance: recipe.color.white_balance,
        highlight_diagnostics,
        detail: capture.provenance,
        neural_denoise: description.neural_denoise,
        detail_scratch_bytes: capture.scratch_bytes,
        optics_provenance,
        optics_output_bytes,
        optics_scratch_bytes,
        timings,
        decoded_raw_bytes,
        normalized_mosaic_bytes,
        highlight_scratch_bytes,
        resample_intermediate_bytes,
        preparation_peak_bytes,
    })
}
