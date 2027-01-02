//! Rohditor's deterministic CPU reference pipeline and processing orchestration.
//!
//! Sensor mosaics, scene-linear RGB, and display-encoded RGB deliberately use
//! distinct public types. The CPU implementation in this crate is the behavior
//! that later preview and GPU implementations must match.
//!
//! The `raw` feature (on by default) holds everything that starts from a RAW, and exports. Without
//! it the crate still renders edits from a smart preview ([`render_from_smart_preview`]) and
//! depends on none of `rohditor-raw`, `rohditor-demosaic`, `rohditor-highlight` and
//! `rohditor-optics`, whose code derived from RawTherapee and darktable must stay out of the
//! phone app.

// Helpers of the render stages that only the RAW side calls.
#![cfg_attr(not(feature = "raw"), allow(dead_code, unused_imports))]

mod analysis;
mod base_render;
#[cfg(feature = "raw")]
mod camera_look;
mod cancel;
mod color;
mod cpu;
mod cpu_only;
#[cfg(feature = "raw")]
mod demosaic;
#[cfg(feature = "raw")]
pub use demosaic::NEURAL_FALLBACK_DEMOSAIC;
#[cfg(feature = "raw")]
mod demosaic_choice;
#[cfg(feature = "raw")]
pub use demosaic_choice::{
    DemosaicWarning, ResolvedDemosaic, demosaic_algorithm, demosaic_method, resolve_demosaic,
};
mod editing;
mod error;
#[cfg(feature = "raw")]
mod export;
mod export_resize;
mod geometry;
#[cfg(feature = "raw")]
mod highlight;
mod icc;
mod loaded_assets;
#[cfg(feature = "raw")]
mod neural_models;
#[cfg(feature = "raw")]
mod optics;
#[cfg(feature = "raw")]
mod output;
#[cfg(feature = "raw")]
mod pipeline;
#[cfg(feature = "raw")]
pub use neural_models::NeuralModels;
mod plugin_stage;
mod rendering;
mod resample;
mod sharpening;
mod smart_preview;
mod white_balance;

pub use rohditor_camera_profile::{CAMERA_PROFILE_EVALUATOR_VERSION, MAX_TABLE_ENTRIES};

