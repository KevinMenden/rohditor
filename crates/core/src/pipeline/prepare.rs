//! Preparation of the cached preview products: the reconstructed camera-native
//! preview, the demosaiced base, and the reusable adjustment workspace.

use super::local_detail;
use super::memory::{DevelopmentBuffers, LocalWorkHeld, validate_base_working_set};
use super::neural_frame::neural_denoise_matches;
use super::render::CpuPipeline;
use super::sensor::SensorDevelopmentDescription;
use super::timings::StageTimings;
use super::types::{PreviewOptions, RawCropPolicy, RenderOptions, SpatialCompletionDescription};
use crate::base_render::{
    LocalDetailImage, LocalWork, apply_retouch, dimension_overflow, images_bytes,
    local_detail_variants, matches_recipe, working_set_left,
};
use crate::color::{CameraProfileKey, camera_profile_key, resolve_camera_color};
use crate::cpu::{
    RefinedMaskCache, apply_camera_color_transform_cancellable, apply_white_balance_cancellable,
};
use crate::highlight::HighlightDiagnostics;
use crate::plugin_stage::PluginSet;
use crate::{CancellationToken, DetailProvenance, PipelineError};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{
    CameraProfileSelection, EditRecipe, HighlightAdjustments, HighlightMethod, RetouchAdjustments,
    WhiteBalance,
};
use rohditor_image::{
    CameraCalibration, LinearRgbImage, LinearRgbSpace, Orientation, WhiteBalanceGains,
};
use rohditor_optics::OpticsProvenance;
use rohditor_raw::RawFrame;
use std::mem::size_of;
use std::time::Instant;

/// Reduced, unbalanced camera-native RGB retained between preview base rebuilds.
///
/// The full crop has already been normalized, demosaiced, and antialiased down
/// to the fixed preview dimensions. White balance, camera color conversion, and
/// downstream edits have not been applied yet.
#[derive(Debug, Clone)]
pub struct ReconstructedPreview {
    pub(super) image: LinearRgbImage<f32>,
    pub(super) calibration: CameraCalibration,
    pub(super) source_orientation: Orientation,
    pub(super) profile_selection: CameraProfileSelection,
    pub(super) camera_profile: CameraProfileKey,
    pub(super) highlight_adjustments: HighlightAdjustments,
    pub(super) highlight_white_balance: WhiteBalance,
    pub(super) highlight_diagnostics: HighlightDiagnostics,
    pub(super) detail: Option<DetailProvenance>,
    /// Neural denoise strength of the pixels; `None` without the neural demosaic.
    pub(super) neural_denoise: Option<f32>,
    pub(super) detail_scratch_bytes: usize,
    pub(super) optics_provenance: Option<OpticsProvenance>,
    pub(super) optics_output_bytes: usize,
    pub(super) optics_scratch_bytes: usize,
    pub(super) timings: StageTimings,
    pub(super) decoded_raw_bytes: usize,
    pub(super) normalized_mosaic_bytes: usize,
    pub(super) highlight_scratch_bytes: usize,
    pub(super) resample_intermediate_bytes: usize,
    pub(super) preparation_peak_bytes: usize,
}

impl ReconstructedPreview {
    /// The reconstruction for the pixels another executor (the GPU) made from `description`.
    ///
    /// The executor's own memory is not in the byte counts: those only cover CPU buffers.
    ///
    /// # Errors
    /// [`PipelineError::InvalidRecipe`] when `image` is not camera-native or has another size
    /// than `description` asks for.
    pub fn from_completion(
        description: &SpatialCompletionDescription,
        image: LinearRgbImage<f32>,
        timings: StageTimings,
    ) -> Result<Self, PipelineError> {
        if (image.width(), image.height()) != description.target_dimensions
            || image.space() != LinearRgbSpace::CameraNative
        {
            return Err(PipelineError::InvalidRecipe {
                field: "preview",
                reason: "the completed pixels do not match their description".into(),
            });
        }
        let image_bytes = image.data().len().saturating_mul(size_of::<f32>());
        Ok(Self {
            calibration: description.calibration.clone(),
            source_orientation: description.source_orientation,
            profile_selection: description.profile_selection.clone(),
            camera_profile: description.camera_profile.clone(),
            highlight_adjustments: description.highlight_adjustments,
            highlight_white_balance: description.highlight_white_balance,
            highlight_diagnostics: description.highlight_diagnostics,
            detail: description.detail,
            neural_denoise: description.neural_denoise,
            detail_scratch_bytes: 0,
            optics_provenance: description.optics.provenance().cloned(),
            optics_output_bytes: 0,
            optics_scratch_bytes: 0,
            timings,
            decoded_raw_bytes: description.decoded_raw_bytes,
            normalized_mosaic_bytes: 0,
            highlight_scratch_bytes: 0,
            resample_intermediate_bytes: 0,
            preparation_peak_bytes: description.decoded_raw_bytes.saturating_add(image_bytes),
            image,
        })
    }

