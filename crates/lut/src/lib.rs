//! 3D color lookup tables (LUTs) from `.cube` files.
//!
//! [`CubeLut::parse`] reads the format, and [`CubeLut::sample`] looks a color up with
//! tetrahedral interpolation. The table maps three numbers to three numbers; which color space
//! they are in is up to the caller, because the file does not say.
//!
//! A recipe knows a LUT by the [`content_hash`] of its file. [`shared_lut_path`] is where the desktop
//! puts a copy of that file for the phone app.

mod cube;
mod file;
mod parse;

pub use cube::{CubeLut, MAX_CUBE_SIZE};
pub use file::{SHARED_LUT_SUFFIX, content_hash, read_cube_file, shared_lut_path};
pub use parse::{CUBE_MAX_FILE_BYTES, CubeError};