pub use analysis::{ClipFlags, ClippingMask, HEADROOM_STOP_SCALE, HeadroomMap, Histogram};
pub use base_render::{
    CPU_WORKING_SET_LIMIT_BYTES, DetailProvenance, FALSE_COLOR_ALGORITHM_VERSION, LocalDetailImage,
    NOISE_REDUCTION_ALGORITHM_VERSION, detail_is_active, local_detail_variant_index,
    local_detail_variants, render_from_smart_preview, smart_preview_aspect_ratio,
    smart_preview_dimensions,
};
#[cfg(feature = "raw")]
pub use camera_look::{
    CAMERA_LOOK_VERSION, CameraLook, CameraLookError, decode_camera_preview, match_camera_look,
};
pub use cancel::CancellationToken;
pub use color::{
    CameraColorTransform, CameraProfileKey, CameraProfileProvenance, LINEAR_REC2020_TO_XYZ_D65,
    Matrix3, OutputPolicy, ProfileLook, ResolvedCameraColor, XYZ_D65_TO_LINEAR_REC2020,
    XYZ_D65_TO_LINEAR_SRGB, adapt_xyz_to_d65, camera_profile_key, clip_linear_srgb_for_output,
    convert_rec2020_to_display_srgb, linear_srgb_to_srgb, oklab_to_linear_srgb,
    resolve_camera_color, srgb_to_linear_srgb,
};
#[cfg(feature = "raw")]
pub use color::{camera_color_transform, resolve_as_shot_camera_color};
pub use cpu::{
    BASE_RENDERING_HUE_PRESERVATION, BLACK_AND_WHITE_MIX_STOPS, DisplayOutput, DitherMode,
    HSL_CHANNEL_CENTERS, HSL_HUE_SHIFT_PER_FULL_VALUE, MaskAlphaImage, OutputSample,
    apply_adjustments, apply_adjustments_extended, apply_effects, hsl_channel_weights,
    render_display, render_display_srgb8, render_extended_linear_with_geometry,
    render_mask_overlay_preview, white_balance_gains_from_calibration,
};
#[cfg(feature = "raw")]
pub use cpu::{normalize_raw, normalize_raw_preview, raw_crop_dimensions, white_balance_gains};
pub use cpu_only::{coverage_plane_components, cpu_only_stage_reason};
pub use editing::{
    AUTO_TONE_PARAMETERS, MaskProxy, WhiteBalanceMode, WhiteBalanceModeMemory, auto_tone,
    before_recipe, color_sample_srgb, default_recipe, developed_patch, is_effectively_empty,
    render_mask_proxy, render_scene_proxy, sample_color_range, sample_curve_input,
    sample_light_input, sample_mixer_channel, white_balance_from_camera_sample,
};
#[cfg(feature = "raw")]
pub use editing::{
    NOISE_ESTIMATOR_VERSION, StartingWhiteBalance, auto_white_balance, auto_white_balance_sample,
    estimate_noise_profile, noise_estimate_options, starting_recipe, with_default_noise_reduction,
};
pub use error::PipelineError;
#[cfg(feature = "raw")]
pub use export::{
    BatchPlanner, CollisionPolicy, DescriptiveMetadata, ExportColorSpace, ExportDestination,
    ExportError, ExportFolder, ExportFormat, ExportImage, ExportMetadataPolicy, ExportNaming,
    ExportReport, ExportSettings, ExportSource, FileNameTemplate, GainMapExportImage,
    HDR_HEADROOM_STOPS_MAX, HDR_HEADROOM_STOPS_MIN, JPEG_QUALITY_DEFAULT, JPEG_QUALITY_MAX,
    JPEG_QUALITY_MIN, NamingError, OutputBitDepth, OutputMedium, OutputSharpening,
    OutputSharpeningStrength, OutputSize, PhotoNameInfo, PlannedExport, PluginFormat, PngBitDepth,
    TiffCompression, UpscaleFactor, export_gain_map_image, export_image, export_image_with_plugins,
    sanitize_component, upscale_export_image,
};
pub use geometry::{OutputGeometry, ResolvedCropRect};
#[cfg(feature = "raw")]
pub use highlight::HighlightDiagnostics;
pub use icc::icc_profile;
pub use loaded_assets::LutSet;
#[cfg(feature = "raw")]
pub use optics::{embedded_lens_profile, optics_query_from_info};
#[cfg(feature = "raw")]
pub use output::{paths_refer_to_same_file, write_dng_file, write_output_bytes};
#[cfg(feature = "raw")]
pub use pipeline::{
    CapturedCameraSource, CpuPipeline, CpuPreviewWorkspace, DEFAULT_PREVIEW_LONG_EDGE,
    DEFRINGE_ALGORITHM_VERSION, DefringeContract, DefringeProvenance, DemosaicedBase,
    DemosaicedCameraSource, DetailContract, ExportRenderResult, ExtendedRenderResult,
    GainMapRenderResult, LinearNormalization, MemoryEstimate, NormalizationContract,
    PreviewOptions, RawCropPolicy, ReconstructedPreview, RenderOptions, RenderResult,
    SensorCameraMetadata, SensorCrop, SensorDevelopmentDescription, SensorLayout,
    SpatialCompletionDescription, SpatialOptics, StageTimings, gain_map_export_image,
    linear_headroom, neural_denoise_matches, render_mask_overlay_from_base, thumbnail_recipe,
};
pub use plugin_stage::{PluginSet, PluginStageCache, plugin_host_params};
pub use rendering::{
    BASE_RENDERING_LUT_SIZE, BaseRenderingLut, HDR_SHOULDER_KNEE, base_rendering_lut,
    standard_base_rendering_lut,
};
pub use resample::{
    AREA_REDUCTION_ALGORITHM_VERSION, AreaAxisSample, AreaReductionAxis, AreaReductionPlan,
};
pub use rohditor_color::{
    CHROMA_COMPRESS_ALGORITHM_VERSION, GamutMapStatus, GamutMappingDiagnostics,
};
pub use rohditor_detail::NoiseProfile;
#[cfg(feature = "raw")]
pub use rohditor_highlight::{
    CLIP_ALGORITHM_VERSION, ChannelClipLevels, ClipStats, HighlightExecution,
    OPPOSED_ALGORITHM_VERSION, OpposedStats,
};
#[cfg(feature = "raw")]
pub use rohditor_optics::{
    CorrectionComponents, DatabaseProvenance, DistortionModel, EMBEDDED_PROFILE_ID,
    EmbeddedProfile, LensProfileSummary, MetadataField, OPTICS_ALGORITHM_VERSION, OpticsError,
    OpticsExecution, OpticsProvenance, OpticsQuery, OpticsService, ProfileMatch, ProfileRequest,
    RADIAL_TABLE_KNOTS, RadialTable, TcaModel, VignettingModel,
};
pub use sharpening::{
    CAPTURE_SHARPENING_ALGORITHM_VERSION, CAPTURE_SHARPENING_FLOOR, CAPTURE_SHARPENING_ITERATIONS,
    CaptureReferencePlanes, CaptureSharpeningContract,
};
pub use smart_preview::{SMART_PREVIEW_PIPELINE_VERSION, unedited_recipe, upstream_hash};
pub use white_balance::{
    WHITE_BALANCE_ALGORITHM_VERSION, WhiteBalanceCoordinates,
    camera_gains_from_as_shot_coordinates, coordinates_from_camera_gains_relative_to_as_shot,
};