    /// Reduced unbalanced camera-native RGB samples.
    #[must_use]
    pub const fn image(&self) -> &LinearRgbImage<f32> {
        &self.image
    }

    /// Source EXIF orientation for the reconstructed camera-native image.
    #[must_use]
    pub const fn source_orientation(&self) -> Orientation {
        self.source_orientation
    }

    /// Camera calibration retained for shared CPU/GPU color resolution.
    #[must_use]
    pub const fn calibration(&self) -> &CameraCalibration {
        &self.calibration
    }

    /// Exact profile identity used while building the RAW-stage result.
    #[must_use]
    pub fn camera_profile_key(&self) -> &CameraProfileKey {
        &self.camera_profile
    }

    /// Profile selection used when this reconstruction was produced.
    #[must_use]
    pub const fn profile_selection(&self) -> &CameraProfileSelection {
        &self.profile_selection
    }

    /// Decoder as-shot multipliers used by As Shot and Manual white balance.
    #[must_use]
    pub const fn as_shot_white_balance(&self) -> [Option<f32>; 4] {
        self.calibration.as_shot_white_balance
    }

    /// Whether changing recipe white balance can reuse this camera-native
    /// reconstruction without rebuilding the RAW-stage highlight result.
    #[must_use]
    pub fn supports_dynamic_white_balance(&self) -> bool {
        self.highlight_adjustments.method != HighlightMethod::Clip
    }

    /// White balance used to derive Clip's pre-WB channel ceilings.
    #[must_use]
    pub const fn highlight_white_balance(&self) -> WhiteBalance {
        self.highlight_white_balance
    }

    /// RAW highlight operation that produced this retained camera-native
    /// source. This provenance is part of the source identity at the GPU
    /// boundary; it must not be inferred from the current downstream recipe.
    #[must_use]
    pub const fn highlight_adjustments(&self) -> HighlightAdjustments {
        self.highlight_adjustments
    }

    #[must_use]
    pub const fn detail(&self) -> Option<DetailProvenance> {
        self.detail
    }

    /// Neural denoise strength of the pixels; `None` without the neural demosaic.
    #[must_use]
    pub const fn neural_denoise(&self) -> Option<f32> {
        self.neural_denoise
    }

    pub const fn detail_scratch_bytes(&self) -> usize {
        self.detail_scratch_bytes
    }

    pub fn matches_capture_recipe(&self, recipe: &EditRecipe) -> bool {
        self.detail == DetailProvenance::for_recipe(recipe)
            && neural_denoise_matches(self.neural_denoise, recipe)
    }

    pub const fn highlight_diagnostics(&self) -> HighlightDiagnostics {
        self.highlight_diagnostics
    }

    /// Profile identity and database snapshot that produced this source, when enabled.
    #[must_use]
    pub fn optics_provenance(&self) -> Option<&OpticsProvenance> {
        self.optics_provenance.as_ref()
    }

    #[must_use]
    pub const fn highlight_stats(&self) -> crate::ClipStats {
        self.highlight_diagnostics.legacy_clip_stats()
    }

