//! The `mcp` subcommand: Rohditor's MCP server over stdio, on the photos below the root folders.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use rohditor_app_dirs::AppDirs;
use rohditor_engine::camera_look_cache::CameraLookCache;
use rohditor_engine::mask_inference::installed_mask_models_with_plugins;
use rohditor_engine::models::{DemosaicModels, ModelRegistry};
use rohditor_engine::pipeline::{session_pipeline, session_plugin_set};
use rohditor_engine::plugins::PluginRegistry;
use rohditor_engine::settings;
use rohditor_gpu::ExportBackend;
use rohditor_mcp::{
    ForwardOutcome, HeadlessHost, PhotoServer, Roots, forward_stdio_to_socket, serve_stdio,
};
use rohditor_raw::RawlerDecoder;

pub(super) fn mcp(roots: Vec<PathBuf>, allow_export: bool) -> Result<()> {
    let directories = AppDirs::locate();
    if let Some(socket) = directories.mcp_socket() {
        match forward_stdio_to_socket(&socket) {
            Ok(ForwardOutcome::Served) => return Ok(()),
            Ok(ForwardOutcome::NotRunning) => {}
            // The connection was made and stdin/stdout are partly consumed, so the headless
            // server cannot take over; report the failure instead.
            Err(error) => {
                return Err(error).context("lost the connection to the running desktop app");
            }
        }
    }
    let roots = if roots.is_empty() {
        vec![std::env::current_dir().context("could not read the current folder")?]
    } else {
        roots
    };
    let roots = Roots::new(roots).context("invalid --root")?;
    // The presets are the editor's: the user's own and those of the enabled plugins' packs.
    let settings = settings::load(directories.config.as_deref()).settings;
    let plugins = PluginRegistry::discover(
        directories.plugins().as_deref(),
        directories.plugin_cache().as_deref(),
        &settings,
    );
    // For the photos whose edit asks for it; without a model they use another demosaic.
    let neural = DemosaicModels::new(settings.cpu_only());
    if let Some(data) = &directories.data {
        let registry = ModelRegistry::new(data).with_plugins(plugins.models());
        neural.choose(&registry.available(), &settings, false);
    }
    let camera_looks = directories.camera_look_cache().map(CameraLookCache::new);
    let host = HeadlessHost::new(
        roots,
        Arc::new(RawlerDecoder::default()),
        session_pipeline(Some(neural.current())).with_plugins(session_plugin_set(&plugins)),
    )
    .with_presets(directories.config, plugins.preset_packs())
    .with_camera_look_cache(camera_looks)
    // The editor's Subject and Sky models, as installed in Settings.
    .with_mask_models(installed_mask_models_with_plugins(
        directories.data.as_deref(),
        settings.cpu_only(),
        plugins.models(),
    ))
    // Exports respect the editor's setting that turns GPU processing off.
    .with_export_backend(if settings.cpu_only() {
        ExportBackend::Cpu
    } else {
        ExportBackend::PreferGpu
    });
    let server = PhotoServer::new(Arc::new(host)).allow_export(allow_export);
    serve_stdio(server).context("the MCP server stopped")
}
