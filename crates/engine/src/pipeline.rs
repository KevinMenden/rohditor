//! The pipeline an interactive frontend renders and exports with.

use std::sync::{Arc, OnceLock};

use rohditor_core::{CpuPipeline, OpticsService};
use rohditor_neural::NeuralDemosaicer;

fn bundled_optics() -> Option<Arc<OpticsService>> {
    static BUNDLED: OnceLock<Option<Arc<OpticsService>>> = OnceLock::new();
    BUNDLED
        .get_or_init(|| match OpticsService::load_bundled() {
            Ok(service) => Some(Arc::new(service)),
            Err(error) => {
                tracing::warn!(%error, "Lensfun database unavailable; optics profiles are disabled");
                None
            }
        })
        .clone()
}

/// The default pipeline with the bundled lens database and, when installed, the neural demosaic
/// model. Without the lens database, optics profiles are disabled instead of failing.
///
/// Loading the lens database on first use takes a moment, so call this off the interface thread.
pub fn session_pipeline(neural: Option<Arc<NeuralDemosaicer>>) -> CpuPipeline {
    let pipeline = bundled_optics().map_or_else(CpuPipeline::default, CpuPipeline::new);
    match neural {
        Some(model) => pipeline.with_neural(model),
        None => pipeline,
    }
}
