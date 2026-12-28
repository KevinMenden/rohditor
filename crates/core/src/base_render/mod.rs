//! Rendering a base: everything from the camera-native, reduced image to display RGB that does
//! not need the RAW. The pipeline (`crate::pipeline`) renders its developed bases with it, and
//! the phone its smart previews.

mod detail_pixels;
mod detail_provenance;
mod local_detail;
mod local_work;
mod output;
mod retouch;
mod smart_preview;
mod working_set;

pub use detail_provenance::{
    DetailProvenance, FALSE_COLOR_ALGORITHM_VERSION, NOISE_REDUCTION_ALGORITHM_VERSION,
    detail_is_active,
};
pub use local_detail::{LocalDetailImage, local_detail_variant_index, local_detail_variants};
pub use smart_preview::{
    render_from_smart_preview, smart_preview_aspect_ratio, smart_preview_dimensions,
};
pub use working_set::CPU_WORKING_SET_LIMIT_BYTES;

pub(crate) use detail_pixels::DetailPixels;
#[cfg(feature = "raw")]
pub(crate) use local_detail::{images_bytes, matches_recipe};
pub(crate) use local_work::LocalWork;
pub(crate) use output::{output_geometry, render_output};
pub(crate) use retouch::apply as apply_retouch;
#[cfg(feature = "raw")]
pub(crate) use smart_preview::developed_long_edge;
#[cfg(feature = "raw")]
pub(crate) use working_set::working_set_left;
pub(crate) use working_set::{dimension_overflow, validate_working_set};
