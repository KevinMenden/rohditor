//! Test-only helpers shared by the GPU crate's stage tests.
//!
//! [`comparison`] is the one way GPU results are compared against their CPU references, and
//! [`tolerances`] is the one table of the bounds they are held to. [`hdr`] has the fixtures of the
//! extended-range rendition, and [`processors`] everything that develops a frame on one device.
//! (The adapter guard and preview fixtures live in `preview::test_support`.)

pub(crate) mod comparison;
pub(crate) mod hdr;
pub(crate) mod processors;
pub(crate) mod tolerances;

pub(crate) use comparison::{Comparison, Measure, rgb_of_rgba};
