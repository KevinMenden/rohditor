//! Toolkit-free preview runtime of an open document.
//!
//! What a frontend needs to show and update the image: where the displayed
//! frame came from, whether a resident GPU base can serve a new request, the
//! ticket guards for asynchronous results, and the GPU-with-CPU-fallback
//! orchestration. Frontends inject their wgpu device ([`WgpuContext`]), keep
//! one [`DocumentPreview`] per document, and register the GPU display texture
//! ([`DocumentPreview::gpu_display`]) with their own toolkit, or show copies of
//! it ([`PreviewRuntime::poll_display_copy`]) where the toolkit can't.

mod comparison;
mod copy;
mod diagnostics;
mod gpu;
mod histogram;
mod routing;
mod runtime;
mod shared_render;
mod source;
mod state;

pub use comparison::{ComparisonPreview, ComparisonRoute};
pub use copy::{CopyPoll, DisplayCopy};
pub use diagnostics::DocumentPreviewDiagnostics;
pub use gpu::{GpuDocumentPreview, GpuDocumentSource, GpuRuntime, WgpuContext};
pub use histogram::HistogramPoll;
pub use routing::{
    BaseDemosaic, gpu_base_algorithm_matches, gpu_supports_recipe,
    preview_intent_matches_resolution,
};
pub use runtime::{
    GpuUpload, MessageUpdate, PreviewOutcome, PreviewRequest, PreviewRuntime, ProcessorPreference,
};
pub use source::PreviewSource;
pub use state::{DocumentPreview, GpuDisplay};
