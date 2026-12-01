//! The pipeline an interactive frontend renders and exports with.

use std::sync::Arc;

use rohditor_core::{CpuPipeline, OpticsService};
use rohditor_neural::NeuralDemosaicer;

/// The default pipeline with the bundled lens database and, when installed, the neural demosaic
/// model. Without the lens database, optics profiles are disabled instead of failing.
///
/// Loading the lens database takes a moment, so call this off the interface thread.
pub fn session_pipeline(neural: Option<Arc<NeuralDemosaicer>>) -> CpuPipeline {
    let pipeline = match OpticsService::load_bundled() {
        Ok(service) => CpuPipeline::new(Arc::new(service)),
        Err(error) => {
            tracing::warn!(%error, "Lensfun database unavailable; optics profiles are disabled");
            CpuPipeline::default()
        }
    };
    match neural {
        Some(model) => pipeline.with_neural(model),
        None => pipeline,
    }
}
