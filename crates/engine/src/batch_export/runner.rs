//! The sequential loop of a batch, free of threads so tests can drive it.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rohditor_core::{
    CancellationToken, CpuPipeline, DescriptiveMetadata, ExportError, ExportReport, ExportSettings,
    ExportSource, PipelineError, PlannedExport, RenderOptions, StartingWhiteBalance,
    export_gain_map_image, export_image_with_plugins, paths_refer_to_same_file, starting_recipe,
};
use rohditor_edit::{EditRecipe, RenderingProfileSelection};
use rohditor_gpu::{ExportBackend, ExportRenderError, ExportRequest, FallbackExporter};
use rohditor_neural::Upscaler;
use rohditor_raw::{RawDecoder, RawFrame, RawSession};

use super::{
    BatchEvent, BatchStage, BatchSummary, FileOutcome, FileReport, Processor, RecipeOrigin,
    RecipeSource,
};
use crate::camera_look::camera_look;
use crate::camera_look_cache::CameraLookCache;
use crate::export_metadata::{ExportCredits, descriptive_metadata};
use crate::gain_map_export::{gain_map_headroom, render_gain_map};
use crate::luts::{LutStore, LutWarning};
use crate::noise_cache::{NoiseCache, noise_profile};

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
    noise_cache: Option<NoiseCache>,
    camera_look_cache: Option<CameraLookCache>,
    upscaler: Option<Arc<Upscaler>>,
    credits: ExportCredits,
    luts: LutStore,
}

/// A photo that was written.
struct Written {
    report: ExportReport,
    recipe: RecipeOrigin,
    edit_recipe: EditRecipe,
    processor: Processor,
    lut_warning: Option<LutWarning>,
}