    pub fn matches_highlight_recipe(&self, recipe: &EditRecipe) -> bool {
        if !highlight_adjustments_match(self.highlight_adjustments, recipe.raw.highlights) {
            return false;
        }
        if self.supports_dynamic_white_balance() {
            return true;
        }
        if self.highlight_white_balance != recipe.color.white_balance {
            return false;
        }
        !matches!(
            recipe.color.white_balance,
            WhiteBalance::TemperatureTint { .. }
        ) || self.camera_profile == camera_profile_key(&recipe.color.camera_profile)
    }

    /// Resolve a recipe white balance against this reconstruction's camera
    /// calibration without changing the immutable camera-native pixels.
    pub fn white_balance_gains(
        &self,
        selection: WhiteBalance,
    ) -> Result<WhiteBalanceGains, PipelineError> {
        resolve_camera_color(&self.calibration, &self.profile_selection, selection)
            .map(|resolved| resolved.white_balance_gains)
    }

    #[must_use]
    pub const fn timings(&self) -> StageTimings {
        self.timings
    }

    #[must_use]
    pub const fn normalized_mosaic_bytes(&self) -> usize {
        self.normalized_mosaic_bytes
    }

    #[must_use]
    pub const fn resample_intermediate_bytes(&self) -> usize {
        self.resample_intermediate_bytes
    }

    #[must_use]
    pub const fn highlight_scratch_bytes(&self) -> usize {
        self.highlight_scratch_bytes
    }

    #[must_use]
    pub const fn optics_output_bytes(&self) -> usize {
        self.optics_output_bytes
    }

    #[must_use]
    pub const fn optics_scratch_bytes(&self) -> usize {
        self.optics_scratch_bytes
    }

    #[must_use]
    pub const fn preparation_peak_bytes(&self) -> usize {
        self.preparation_peak_bytes
    }

    /// Immutable sensor buffer retained by the caller during processing.
    #[must_use]
    pub const fn decoded_raw_bytes(&self) -> usize {
        self.decoded_raw_bytes
    }

    /// Bytes held by the reduced camera-RGB buffer itself.
    #[must_use]
    pub fn buffer_bytes(&self) -> usize {
        self.image.data().len().saturating_mul(size_of::<f32>())
    }
}

/// A linear Rec.2020 preview after normalization, white balance, demosaic, and
/// camera color conversion, but before base rendering and interactive adjustments.
///
/// This is the cache/upload boundary shared by the CPU reference path and the
/// Phase 5 GPU backend. Standard and Neutral consume this same scene-linear
/// base; rendering, downstream edits, orientation, and output conversion can
/// change without rebuilding it.
#[derive(Debug, Clone)]
pub struct DemosaicedBase {
    pub(super) image: LinearRgbImage<f32>,
    pub(super) source_orientation: Orientation,
    pub(super) white_balance: WhiteBalance,
    pub(super) camera_profile: CameraProfileKey,
    pub(super) highlight_adjustments: HighlightAdjustments,
    pub(super) highlight_white_balance: WhiteBalance,
    pub(super) highlight_diagnostics: HighlightDiagnostics,
    pub(super) detail: Option<DetailProvenance>,
    /// Neural denoise strength of the pixels; `None` without the neural demosaic.
    pub(super) neural_denoise: Option<f32>,
    pub(super) detail_scratch_bytes: usize,
    /// One developed copy per distinct local detail setting; see [`LocalDetailImage`].
    pub(super) local_detail: Vec<LocalDetailImage>,
    /// Edge-refined mask planes of this image, kept between renders; see `cpu::refined_masks`.
    pub(super) refined_masks: RefinedMaskCache,
    /// The retouch spots already applied to `image` (see `retouch`).
    pub(super) retouch: RetouchAdjustments,
    pub(super) optics_provenance: Option<OpticsProvenance>,
    pub(super) optics_output_bytes: usize,
    pub(super) optics_scratch_bytes: usize,
    pub(super) timings: StageTimings,
    pub(super) decoded_raw_bytes: usize,
    pub(super) normalized_mosaic_bytes: usize,
    pub(super) highlight_scratch_bytes: usize,
    pub(super) resample_intermediate_bytes: usize,
    pub(super) preparation_peak_bytes: usize,
}

