//! Test-only helpers shared by the GPU crate's stage tests.
//!
//! [`comparison`] is the one way GPU results are compared against their CPU references, and
//! [`tolerances`] is the one table of the bounds they are held to.
//! (The adapter guard and preview fixtures live in `preview::test_support`.)

pub(crate) mod comparison;
pub(crate) mod tolerances;

pub(crate) use comparison::{Comparison, Measure, rgb_of_rgba};
