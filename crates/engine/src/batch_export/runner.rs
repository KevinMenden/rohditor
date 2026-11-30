//! The sequential loop of a batch, free of threads so tests can drive it.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rohditor_core::{
    CpuPipeline, ExportSettings, NEURAL_FALLBACK_DEMOSAIC, PlannedExport, RenderOptions,
    StartingWhiteBalance, estimate_noise_profile, export_image, paths_refer_to_same_file,
    starting_recipe,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::EditRecipe;
use rohditor_gpu::{ExportBackend, ExportRender, FallbackExporter};
use rohditor_raw::RawDecoder;

use super::{
    BatchEvent, BatchStage, BatchSummary, FileOutcome, FileReport, Processor, RecipeOrigin,
    RecipeSource,
};
use crate::persistence;

/// Why one photo did not produce a file.
enum Stop {
    Cancelled,
    Failed(String),
}

impl Stop {
    fn failed(context: &str, error: impl std::fmt::Display) -> Self {
        Self::Failed(format!("{context}: {error}"))
    }
}

pub(super) struct BatchRunner {
    decoder: Arc<dyn RawDecoder>,
    pipeline: CpuPipeline,
    /// Kept for the whole batch, so the GPU device is created once.
    exporter: FallbackExporter,
    settings: ExportSettings,
    recipe: RecipeSource,
    render_options: RenderOptions,
    backend: ExportBackend,
}

impl BatchRunner {
    pub(super) fn new(
        decoder: Arc<dyn RawDecoder>,
        pipeline: CpuPipeline,
        settings: ExportSettings,
        recipe: RecipeSource,
        render_options: RenderOptions,
        backend: ExportBackend,
    ) -> Self {
        Self {
            decoder,
            pipeline,
            exporter: FallbackExporter::default(),
            settings,
            recipe,
            render_options,
            backend,
        }
    }

    /// Export every source to its planned destination, reporting through
    /// `emit`. `plans[i]` is the destination of `sources[i]`.
    pub(super) fn run(
        mut self,
        sources: Vec<PathBuf>,
        plans: Vec<Result<PlannedExport, String>>,
        cancel: &AtomicBool,
        emit: &mut dyn FnMut(BatchEvent),
    ) -> BatchSummary {
        let total = sources.len();
        let mut files = Vec::with_capacity(total);
        let mut cancelled = false;
        for (index, (source, plan)) in sources.into_iter().zip(plans).enumerate() {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            emit(BatchEvent::FileStarted {
                index,
                total,
                source: source.clone(),
            });
            let outcome = self.export_one(&source, plan, cancel, &mut |stage| {
                emit(BatchEvent::FileProgress { index, stage });
            });
            let report = FileReport { source, outcome };
            cancelled |= report.outcome == FileOutcome::Cancelled;
            files.push(report.clone());
            emit(BatchEvent::FileFinished { index, report });
            if cancelled {
                break;
            }
        }
        let summary = BatchSummary {
            total,
            files,
            cancelled,
        };
        emit(BatchEvent::Finished(summary.clone()));
        summary
    }

    /// One photo. A panic is a failure of this photo only; the GPU device is
    /// dropped because it may be in an unknown state.
    fn export_one(
        &mut self,
        source: &Path,
        plan: Result<PlannedExport, String>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(BatchStage),
    ) -> FileOutcome {
        let destination = match plan {
            Ok(PlannedExport::Write(destination)) => destination,
            Ok(PlannedExport::Skip(destination)) => {
                return FileOutcome::SkippedExisting { destination };
            }
            Err(reason) => return FileOutcome::Failed { reason },
        };
        let started = Instant::now();
        let result = catch_unwind(AssertUnwindSafe(|| {
            self.develop_and_write(source, &destination, cancel, progress)
        }))
        .unwrap_or_else(|payload| {
            self.exporter.reset();
            Err(Stop::failed("export panicked", panic_message(&*payload)))
        });
        match result {
            Ok((report, recipe, processor)) => FileOutcome::Exported {
                destination,
                report,
                recipe,
                processor,
                elapsed: started.elapsed(),
            },
            Err(Stop::Cancelled) => FileOutcome::Cancelled,
            Err(Stop::Failed(reason)) => FileOutcome::Failed { reason },
        }
    }

    fn develop_and_write(
        &mut self,
        source: &Path,
        destination: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(BatchStage),
    ) -> Result<(rohditor_core::ExportReport, RecipeOrigin, Processor), Stop> {
        let running = || {
            if cancel.load(Ordering::Relaxed) {
                Err(Stop::Cancelled)
            } else {
                Ok(())
            }
        };
        if paths_refer_to_same_file(source, destination).unwrap_or(false) {
            return Err(Stop::Failed(
                "refusing to replace the source RAW".to_owned(),
            ));
        }

        progress(BatchStage::Decoding);
        let frame = self
            .decoder
            .decode(source)
            .map_err(|error| Stop::failed("could not decode the RAW", error))?;
        running()?;

        let (recipe, origin) = match &self.recipe {
            RecipeSource::Fixed(recipe) => ((**recipe).clone(), RecipeOrigin::Fixed),
            // A sidecar that exists but cannot be used is a failure, never a
            // silent fall back to defaults that would discard the user's edits.
            RecipeSource::Sidecar => match persistence::load_recipe(source)
                .map_err(|error| Stop::failed("could not load the recipe", error))?
            {
                Some(recipe) => (recipe, RecipeOrigin::Saved),
                None => {
                    progress(BatchStage::EstimatingNoise);
                    (self.default_recipe(&frame), RecipeOrigin::Default)
                }
            },
        };
        running()?;

        progress(BatchStage::Developing);
        let rendered = self
            .exporter
            .render(
                self.backend,
                &self.pipeline,
                &frame,
                &recipe,
                self.render_options,
                self.settings.format.bit_depth(),
                self.settings.dithering,
                self.settings.size,
                self.settings.sharpening,
                |error| tracing::warn!(%error, "GPU export failed; using CPU reference"),
            )
            .map_err(|error| Stop::failed("could not develop the photo", error))?;
        let processor = match &rendered {
            ExportRender::Gpu { .. } => Processor::Gpu,
            ExportRender::Cpu { gpu_error, .. } => Processor::Cpu {
                gpu_error: gpu_error.clone(),
            },
        };
        let image = rendered.into_image();
        // Last chance to stop without touching the destination.
        running()?;

        progress(BatchStage::Encoding);
        let report = export_image(destination, &image, &frame.info, self.settings)
            .map_err(|error| Stop::failed("could not write the file", error))?;
        Ok((report, origin, processor))
    }

    /// The recipe a newly opened photo without a sidecar starts from, so that
    /// exporting an unedited photo gives what the editor shows for it.
    ///
    /// The white balance stays As Shot, which the renderer resolves from the
    /// file (the editor shows the same balance as Temperature/Tint sliders).
    fn default_recipe(&self, frame: &rohditor_raw::RawFrame) -> EditRecipe {
        // The profile describes the sensor noise the classic filters see, so
        // the neural demosaic is not needed (or wanted) for it.
        let options = RenderOptions {
            demosaic: match self.render_options.demosaic {
                DemosaicAlgorithm::Neural => NEURAL_FALLBACK_DEMOSAIC,
                demosaic => demosaic,
            },
            ..self.render_options
        };
        let profile =
            estimate_noise_profile(&self.pipeline, frame, &EditRecipe::default(), options)
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "noise estimate failed; noise reduction stays off");
                    None
                });
        starting_recipe(StartingWhiteBalance::AsShot, profile.as_ref())
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic payload")
}
