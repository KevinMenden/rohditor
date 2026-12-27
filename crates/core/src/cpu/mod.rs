//! Deterministic CPU processing stages.
//!
//! The implementation is kept private so callers depend on the stable stage
//! facade rather than on the layout of the processing code.

mod adjustments;
#[cfg(test)]
mod adjustments_tests;
mod black_and_white;
#[cfg(test)]
mod black_and_white_tests;
mod common;
mod display;
#[cfg(test)]
mod display_tests;
mod effects;
mod extended;
#[cfg(test)]
mod local_presence_tests;
mod local_stage;
#[cfg(test)]
mod local_tests;
mod lut;
#[cfg(test)]
mod lut_tests;
mod mask_overlay;
#[cfg(feature = "raw")]
mod normalize;
#[cfg(all(test, feature = "raw"))]
mod normalize_tests;
mod presence;
mod range_reference;
#[cfg(test)]
mod range_tests;
#[cfg(test)]
mod refine_tests;
mod refined_masks;
mod rendition;
#[cfg(feature = "raw")]
mod sharpened_output;
mod white_balance;
#[cfg(all(test, feature = "raw"))]
mod white_balance_tests;

pub use adjustments::{
    BASE_RENDERING_HUE_PRESERVATION, HSL_CHANNEL_CENTERS, HSL_HUE_SHIFT_PER_FULL_VALUE,
    apply_adjustments, apply_adjustments_extended, hsl_channel_weights,
};
pub use black_and_white::BLACK_AND_WHITE_MIX_STOPS;
pub use display::{DisplayOutput, DitherMode, OutputSample, render_display, render_display_srgb8};
pub use effects::apply_effects;
pub use extended::render_extended_linear_with_geometry;
#[cfg(feature = "raw")]
pub use normalize::{normalize_raw, normalize_raw_preview, raw_crop_dimensions};
#[cfg(feature = "raw")]
pub use white_balance::white_balance_gains;
pub use white_balance::white_balance_gains_from_calibration;

pub(crate) use adjustments::{
    ReferenceChain, apply_adjustments_cached, apply_adjustments_with_local,
    apply_per_pixel_adjustments, apply_post_per_pixel_adjustments,
    hsl_channel_weights_from_working,
};
pub(crate) use common::preview_dimensions;
pub(crate) use local_stage::{LocalStage, PresenceOffsets, RowAlphas};
pub(crate) use lut::looks_of_grays;
pub(crate) use mask_overlay::render_mask_overlay_from_image;
pub use mask_overlay::{MaskAlphaImage, render_mask_overlay_preview};
pub(crate) use presence::presence_stage_bytes;
pub(crate) use refined_masks::{
    RefineSource, RefinedMaskCache, refine_layer_peak_bytes, refine_peak_bytes,
};
pub(crate) use rendition::Rendition;
#[cfg(feature = "raw")]
pub(crate) use sharpened_output::{quantize_u8, quantize_u16, render_sharpened_export};
pub(crate) use white_balance::{
    apply_camera_color_transform_cancellable, apply_white_balance_cancellable,
};