impl DemosaicedBase {
    /// Scene-linear Rec.2020/D65 samples suitable for upload to a processor.
    #[must_use]
    pub const fn image(&self) -> &LinearRgbImage<f32> {
        &self.image
    }

    #[must_use]
    pub const fn source_orientation(&self) -> Orientation {
        self.source_orientation
    }

    #[must_use]
    pub const fn white_balance(&self) -> WhiteBalance {
        self.white_balance
    }

    #[must_use]
    pub fn camera_profile_key(&self) -> &CameraProfileKey {
        &self.camera_profile
    }

    #[must_use]
    pub const fn highlight_stats(&self) -> crate::ClipStats {
        self.highlight_diagnostics.legacy_clip_stats()
    }

    #[must_use]
    pub const fn detail(&self) -> Option<DetailProvenance> {
        self.detail
    }

    /// Neural denoise strength of the pixels; `None` without the neural demosaic.
    #[must_use]
    pub const fn neural_denoise(&self) -> Option<f32> {
        self.neural_denoise
    }

    pub const fn detail_scratch_bytes(&self) -> usize {
        self.detail_scratch_bytes
    }

    pub fn matches_capture_recipe(&self, recipe: &EditRecipe) -> bool {
        self.detail == DetailProvenance::for_recipe(recipe)
            && neural_denoise_matches(self.neural_denoise, recipe)
    }

    pub const fn highlight_diagnostics(&self) -> HighlightDiagnostics {
        self.highlight_diagnostics
    }

    /// The retouch spots already applied to the image.
    #[must_use]
    pub const fn retouch(&self) -> &RetouchAdjustments {
        &self.retouch
    }

    /// Profile identity and database snapshot that produced this base, when enabled.
    #[must_use]
    pub fn optics_provenance(&self) -> Option<&OpticsProvenance> {
        self.optics_provenance.as_ref()
    }

    /// RAW highlight operation that produced this linear preview base.
    #[must_use]
    pub const fn highlight_adjustments(&self) -> HighlightAdjustments {
        self.highlight_adjustments
    }

    #[must_use]
    pub const fn timings(&self) -> StageTimings {
        self.timings
    }

    #[must_use]
    pub const fn normalized_mosaic_bytes(&self) -> usize {
        self.normalized_mosaic_bytes
    }

    #[must_use]
    pub const fn resample_intermediate_bytes(&self) -> usize {
        self.resample_intermediate_bytes
    }

    #[must_use]
    pub const fn highlight_scratch_bytes(&self) -> usize {
        self.highlight_scratch_bytes
    }

    #[must_use]
    pub const fn optics_output_bytes(&self) -> usize {
        self.optics_output_bytes
    }

    #[must_use]
    pub const fn optics_scratch_bytes(&self) -> usize {
        self.optics_scratch_bytes
    }

    #[must_use]
    pub const fn preparation_peak_bytes(&self) -> usize {
        self.preparation_peak_bytes
    }

    /// Bytes held by the scene-linear RGB image buffer, its local detail copies and its refined
    /// mask planes.
    #[must_use]
    pub fn buffer_bytes(&self) -> usize {
        self.image
            .data()
            .len()
            .saturating_mul(size_of::<f32>())
            .saturating_add(images_bytes(&self.local_detail))
            .saturating_add(self.refined_masks.bytes())
    }

    /// The mask layers and scratch of one render of this base.
    pub(super) fn local_work(
        &self,
        recipe: &EditRecipe,
        plugins: &PluginSet,
        cancellation: &CancellationToken,
    ) -> Result<LocalWork, PipelineError> {
        LocalWork::prepare(
            &self.image,
            &self.local_detail,
            &self.refined_masks,
            recipe,
            plugins,
            cancellation,
        )
    }

    /// Frees `local` and what this base keeps for mask layers (developed copies and refined mask
    /// planes) once the adjustments ran, so an export does not hold them through its output
    /// ([`LocalWorkHeld::UntilAdjusted`](super::memory::LocalWorkHeld)).
    pub(super) fn release_local_work(&mut self, local: LocalWork) {
        drop(local);
        self.local_detail = Vec::new();
        self.refined_masks = RefinedMaskCache::default();
    }

