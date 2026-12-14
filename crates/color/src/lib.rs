//! Pure color transforms shared by the CPU reference and GPU contract.

mod gamut;
mod local_white_balance;
mod matrix;
mod oklab;
mod profile_table;
mod range_reference;
mod transfer;

pub use gamut::{
    CHROMA_COMPRESS_ALGORITHM_VERSION, CHROMA_COMPRESS_EPSILON, CHROMA_COMPRESS_SEARCH_ITERATIONS,
    GamutMapResult, GamutMapStatus, GamutMappingDiagnostics, OutputGamut, clip_linear_rgb,
    clip_linear_srgb, compress_chroma, compress_linear_srgb_chroma,
};
pub use local_white_balance::{REC2020_LUMINANCE, local_white_balance_gains};
pub use matrix::{
    A_WHITE, ColorMathError, D50_WHITE, D55_WHITE, D65_WHITE, D75_WHITE,
    LINEAR_DISPLAY_P3_TO_XYZ_D65, LINEAR_REC2020_TO_XYZ_D65, Matrix3, XYZ_D65_TO_LINEAR_DISPLAY_P3,
    XYZ_D65_TO_LINEAR_REC2020, XYZ_D65_TO_LINEAR_SRGB, adapt_xyz_to_d65,
    chromatic_adaptation_to_d65,
};
pub use oklab::{
    LINEAR_DISPLAY_P3_TO_LINEAR_SRGB, LINEAR_SRGB_TO_LINEAR_DISPLAY_P3, linear_display_p3_to_oklab,
    linear_srgb_to_oklab, oklab_to_linear_display_p3, oklab_to_linear_srgb,
};
pub use profile_table::{DeltaTable, apply_delta_table, rec2020_prophoto_matrices};
pub use range_reference::{rec2020_encoded_luminance, rec2020_to_oklab};
pub use transfer::{linear_srgb_to_srgb, srgb_to_linear_srgb};
