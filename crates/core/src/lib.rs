//! Rohditor's deterministic CPU reference pipeline and processing orchestration.
//!
//! Sensor mosaics, scene-linear RGB, and display-encoded RGB deliberately use
//! distinct public types. The CPU implementation in this crate is the behavior
//! that later preview and GPU implementations must match.

mod analysis;
mod camera_look;
mod cancel;
mod color;
mod cpu;
mod cpu_only;
mod demosaic;
pub use demosaic::NEURAL_FALLBACK_DEMOSAIC;
mod editing;
mod error;
mod export;
mod export_resize;
mod geometry;
mod highlight;
mod optics;
mod output;
mod pipeline;
mod plugin_stage;
mod rendering;
mod resample;
mod sharpening;
mod smart_preview;
mod white_balance;

pub use rohditor_camera_profile::{CAMERA_PROFILE_EVALUATOR_VERSION, MAX_TABLE_ENTRIES};

pub use analysis::{ClipFlags, ClippingMask, HEADROOM_STOP_SCALE, HeadroomMap, Histogram};
pub use camera_look::{CameraLook, CameraLookError, decode_camera_preview, match_camera_look};
pub use cancel::CancellationToken;
pub use color::{
    CameraCalibration, CameraColorTransform, CameraProfileKey, CameraProfileProvenance,
    LINEAR_REC2020_TO_XYZ_D65, Matrix3, ProfileLook, ResolvedCameraColor,
    XYZ_D65_TO_LINEAR_REC2020, XYZ_D65_TO_LINEAR_SRGB, adapt_xyz_to_d65, camera_color_transform,
    camera_profile_key, clip_linear_srgb_for_output, convert_rec2020_to_display_srgb,
    linear_srgb_to_srgb, oklab_to_linear_srgb, resolve_as_shot_camera_color, resolve_camera_color,
    srgb_to_linear_srgb,
};
pub use cpu::{
    BASE_RENDERING_HUE_PRESERVATION, DisplayOutput, HSL_CHANNEL_CENTERS,
    HSL_HUE_SHIFT_PER_FULL_VALUE, MaskAlphaImage, OutputSample, apply_adjustments,
    apply_adjustments_extended, apply_effects, hsl_channel_weights, normalize_raw,
    normalize_raw_preview, raw_crop_dimensions, render_display, render_display_srgb8,
    render_extended_linear_with_geometry, render_mask_overlay_preview, white_balance_gains,
    white_balance_gains_from_calibration,
};
pub use cpu_only::cpu_only_stage_reason;
pub use editing::{
    MaskProxy, NOISE_ESTIMATOR_VERSION, StartingWhiteBalance, WhiteBalanceMode,
    WhiteBalanceModeMemory, auto_tone, auto_white_balance, auto_white_balance_sample,
    before_recipe, color_sample_srgb, default_recipe, developed_patch, estimate_noise_profile,
    is_effectively_empty, noise_estimate_options, render_mask_proxy, sample_color_range,
    sample_curve_input, sample_light_input, sample_mixer_channel, starting_recipe,
    white_balance_from_camera_sample, with_default_noise_reduction,
};
pub use error::PipelineError;
pub use export::{
    BatchPlanner, CollisionPolicy, DescriptiveMetadata, DitherMode, ExportColorSpace,
    ExportDestination, ExportError, ExportFolder, ExportFormat, ExportImage, ExportMetadataPolicy,
    ExportNaming, ExportReport, ExportSettings, ExportSource, FileNameTemplate, GainMapExportImage,
    HDR_HEADROOM_STOPS_MAX, HDR_HEADROOM_STOPS_MIN, JPEG_QUALITY_DEFAULT, JPEG_QUALITY_MAX,
    JPEG_QUALITY_MIN, NamingError, OutputBitDepth, OutputMedium, OutputSharpening,
    OutputSharpeningStrength, OutputSize, PhotoNameInfo, PlannedExport, PngBitDepth,
    TiffCompression, UpscaleFactor, export_gain_map_image, export_image, upscale_export_image,
};
pub use geometry::{OutputGeometry, ResolvedCropRect};
pub use highlight::HighlightDiagnostics;
pub use optics::{embedded_lens_profile, optics_query_from_info};
pub use output::{paths_refer_to_same_file, write_output_bytes};
pub use pipeline::{
    CPU_WORKING_SET_LIMIT_BYTES, CapturedCameraSource, CpuPipeline, CpuPreviewWorkspace,
    DEFAULT_PREVIEW_LONG_EDGE, DEFRINGE_ALGORITHM_VERSION, DefringeContract, DefringeProvenance,
    DemosaicedBase, DemosaicedCameraSource, DetailContract, DetailProvenance, ExportRenderResult,
    ExtendedRenderResult, FALSE_COLOR_ALGORITHM_VERSION, GainMapRenderResult, LinearNormalization,
    LocalDetailImage, MemoryEstimate, NOISE_REDUCTION_ALGORITHM_VERSION, NormalizationContract,
    OutputPolicy, PreviewOptions, RawCropPolicy, ReconstructedPreview, RenderOptions, RenderResult,
    SensorCameraMetadata, SensorCrop, SensorDevelopmentDescription, SensorLayout,
    SpatialCompletionDescription, SpatialOptics, StageTimings, detail_is_active,
    gain_map_export_image, linear_headroom, local_detail_variants, neural_denoise_matches,
    render_mask_overlay_from_base, thumbnail_recipe,
};
pub use plugin_stage::PluginSet;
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
pub use rohditor_highlight::{
    CLIP_ALGORITHM_VERSION, ChannelClipLevels, ClipStats, HighlightExecution,
    OPPOSED_ALGORITHM_VERSION, OpposedStats,
};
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
pub use smart_preview::{SMART_PREVIEW_PIPELINE_VERSION, upstream_hash};
pub use white_balance::{
    WHITE_BALANCE_ALGORITHM_VERSION, WhiteBalanceCoordinates,
    camera_gains_from_as_shot_coordinates, coordinates_from_camera_gains_relative_to_as_shot,
};