    /// This base with the developed copies its recipe's mask layers blend in.
    #[must_use]
    pub fn with_local_detail(mut self, images: Vec<LocalDetailImage>) -> Self {
        self.local_detail = images;
        self
    }
}

/// Reusable scene-linear working buffer for cached CPU preview adjustments.
///
/// Each edit still copies the immutable base pixels into this buffer, but it no
/// longer allocates another full `f32` RGB image for every slider revision.
#[derive(Debug, Default)]
pub struct CpuPreviewWorkspace {
    image: Option<LinearRgbImage<f32>>,
}

impl CpuPreviewWorkspace {
    /// Whether the current allocation can be overwritten for this base.
    #[must_use]
    pub fn can_reuse(&self, base: &DemosaicedBase) -> bool {
        self.image.as_ref().is_some_and(|image| {
            image.width() == base.image.width()
                && image.height() == base.image.height()
                && image.row_stride() == base.image.row_stride()
                && image.data().len() == base.image.data().len()
        })
    }

    /// Bytes held by the reusable scene-linear allocation.
    #[must_use]
    pub fn buffer_bytes(&self) -> usize {
        self.image.as_ref().map_or(0, |image| {
            image.data().len().saturating_mul(size_of::<f32>())
        })
    }

    pub(super) fn reset_from(&mut self, base: &DemosaicedBase) -> &mut LinearRgbImage<f32> {
        if self.can_reuse(base) {
            if let Some(image) = self.image.as_mut() {
                image.data_mut().copy_from_slice(base.image.data());
                image.set_space(base.image.space());
            }
        } else {
            self.image = Some(base.image.clone());
        }
        self.sized_like(base)
    }

    /// The working buffer with the size of `base` and whatever pixels it holds, for a render that
    /// overwrites them all.
    pub(super) fn sized_like(&mut self, base: &DemosaicedBase) -> &mut LinearRgbImage<f32> {
        if !self.can_reuse(base) {
            self.image = Some(base.image.clone());
        }
        match self.image.as_mut() {
            Some(image) => image,
            None => unreachable!("the workspace has an image of this size now"),
        }
    }
}

pub(super) fn prepare_demosaiced_preview(
    reconstructed: &ReconstructedPreview,
    recipe: &EditRecipe,
    cancellation: &CancellationToken,
) -> Result<DemosaicedBase, PipelineError> {
    cancellation.checkpoint()?;
    prepare_demosaiced_preview_owned(reconstructed.clone(), recipe, cancellation)
}

