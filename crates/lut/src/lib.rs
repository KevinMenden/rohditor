//! 3D color lookup tables (LUTs) from `.cube` files.
//!
//! [`CubeLut::parse`] reads the format, and [`CubeLut::sample`] looks a color up with
//! tetrahedral interpolation. The table maps three numbers to three numbers; which color space
//! they are in is up to the caller, because the file does not say.

mod cube;
mod parse;

pub use cube::{CubeLut, MAX_CUBE_SIZE};
pub use parse::{CUBE_MAX_FILE_BYTES, CubeError};
