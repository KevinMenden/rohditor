//! The `export` subcommand: develop and export many RAW files with the
//! engine's batch queue, so scripted batches and the desktop app behave alike.

mod arguments;
mod inputs;
mod report;
#[cfg(test)]
mod tests;

use std::io::{self, Write};
use std::sync::{Arc, mpsc};

use anyhow::{Context, Result, bail};
use rohditor_core::{CpuPipeline, OpticsService, PhotoNameInfo};
use rohditor_engine::WakeFn;
use rohditor_engine::batch_export::{BatchEvent, BatchExport, BatchSummary};
use rohditor_raw::{RawDecoder, RawlerDecoder};

use super::output::write_stdout;
use super::values::CliDemosaic;
pub(in crate::cli) use arguments::ExportArguments;
use inputs::resolve_inputs;
use report::{describe_file, write_summary};

pub(super) fn export(arguments: &ExportArguments) -> Result<()> {
    let pipeline = pipeline(arguments)?;
    run(
        arguments,
        pipeline,
        Arc::new(RawlerDecoder::default()),
        &mut io::stderr().lock(),
    )
}

/// The lens database and, when asked for, the neural demosaicer.
fn pipeline(arguments: &ExportArguments) -> Result<CpuPipeline> {
    let pipeline = match OpticsService::load_bundled() {
        Ok(service) => CpuPipeline::new(Arc::new(service)),
        Err(error) => {
            tracing::warn!(%error, "Lensfun database unavailable; optics profiles are disabled");
            CpuPipeline::default()
        }
    };
    Ok(match arguments.demosaic {
        CliDemosaic::Neural => pipeline.with_neural(arguments.neural.load()?),
        _ => pipeline,
    })
}

/// Export the inputs, logging progress to `log` and the written files to
/// stdout. Fails when any photo failed.
fn run(
    arguments: &ExportArguments,
    pipeline: CpuPipeline,
    decoder: Arc<dyn RawDecoder>,
    log: &mut dyn Write,
) -> Result<()> {
    let files = resolve_inputs(&arguments.inputs, arguments.recursive)?;
    let photos = files
        .iter()
        .map(|file| photo_info(decoder.as_ref(), file))
        .collect();
    let request = arguments.request(photos)?;
    let summary = run_batch(request, pipeline, decoder, log)?;
    write_summary(log, &summary).context("could not write the summary")?;
    if summary.failed() > 0 {
        bail!("{} of {} files failed", summary.failed(), summary.total);
    }
    Ok(())
}

/// What the `{date}` and `{camera}` name tokens need. A file that cannot be
/// read is left bare; the export reports why it failed.
fn photo_info(decoder: &dyn RawDecoder, file: &std::path::Path) -> PhotoNameInfo {
    let mut photo = PhotoNameInfo::from_path(file);
    if let Ok(info) = decoder.probe(file) {
        photo.capture_date = info.capture.captured_at;
        photo.camera_model = Some(info.clean_model);
    }
    photo
}

/// Run the batch to its end, logging each photo as it finishes.
fn run_batch(
    request: rohditor_engine::batch_export::BatchRequest,
    pipeline: CpuPipeline,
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
                    // The batch is the job; a closed log or stdout (a broken
                    // pipe, say) must not stop it, or cancel the photos left.
                    let _ = writeln!(log, "{}", describe_file(index + 1, total, &report));
                    if let rohditor_engine::batch_export::FileOutcome::Exported {
                        destination,
                        ..
                    } = &report.outcome
                    {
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