pub(super) fn prepare_demosaiced_preview_owned(
    reconstructed: ReconstructedPreview,
    recipe: &EditRecipe,
    cancellation: &CancellationToken,
) -> Result<DemosaicedBase, PipelineError> {
    let total_started = Instant::now();
    cancellation.checkpoint()?;
    let metadata_started = Instant::now();
    let metadata_span = tracing::info_span!(
        "cpu.metadata",
        width = reconstructed.image.width(),
        height = reconstructed.image.height(),
        purpose = "preview white balance"
    );
    let metadata_guard = metadata_span.enter();
    recipe.validate()?;
    if !reconstructed.matches_capture_recipe(recipe) {
        return Err(PipelineError::InvalidRecipe {
            field: "detail",
            reason: "detail settings do not match the prepared source".to_owned(),
        });
    }
    if !reconstructed.matches_highlight_recipe(recipe) {
        return Err(PipelineError::InvalidRecipe {
            field: "raw.highlights",
            reason: "the recipe does not match the RAW highlight result used to build the reconstruction"
                .to_owned(),
        });
    }
    if !crate::optics::matches_recipe(reconstructed.optics_provenance(), &recipe.optics) {
        return Err(PipelineError::InvalidRecipe {
            field: "optics",
            reason: "the recipe does not match the optics result used to build the reconstruction"
                .to_owned(),
        });
    }
    let resolved = resolve_camera_color(
        &reconstructed.calibration,
        &recipe.color.camera_profile,
        recipe.color.white_balance,
    )?;
    let metadata = metadata_started.elapsed();
    drop(metadata_guard);

    let color_started = Instant::now();
    let mut image = reconstructed.image;
    apply_white_balance_cancellable(&mut image, resolved.white_balance_gains, cancellation)?;
    apply_camera_color_transform_cancellable(
        &mut image,
        &resolved.camera_color_transform(),
        cancellation,
    )?;
    let color_conversion = color_started.elapsed();
    let retouch = apply_retouch(
        &mut image,
        recipe,
        reconstructed.decoded_raw_bytes,
        cancellation,
    )?;
    let timings = StageTimings {
        metadata,
        optics: reconstructed.timings.optics,
        color_conversion,
        retouch,
        total: total_started.elapsed(),
        ..StageTimings::default()
    };

    Ok(DemosaicedBase {
        image,
        source_orientation: reconstructed.source_orientation,
        white_balance: recipe.color.white_balance,
        camera_profile: camera_profile_key(&recipe.color.camera_profile),
        highlight_adjustments: reconstructed.highlight_adjustments,
        highlight_white_balance: reconstructed.highlight_white_balance,
        highlight_diagnostics: reconstructed.highlight_diagnostics,
        detail: reconstructed.detail,
        neural_denoise: reconstructed.neural_denoise,
        detail_scratch_bytes: reconstructed.detail_scratch_bytes,
        local_detail: Vec::new(),
        refined_masks: RefinedMaskCache::default(),
        retouch: recipe.retouch.clone(),
        optics_provenance: reconstructed.optics_provenance.clone(),
        optics_output_bytes: reconstructed.optics_output_bytes,
        optics_scratch_bytes: reconstructed.optics_scratch_bytes,
        timings,
        decoded_raw_bytes: reconstructed.decoded_raw_bytes,
        normalized_mosaic_bytes: reconstructed.normalized_mosaic_bytes,
        highlight_scratch_bytes: reconstructed.highlight_scratch_bytes,
        resample_intermediate_bytes: reconstructed.resample_intermediate_bytes,
        preparation_peak_bytes: reconstructed.preparation_peak_bytes,
    })
}

/// Develop `frame` to the full-resolution base that renders and exports start from. `local_work`
/// is how long the render of it holds the work of the mask layers.
pub(super) fn prepare_base(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: RenderOptions,
    local_work: LocalWorkHeld,
    cancellation: &CancellationToken,
) -> Result<DemosaicedBase, PipelineError> {
    let variants = local_detail_variants(recipe);
    if !variants.is_empty() {
        return local_detail::prepare_base(
            pipeline,
            frame,
            recipe,
            PreviewOptions {
                render: options,
                max_long_edge: frame.info.width.max(frame.info.height),
            },
            &variants,
            local_work,
            cancellation,
        );
    }
    // Defringe sits in the spatial stage of the camera-source path.
    if crate::detail_is_active(recipe) || recipe.defringe.is_active() {
        return super::camera_source::prepare_full_capture_base(
            pipeline,
            frame,
            recipe,
            options,
            cancellation,
        );
    }
    let total_started = Instant::now();
    cancellation.checkpoint()?;
    super::detail::validate_working_set(frame, recipe)?;
    validate_base_working_set(
        frame,
        recipe.raw.highlights.method,
        crate::optics::optics_enabled(&recipe.optics),
    )?;
    let metadata_started = Instant::now();
    let sensor = {
        let _span = tracing::info_span!(
            "cpu.metadata",
            width = frame.info.width,
            height = frame.info.height,
            purpose = "full pipeline base"
        )
        .entered();
        let sensor = SensorDevelopmentDescription::from_frame(frame, recipe, options)?;
        validate_optics_crop(options.raw_crop_policy, recipe)?;
        sensor
    };
    let metadata = metadata_started.elapsed();

    let developed = develop_full_linear(pipeline, frame, recipe, &sensor, cancellation)?;
    let preparation_peak_bytes = developed.buffers.base_peak()?;
    let DevelopedLinear {
        mut image,
        highlight_diagnostics,
        detail,
        optics_provenance,
        buffers,
        timings,
    } = developed;
    let retouch = apply_retouch(&mut image, recipe, buffers.decoded_raw, cancellation)?;
    let mut timings = StageTimings {
        metadata,
        retouch,
        ..timings
    };
    timings.total = total_started.elapsed();

    Ok(DemosaicedBase {
        image,
        source_orientation: frame.info.orientation,
        white_balance: recipe.color.white_balance,
        camera_profile: camera_profile_key(&recipe.color.camera_profile),
        highlight_adjustments: recipe.raw.highlights,
        highlight_white_balance: recipe.color.white_balance,
        highlight_diagnostics,
        detail,
        neural_denoise: (sensor.demosaic().algorithm() == DemosaicAlgorithm::Neural)
            .then_some(recipe.noise_reduction.neural),
        detail_scratch_bytes: buffers.detail_scratch,
        local_detail: Vec::new(),
        refined_masks: RefinedMaskCache::default(),
        retouch: recipe.retouch.clone(),
        optics_provenance,
        optics_output_bytes: buffers.optics_output,
        optics_scratch_bytes: buffers.optics_scratch,
        timings,
        decoded_raw_bytes: buffers.decoded_raw,
        normalized_mosaic_bytes: buffers.normalized_mosaic,
        highlight_scratch_bytes: buffers.highlight_scratch,
        resample_intermediate_bytes: 0,
        preparation_peak_bytes,
    })
}

