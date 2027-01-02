//! The `export` subcommand: develop and export many RAW files with the
//! engine's batch queue, so scripted batches and the desktop app behave alike.

mod arguments;
mod format;
mod report;
#[cfg(test)]
mod tests;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use anyhow::{Context, Result, bail};
use rohditor_app_dirs::AppDirs;
use rohditor_core::{CpuPipeline, OpticsService};
use rohditor_engine::WakeFn;
use rohditor_engine::batch_export::{
    BatchEvent, BatchExport, BatchRequest, BatchSummary, FileOutcome, photo_info,
};
use rohditor_engine::pipeline::session_plugin_set;
use rohditor_engine::plugins::PluginRegistry;
use rohditor_raw::{RawDecoder, RawlerDecoder};

use super::inputs::resolve_inputs;
use super::output::write_stdout;
use super::values::CliDemosaic;
pub(in crate::cli) use arguments::ExportArguments;
use report::{describe_file, write_summary};

pub(super) fn export(arguments: &ExportArguments) -> Result<()> {
    let directories = AppDirs::locate();
    let plugins = arguments.plugins.discover()?;
    let files = resolve_inputs(&arguments.inputs, arguments.recursive)?;
    let pipeline =
        pipeline(arguments, &files, &plugins)?.with_plugins(session_plugin_set(&plugins));
    run(
        arguments,
        &files,
        pipeline,
        &plugins,
        Arc::new(RawlerDecoder::default()),
        directories.config.as_deref(),
        // Not locked: the threads of the batch log to stderr too, and would wait for the lock forever.
        &mut io::stderr(),
    )
}

/// The lens database and, when the arguments or the edits of `files` ask for it, the neural
/// demosaicer.
fn pipeline(
    arguments: &ExportArguments,
    files: &[PathBuf],
    plugins: &PluginRegistry,
) -> Result<CpuPipeline> {
    let pipeline = match OpticsService::load_bundled() {
        Ok(service) => CpuPipeline::new(Arc::new(service)),
        Err(error) => {
            tracing::warn!(%error, "Lensfun database unavailable; optics profiles are disabled");
            CpuPipeline::default()
        }
    };
    let neural = if matches!(arguments.demosaic, Some(CliDemosaic::Neural)) {
        Some(arguments.neural.load(plugins)?)
    } else {
        match arguments.neural_methods(files) {
            methods if methods.is_empty() => None,
            methods => arguments.neural.load_for_edits(&methods, plugins)?,
        }
    };
    Ok(match neural {
        Some(neural) => pipeline.with_neural_models(neural),
        None => pipeline,
    })
}

/// Export `files`, logging progress to `log` and the written files to
/// stdout. Fails when any photo failed. `config_directory` holds the export presets.
fn run(
    arguments: &ExportArguments,
    files: &[PathBuf],
    pipeline: CpuPipeline,
    plugins: &PluginRegistry,
    decoder: Arc<dyn RawDecoder>,
    config_directory: Option<&Path>,
    log: &mut dyn Write,
) -> Result<()> {
    let photos = files
        .iter()
        .map(|file| photo_info(decoder.as_ref(), file))
        .collect();
    let request = arguments.request(photos, config_directory, plugins, pipeline.plugins())?;
    let summary = run_batch(request, pipeline, plugins, decoder, log)?;
    write_summary(log, &summary).context("could not write the summary")?;
    if summary.failed() > 0 {
        bail!("{} of {} files failed", summary.failed(), summary.total);
    }
    Ok(())
}

/// Run the batch to its end, logging each photo as it finishes.
fn run_batch(
    request: BatchRequest,
    pipeline: CpuPipeline,
    plugins: &PluginRegistry,
    decoder: Arc<dyn RawDecoder>,
    log: &mut dyn Write,
) -> Result<BatchSummary> {
    let total = request.photos.len();
    // The worker wakes this thread after queuing events. Once the worker is
    // gone the wake callback is dropped and the channel closes.
    let (woken, wakes) = mpsc::channel::<()>();
    let wake: WakeFn = Arc::new(move || {
        let _ = woken.send(());
    });
    let batch = BatchExport::start(request, pipeline, decoder, wake)
        .context("could not start the export")?;

    loop {
        let open = wakes.recv().is_ok();
        for event in batch.try_events() {
            match event {
                BatchEvent::FileFinished { index, report } => {
                    if let FileOutcome::Exported { edit_recipe, .. } = &report.outcome {
                        for warning in plugins.check_recipe(edit_recipe) {
                            let _ = writeln!(log, "warning: {warning}");
                        }
                    }
                    // The batch is the job; a closed log or stdout (a broken
                    // pipe, say) must not stop it, or cancel the photos left.
                    let _ = writeln!(log, "{}", describe_file(index + 1, total, &report));
                    if let FileOutcome::Exported { destination, .. } = &report.outcome {
                        let _ = write_stdout(&destination.display().to_string());
                    }
                }
                BatchEvent::Finished(summary) => return Ok(summary),
                BatchEvent::FileStarted { .. } | BatchEvent::FileProgress { .. } => {}
            }
        }
        if !open {
            bail!("the export stopped unexpectedly");
        }
    }
}
