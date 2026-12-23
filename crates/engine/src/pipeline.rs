//! The pipeline an interactive frontend renders and exports with.

use std::sync::{Arc, OnceLock};

use rohditor_core::{CpuPipeline, OpticsService, PluginSet};
use rohditor_neural::NeuralDemosaicer;

use crate::plugins::PluginRegistry;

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

/// The enabled, runnable plugin snapshot of `registry`, keyed by plugin id.
///
/// Faulted, disabled, missing and consent-blocked plugins are absent. Their recipe edits therefore
/// get the provenance `None` state rather than an older runtime's identity.
#[must_use]
pub fn session_plugin_set(registry: &PluginRegistry) -> PluginSet {
    registry
        .plugins()
        .iter()
        .fold(PluginSet::default(), |plugins, installed| {
            match installed.enabled_plugin() {
                Some(plugin) => plugins.with_plugin(Arc::clone(plugin)),
                None => plugins,
            }
        })
}

/// Build the worker's optics/neural base pipeline and the initial plugin snapshot separately.
/// Interactive requests attach their own snapshot with [`CpuPipeline::with_plugins`], so the base
/// never mutates a shared plugin set during a render.
#[must_use]
pub fn session_pipeline_and_plugins(
    neural: Option<Arc<NeuralDemosaicer>>,
    registry: &PluginRegistry,
) -> (CpuPipeline, PluginSet) {
    (session_pipeline(neural), session_plugin_set(registry))
}
