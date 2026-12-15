//! Deterministic CPU processing stages.
//!
//! The implementation is kept private so callers depend on the stable stage
//! facade rather than on the layout of the processing code.

mod adjustments;
#[cfg(test)]
mod adjustments_tests;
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
mod mask_overlay;
mod normalize;
#[cfg(test)]
mod normalize_tests;
mod presence;
mod range_reference;
#[cfg(test)]
mod range_tests;
#[cfg(test)]
mod refine_tests;
mod refined_masks;
mod rendition;
mod sharpened_output;
mod white_balance;
#[cfg(test)]
mod white_balance_tests;

pub use adjustments::{
    HSL_CHANNEL_CENTERS, HSL_HUE_SHIFT_PER_FULL_VALUE, apply_adjustments,
    apply_adjustments_extended, hsl_channel_weights,
};
pub use display::{
    render_display_p3_8_with_geometry, render_display_srgb8, render_display_srgb8_dithered,
    render_display_srgb8_dithered_with_geometry, render_display_srgb8_with_geometry,
    render_display_srgb16, render_display_srgb16_with_geometry,
};
pub use effects::apply_effects;
pub use extended::render_extended_linear_with_geometry;
pub use normalize::{normalize_raw, normalize_raw_preview, raw_crop_dimensions};
pub use white_balance::{white_balance_gains, white_balance_gains_from_calibration};

pub(crate) use adjustments::{
    ReferenceChain, apply_adjustments_with_local, hsl_channel_weights_from_working,
};
pub(crate) use display::{
    render_display_srgb8_cancellable_with_geometry,
    render_display_srgb8_dithered_with_geometry_and_diagnostics,
    render_display8_with_geometry_and_diagnostics, render_display16_with_geometry_and_diagnostics,
};
pub(crate) use local_stage::LocalStage;
pub(crate) use mask_overlay::render_mask_overlay_from_image;
pub use mask_overlay::{MaskAlphaImage, render_mask_overlay_preview};
pub(crate) use normalize::preview_dimensions;
pub(crate) use presence::presence_stage_bytes;
pub(crate) use refined_masks::{
    RefineSource, RefinedMaskCache, refine_layer_peak_bytes, refine_peak_bytes,
};
pub(crate) use rendition::Rendition;
pub(crate) use sharpened_output::{
    quantize_u8, quantize_u16, render_sharpened_export, sharpened_output_bytes,
};
pub(crate) use white_balance::{
    apply_camera_color_transform_cancellable, apply_white_balance_cancellable,
};
