//! Bounded GPU execution for RAW sensor-development stages.
//!
//! This module begins at immutable decoded u16 Bayer samples and keeps every
//! completed state on the device. Normalization and the Off/Clip/Opposed
//! highlight methods feed demosaic and optional capture into resident camera
//! planes.
//! Application backend selection and other reconstruction methods remain separate.

mod amaze;
#[cfg(test)]
mod amaze_tests;
mod demosaic;
mod detail_step;
#[cfg(test)]
mod detail_step_tests;
mod develop;
pub use develop::GpuDevelopedSource;
#[cfg(test)]
mod demosaic_tests;
mod highlight;
mod noise;
#[cfg(test)]
mod noise_tests;
mod normalize;
mod opposed;
#[cfg(test)]
mod opposed_tests;
#[cfg(test)]
mod qualification;
mod rcd;
mod resources;
#[cfg(test)]
mod tests;

pub use demosaic::{DemosaicMetrics, GpuSensorCameraSource};
pub use highlight::{GpuHighlightedMosaic, HighlightMetrics};
pub use noise::GpuSensorNoise;
pub(crate) use noise::NoiseSlot;
pub use normalize::{GpuNormalizedMosaic, GpuSensorProcessor, SensorMetrics};