impl BatchRunner {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        decoder: Arc<dyn RawDecoder>,
        pipeline: CpuPipeline,
        settings: ExportSettings,
        recipe: RecipeSource,
        render_options: RenderOptions,
        backend: ExportBackend,
        noise_cache: Option<NoiseCache>,
        camera_look_cache: Option<CameraLookCache>,
        upscaler: Option<Arc<Upscaler>>,
        credits: ExportCredits,
        luts: LutStore,
    ) -> Self {
        Self {
            decoder,
            pipeline,
            exporter: FallbackExporter::default(),
            settings,
            recipe,
            render_options,
            backend,
            noise_cache,
            camera_look_cache,
            upscaler,
            credits,
            luts,
        }
    }

    /// Export every source to its planned destination, reporting through
    /// `emit`. `plans[i]` is the destination of `sources[i]`.
    pub(super) fn run(
        mut self,
        sources: Vec<rohditor_sidecar::PhotoId>,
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
                source: source.path().to_path_buf(),
            });
            let outcome = self.export_one(&source, plan, cancel, &mut |stage| {
                emit(BatchEvent::FileProgress { index, stage });
            });
            let report = FileReport {
                source: source.path().to_path_buf(),
                outcome,
            };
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
        source: &rohditor_sidecar::PhotoId,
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
            Ok(written) => FileOutcome::Exported {
                destination,
                report: written.report,
                recipe: written.recipe,
                edit_recipe: Box::new(written.edit_recipe),
                processor: written.processor,
                elapsed: started.elapsed(),
                lut_warning: written.lut_warning,
            },
            Err(Stop::Cancelled) => FileOutcome::Cancelled,
            Err(Stop::Failed(reason)) => FileOutcome::Failed { reason },
        }
    }

    fn develop_and_write(
        &mut self,
        source: &rohditor_sidecar::PhotoId,
        destination: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(BatchStage),
    ) -> Result<Written, Stop> {
        let running = || {
            if cancel.load(Ordering::Relaxed) {
                Err(Stop::Cancelled)
            } else {
                Ok(())
            }
        };
        if paths_refer_to_same_file(source.path(), destination).unwrap_or(false) {
            return Err(Stop::Failed(
                "refusing to replace the source RAW".to_owned(),
            ));
        }

        // A plugin that faulted on an earlier photo is off now; say so before developing.
        (self.pipeline.plugins())
            .check_format(&self.settings.format)
            .map_err(|error| Stop::Failed(error.to_string()))?;

        progress(BatchStage::Decoding);
        let mut session = (self.decoder.open(source.path()))
            .map_err(|error| Stop::failed("could not decode the RAW", error))?;
        let frame =
            (session.decode()).map_err(|error| Stop::failed("could not decode the RAW", error))?;
        running()?;

        let (mut recipe, origin) = match &self.recipe {
            RecipeSource::Fixed(recipe) => ((**recipe).clone(), RecipeOrigin::Fixed),
            // A sidecar that exists but cannot be used is a failure, never a
            // silent fall back to defaults that would discard the user's edits.
            RecipeSource::Sidecar => match rohditor_sidecar::load_recipe(source)
                .map_err(|error| Stop::failed("could not load the recipe", error))?
            {
                Some(recipe) => (recipe, RecipeOrigin::Saved),
                None => {
                    progress(BatchStage::EstimatingNoise);
                    (
                        self.default_recipe(source.path(), &frame),
                        RecipeOrigin::Default,
                    )
                }
            },
        };
        // Read before the slow part, so a sidecar that cannot be used fails at once.
        let descriptive = self.descriptive_metadata(source)?;
        let export_source = ExportSource {
            info: &frame.info,
            descriptive: descriptive.as_ref(),
        };
        running()?;

        progress(BatchStage::Developing);
        if origin != RecipeOrigin::Fixed {
            self.fit_missing_look(source.path(), session.as_mut(), &frame, &mut recipe);
            running()?;
        }
        drop(session);
        let (luts, lut_warning) = self.luts.load_for(&recipe);
        let pipeline = self.pipeline.clone().with_luts(luts);
        let request = ExportRequest {
            backend: self.backend,
            pipeline: &pipeline,
            frame: &frame,
            recipe: &recipe,
            options: self.render_options,
            settings: &self.settings,
        };
        if let Some(headroom_stops) = gain_map_headroom(&self.settings) {
            let (image, processor) = render_gain_map(
                &mut self.exporter,
                request,
                headroom_stops,
                |error| tracing::warn!(%error, "GPU HDR export failed; using CPU reference"),
            )
            .map_err(|error| match error {
                ExportRenderError::Cpu(PipelineError::Cancelled) => Stop::Cancelled,
                other => Stop::failed("could not develop the photo", other),
            })?;
            // The HDR render cannot be cancelled part way; stop before touching the destination.
            running()?;
            progress(BatchStage::Encoding);
            let report = export_gain_map_image(destination, &image, export_source, &self.settings)
                .map_err(|error| Stop::failed("could not write the file", error))?;
            return Ok(Written {
                report,
                recipe: origin,
                edit_recipe: recipe,
                processor,
                lut_warning,
            });
        }
        let rendered = self
            .exporter
            .render_with_upscale(
                request,
                self.upscaler.as_deref(),
                &|| cancel.load(Ordering::Relaxed),
                |error| tracing::warn!(%error, "GPU export failed; using CPU reference"),
                || progress(BatchStage::Upscaling),
            )
            .map_err(|error| match error {
                ExportRenderError::Cpu(PipelineError::Cancelled) => Stop::Cancelled,
                other => Stop::failed("could not develop the photo", other),
            })?;
        let processor = Processor::from(&rendered);
        let image = rendered.into_image();
        // Last chance to stop without touching the destination.
        running()?;

        progress(BatchStage::Encoding);
        let report = export_image_with_plugins(
            destination,
            &image,
            export_source,
            &self.settings,
            pipeline.plugins(),
            &|| cancel.load(Ordering::Relaxed),
        )
        .map_err(|error| match error {
            ExportError::Cancelled => Stop::Cancelled,
            error => Stop::failed("could not write the file", error),
        })?;
        Ok(Written {
            report,
            recipe: origin,
            edit_recipe: recipe,
            processor,
            lut_warning,
        })
    }

    /// What the file will say about the photo. A fixed recipe is for exporting whatever the
    /// sidecars hold, so there a broken one only costs the photo its own words.
    fn descriptive_metadata(
        &self,
        source: &rohditor_sidecar::PhotoId,
    ) -> Result<Option<DescriptiveMetadata>, Stop> {
        match descriptive_metadata(source, &self.credits, &self.settings) {
            Err(error) if matches!(self.recipe, RecipeSource::Fixed(_)) => {
                tracing::warn!(%error, "exporting without the photo's title and keywords");
                Ok(Some(self.credits.to_descriptive()))
            }
            result => {
                result.map_err(|error| Stop::failed("could not load the title and keywords", error))
            }
        }
    }

    /// The recipe a newly opened photo without a sidecar starts from, so that
    /// exporting an unedited photo gives what the editor shows for it. Its camera look is still
    /// missing, see [`Self::fit_missing_look`].
    ///
    /// The white balance stays As Shot, which the renderer resolves from the
    /// file (the editor shows the same balance as Temperature/Tint sliders).
    ///
    /// The noise estimate comes from the noise cache when the photo was profiled before, and
    /// goes into it otherwise.
    pub(super) fn default_recipe(&self, source: &Path, frame: &RawFrame) -> EditRecipe {
        let profile = noise_profile(
            self.noise_cache.as_ref(),
            &self.pipeline,
            source,
            frame,
            self.render_options,
        );
        starting_recipe(StartingWhiteBalance::AsShot, profile.as_ref())
    }

    /// Fit the camera look of a photo whose recipe wants one and does not hold it, as opening
    /// the photo in the editor does. That is every unedited photo, and an edit saved before its
    /// fit was done. The look comes from the camera look cache when the photo was fitted before,
    /// and goes into it otherwise. A failed fit leaves the typical camera look.
    pub(super) fn fit_missing_look(
        &self,
        source: &Path,
        session: &mut dyn RawSession,
        frame: &RawFrame,
        recipe: &mut EditRecipe,
    ) {
        let matched = matches!(
            recipe.rendering.profile,
            RenderingProfileSelection::RohditorMatched { .. }
        );
        if !matched || recipe.rendering.camera_tone.is_some() {
            return;
        }
        let camera_profile = &recipe.color.camera_profile;
        let entry = (self.camera_look_cache.as_ref())
            .and_then(|cache| cache.entry(source, &frame.info, camera_profile));
        match camera_look(
            entry.as_ref(),
            &self.pipeline,
            frame,
            || session.embedded_preview(),
            camera_profile,
            &CancellationToken::new(),
        ) {
            Ok(look) => look.store_in(&mut recipe.rendering),
            Err(error) => tracing::warn!(%error, "exporting with the typical camera look"),
        }
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic payload")
}