/// A frame developed to full-resolution linear Rec.2020, and what it took.
struct DevelopedLinear {
    image: LinearRgbImage<f32>,
    highlight_diagnostics: HighlightDiagnostics,
    detail: Option<DetailProvenance>,
    optics_provenance: Option<OpticsProvenance>,
    buffers: DevelopmentBuffers,
    /// The stages from normalization through color conversion.
    timings: StageTimings,
}

/// Run the base stages at full resolution: normalize, recover highlights,
/// demosaic, capture detail, optics, then white balance and the camera
/// color transform.
fn develop_full_linear(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    sensor: &SensorDevelopmentDescription,
    cancellation: &CancellationToken,
) -> Result<DevelopedLinear, PipelineError> {
    let gains = sensor.white_balance_gains();
    let strength = recipe.noise_reduction.neural;
    let developed = super::sensor_rgb::develop(
        pipeline,
        frame,
        recipe,
        sensor,
        strength < 1.0,
        cancellation,
    )?;
    let normalization = developed.normalization;
    let normalized_mosaic = developed.normalized_bytes;
    let highlight_processing = developed.highlight_processing;
    let highlight_diagnostics = developed.highlight_diagnostics;
    let highlight_scratch = developed.highlight_scratch_bytes;
    let demosaic = developed.demosaic;
    let mut linear = developed.demosaiced.at_strength(strength)?;
    let live = size_of_val(linear.data()).saturating_add(size_of_val(&*frame.mosaic));
    let capture = super::detail::apply(
        &mut linear,
        recipe,
        sensor.demosaic_balance(),
        gains,
        super::detail::DetailContext {
            available: working_set_left(live),
            noise: None,
        },
        cancellation,
    )?;

    let optics_started = Instant::now();
    let optics = crate::optics::apply_cancellable(
        pipeline.optics_service().map(AsRef::as_ref),
        &frame.info,
        &recipe.optics,
        linear,
        cancellation,
    )?;
    let optics_timing = optics_started.elapsed();
    let mut linear = optics.image;

    let color_started = Instant::now();
    apply_white_balance_cancellable(&mut linear, gains, cancellation)?;
    apply_camera_color_transform_cancellable(
        &mut linear,
        sensor.camera_color_transform(),
        cancellation,
    )?;
    let color_conversion = color_started.elapsed();

    let buffers = DevelopmentBuffers {
        decoded_raw: frame
            .mosaic
            .len()
            .checked_mul(size_of::<u16>())
            .ok_or_else(|| dimension_overflow(frame.info.width, frame.info.height))?,
        normalized_mosaic,
        highlight_scratch,
        linear: linear
            .data()
            .len()
            .checked_mul(size_of::<f32>())
            .ok_or_else(|| dimension_overflow(linear.width(), linear.height()))?,
        optics_output: optics.output_bytes,
        optics_scratch: optics.scratch_bytes,
        detail_scratch: capture.scratch_bytes,
    };
    Ok(DevelopedLinear {
        image: linear,
        highlight_diagnostics,
        detail: capture.provenance,
        optics_provenance: optics.provenance,
        buffers,
        timings: StageTimings {
            normalization,
            highlight_processing,
            highlight_clipping: highlight_processing,
            demosaic,
            false_color: capture.false_color,
            chroma_noise_reduction: capture.chroma_noise_reduction,
            luminance_noise_reduction: capture.luminance_noise_reduction,
            capture_sharpening: capture.capture_sharpening,
            optics: optics_timing,
            color_conversion,
            ..StageTimings::default()
        },
    })
}

