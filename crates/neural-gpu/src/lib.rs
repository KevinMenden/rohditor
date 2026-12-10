//! Neural network inference with hand-written WGSL compute shaders on the caller's wgpu
//! device, as an alternative to ONNX Runtime behind the same [`rohditor_neural::TileRunner`]
//! boundary (research prototype for the AI masks, epic #160).
//!
//! The network is not read from ONNX directly: `ml/rohditor_ml/masks/graph_export.py`
//! converts it once into a static graph (`graph.json`, shapes resolved, BatchNorm, ReLU
//! and residual adds fused into the convolutions) and `weights.bin`. The op set is what
//! U²-Net (the sky model, skyseg) needs: convolution, max pooling, bilinear resize, concat,
//! add, ReLU and sigmoid, in float32.
//!
//! - `graph.rs`: the file format and its validation.
//! - `plan.rs`: where each activation lives (liveness-based buffer reuse, concat in place).
//! - `kernels/`: the WGSL kernels and their dispatches.
//! - `runner.rs`: [`WgslRunner`], the [`rohditor_neural::TileRunner`].
//! - `profile.rs`: time per op, for benchmarks.

mod error_scopes;
mod graph;
mod kernels;
mod plan;
mod profile;
mod runner;

pub use profile::{OpTiming, Profile, ProfileMethod};
pub use runner::WgslRunner;

#[cfg(test)]
mod tests;
