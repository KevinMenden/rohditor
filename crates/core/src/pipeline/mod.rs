//! The default CPU pipeline: preparation of the cached preview products
//! (`prepare`), rendering (`render`), working-set accounting (`memory`), and
//! the options and results they share (`types`).

mod camera_source;
mod defringe;
mod detail;
mod detail_contract;
mod extended_export;
mod gain_map_export;
mod headroom_overlay;
mod linear_sensor;
mod local_detail;
mod local_work;
mod mask_overlay;
mod memory;
mod neural_frame;
mod prepare;
mod render;
mod retouch;
pub(crate) mod sensor;
mod sensor_rgb;
mod sensor_source;
mod smart_preview;
mod strips;
mod thumbnail;
mod timings;
mod types;

pub use camera_source::{CapturedCameraSource, DemosaicedCameraSource};
pub use defringe::{DEFRINGE_ALGORITHM_VERSION, DefringeContract, DefringeProvenance};
pub use detail::{
    DetailProvenance, FALSE_COLOR_ALGORITHM_VERSION, NOISE_REDUCTION_ALGORITHM_VERSION,
    detail_is_active,
};
pub use detail_contract::DetailContract;
pub use extended_export::ExtendedRenderResult;
pub use gain_map_export::{GainMapRenderResult, gain_map_export_image, linear_headroom};
pub use linear_sensor::LinearNormalization;
pub use local_detail::{LocalDetailImage, local_detail_variants};
pub use mask_overlay::render_mask_overlay_from_base;
pub use memory::{CPU_WORKING_SET_LIMIT_BYTES, MemoryEstimate};
pub use neural_frame::neural_denoise_matches;
pub use prepare::{CpuPreviewWorkspace, DemosaicedBase, ReconstructedPreview};
pub use render::CpuPipeline;
pub use sensor::{NormalizationContract, SensorCrop, SensorDevelopmentDescription, SensorLayout};
pub use sensor_source::SensorCameraMetadata;
pub use thumbnail::thumbnail_recipe;
pub use timings::StageTimings;
pub use types::{
    DEFAULT_PREVIEW_LONG_EDGE, ExportRenderResult, OutputPolicy, PreviewOptions, RawCropPolicy,
    RenderOptions, RenderResult, SpatialCompletionDescription, SpatialOptics,
};