pub(super) fn validate_base_recipe(
    base: &DemosaicedBase,
    recipe: &EditRecipe,
) -> Result<(), PipelineError> {
    if !base.matches_capture_recipe(recipe) {
        return Err(PipelineError::InvalidRecipe {
            field: "detail",
            reason: "detail settings do not match the prepared base".to_owned(),
        });
    }
    recipe.validate()?;
    if !matches_recipe(&base.local_detail, recipe) {
        return Err(PipelineError::InvalidRecipe {
            field: "local.layers.settings.detail",
            reason: "local detail settings do not match the prepared base".to_owned(),
        });
    }
    if base.retouch != recipe.retouch {
        return Err(PipelineError::InvalidRecipe {
            field: "retouch",
            reason: "the retouch spots do not match the prepared base".to_owned(),
        });
    }
    if !highlight_adjustments_match(base.highlight_adjustments, recipe.raw.highlights) {
        Err(PipelineError::InvalidRecipe {
            field: "raw.highlights",
            reason: "the recipe does not match the RAW highlight result used to build the demosaiced base"
                .to_owned(),
        })
    } else if !crate::optics::matches_recipe(base.optics_provenance(), &recipe.optics) {
        Err(PipelineError::InvalidRecipe {
            field: "optics",
            reason: "the recipe does not match the optics result used to build the base".to_owned(),
        })
    } else if base.camera_profile != camera_profile_key(&recipe.color.camera_profile) {
        Err(PipelineError::InvalidRecipe {
            field: "color.camera_profile",
            reason:
                "the recipe does not match the camera profile used to build the demosaiced base"
                    .to_owned(),
        })
    } else if recipe.color.white_balance == base.white_balance
        && (base.highlight_adjustments.method != HighlightMethod::Clip
            || recipe.color.white_balance == base.highlight_white_balance)
    {
        Ok(())
    } else {
        Err(PipelineError::InvalidRecipe {
            field: "white_balance",
            reason: "the recipe does not match the white balance used to build the demosaiced base"
                .to_owned(),
        })
    }
}

pub(super) fn highlight_adjustments_match(
    retained: HighlightAdjustments,
    requested: HighlightAdjustments,
) -> bool {
    if retained.method != requested.method {
        return false;
    }
    match requested.method {
        HighlightMethod::Off => true,
        HighlightMethod::Clip => {
            retained.clip.threshold.to_bits() == requested.clip.threshold.to_bits()
        }
        HighlightMethod::Opposed => {
            retained.opposed.detection_threshold.to_bits()
                == requested.opposed.detection_threshold.to_bits()
        }
    }
}

pub(super) fn validate_optics_crop(
    crop_policy: RawCropPolicy,
    recipe: &EditRecipe,
) -> Result<(), PipelineError> {
    if crop_policy == RawCropPolicy::ActiveArea && crate::optics::optics_enabled(&recipe.optics) {
        Err(PipelineError::Optics {
            reason: "lens-profile correction requires the recommended RAW crop, not ActiveArea"
                .to_owned(),
        })
    } else {
        Ok(())
    }
}
