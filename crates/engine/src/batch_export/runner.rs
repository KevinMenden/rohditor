//! The loop of a batch: develops one photo after another and hands each to the [`Writer`]. It runs
//! on the thread of its caller, so tests can drive it.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Instant;

use rohditor_core::{
    CancellationToken, CpuPipeline, DescriptiveMetadata, ExportSettings, PipelineError,
    PlannedExport, RenderOptions, StartingWhiteBalance, paths_refer_to_same_file, starting_recipe,
};
use rohditor_edit::EditRecipe;
use rohditor_gpu::{ExportBackend, ExportRenderError, ExportRequest, FallbackExporter};
use rohditor_neural::Upscaler;
use rohditor_raw::{RawDecoder, RawFrame, RawSession};

use super::reporter::Reporter;
use super::writer::{DevelopedImage, DevelopedPhoto, WriteContext, Writer};
use super::{
    BatchEvent, BatchStage, BatchSummary, FileGuard, FileOutcome, FileReport, Processor,
    RecipeOrigin, RecipeSource,
};
use crate::camera_look::fit_missing_look;
use crate::camera_look_cache::CameraLookCache;
use crate::export_metadata::{ExportCredits, descriptive_metadata};
use crate::gain_map_export::{gain_map_headroom, render_gain_map};
use crate::luts::LutStore;
use crate::noise_cache::{NoiseCache, noise_profile};

/// Why one photo did not produce a file.
pub(super) enum Stop {
    Cancelled,
    /// The destination exists and the collision policy is to skip.
    Skipped(PathBuf),
    Failed(String),
}

impl Stop {
    pub(super) fn failed(context: &str, error: impl std::fmt::Display) -> Self {
        Self::Failed(format!("{context}: {error}"))
    }
}

impl From<Stop> for FileOutcome {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Cancelled => Self::Cancelled,
            Stop::Skipped(destination) => Self::SkippedExisting { destination },
            Stop::Failed(reason) => Self::Failed { reason },
        }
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
    /// See [`super::BatchRequest::ignore_recipe_demosaic`].
    ignore_recipe_demosaic: bool,
    backend: ExportBackend,
    noise_cache: Option<NoiseCache>,
    camera_look_cache: Option<CameraLookCache>,
    upscaler: Option<Arc<Upscaler>>,
    credits: ExportCredits,
    luts: LutStore,
    guard: Option<Box<dyn FileGuard>>,
}

impl BatchRunner {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        decoder: Arc<dyn RawDecoder>,
        pipeline: CpuPipeline,
        settings: ExportSettings,
        recipe: RecipeSource,
        render_options: RenderOptions,
        ignore_recipe_demosaic: bool,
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
            ignore_recipe_demosaic,
            backend,
            noise_cache,
            camera_look_cache,
            upscaler,
            credits,
            luts,
            guard: None,
        }
    }

    pub(super) fn with_guard(mut self, guard: Option<Box<dyn FileGuard>>) -> Self {
        self.guard = guard;
        self
    }

    /// Export every source to its planned destination, reporting through
    /// `emit`. `plans[i]` is the destination of `sources[i]`.
    ///
    /// A photo is encoded and written while the next one develops, but the events come as if the
    /// photos ran one after another.
    pub(super) fn run(
        mut self,
        sources: Vec<rohditor_sidecar::PhotoId>,
        plans: Vec<Result<PlannedExport, String>>,
        cancel: &AtomicBool,
        emit: &mut (dyn FnMut(BatchEvent) + Send),
    ) -> BatchSummary {
        let total = sources.len();
        let reporter = Reporter::new(emit, cancel);
        let (settings, plugins) = (self.settings.clone(), self.pipeline.plugins().clone());
        let guard = self.guard.take();
        let context = WriteContext {
            settings: &settings,
            plugins: &plugins,
            cancel,
            reporter: &reporter,
            guard: guard.as_deref(),
        };
        // Ends when the last photo is written.
        thread::scope(|scope| {
            let mut writer = Writer::new(scope, &context);
            for (index, (source, plan)) in sources.into_iter().zip(plans).enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let path = source.path().to_path_buf();
                reporter.report(BatchEvent::FileStarted {
                    index,
                    total,
                    source: path.clone(),
                });
                let progress = |stage| reporter.report(BatchEvent::FileProgress { index, stage });
                match self.develop_one(&source, plan, cancel, &mut writer, &progress) {
                    Ok(photo) => {
                        progress(BatchStage::Encoding);
                        writer.start(index, path, photo);
                    }
                    Err(stop) => reporter.report(BatchEvent::FileFinished {
                        index,
                        report: FileReport {
                            source: path,
                            outcome: stop.into(),
                        },
                    }),
                }
            }
        });
        let files = reporter.into_files();
        let cancelled = files.len() < total
            || (files.iter()).any(|file| file.outcome == FileOutcome::Cancelled);
        let summary = BatchSummary {
            total,
            files,
            cancelled,
        };
        emit(BatchEvent::Finished(summary.clone()));
        summary
    }

    /// Develop one photo, and wait until the one before it is written; or say how it ended
    /// without a file. A panic is a failure of this photo only; the GPU device is dropped because
    /// it may be in an unknown state.
    fn develop_one(
        &mut self,
        source: &rohditor_sidecar::PhotoId,
        plan: Result<PlannedExport, String>,
        cancel: &AtomicBool,
        writer: &mut Writer<'_, '_, '_>,
        progress: &dyn Fn(BatchStage),
    ) -> Result<DevelopedPhoto, Stop> {
        let (destination, replace) = match plan {
            Ok(PlannedExport::Write(destination)) => (destination, false),
            Ok(PlannedExport::Replace(destination)) => (destination, true),
            Ok(PlannedExport::Skip(destination)) => {
                return Err(Stop::Skipped(destination));
            }
            Err(reason) => return Err(Stop::Failed(reason)),
        };
        let photo = catch_unwind(AssertUnwindSafe(|| {
            self.develop(source, destination, replace, cancel, writer, progress)
        }))
        .unwrap_or_else(|payload| {
            self.exporter.reset();
            Err(Stop::failed("export panicked", panic_message(&*payload)))
        })?;
        writer.wait();
        // Last chance to stop without touching the destination.
        if cancel.load(Ordering::Relaxed) {
            return Err(Stop::Cancelled);
        }
        Ok(photo)
    }

    fn develop(
        &mut self,
        source: &rohditor_sidecar::PhotoId,
        destination: PathBuf,
        replace: bool,
        cancel: &AtomicBool,
        writer: &mut Writer<'_, '_, '_>,
        progress: &dyn Fn(BatchStage),
    ) -> Result<DevelopedPhoto, Stop> {
        let started = Instant::now();
        let running = || {
            if cancel.load(Ordering::Relaxed) {
                Err(Stop::Cancelled)
            } else {
                Ok(())
            }
        };
        if paths_refer_to_same_file(source.path(), &destination).unwrap_or(false) {
            return Err(Stop::Failed(
                "refusing to replace the source RAW".to_owned(),
            ));
        }

        // A plugin that faulted on an earlier photo is off now; say so before developing.
        self.check_format()?;

        progress(BatchStage::Decoding);
        // The render's log lines do not name the photo, and the one before may still be encoding.
        tracing::info!(file = %source.path().display(), "developing batch photo");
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
                    // The noise estimate develops the photo without noise reduction.
                    let plain = starting_recipe(StartingWhiteBalance::AsShot, None);
                    writer.make_room(self.needed_bytes(&frame, &plain));
                    progress(BatchStage::EstimatingNoise);
                    (
                        self.default_recipe(source.path(), &frame),
                        RecipeOrigin::Default,
                    )
                }
            },
        };
        if self.ignore_recipe_demosaic {
            recipe.demosaic = None;
        }
        // Read before the slow part, so a sidecar that cannot be used fails at once.
        let descriptive = self.descriptive_metadata(source)?;
        running()?;

        writer.make_room(self.needed_bytes(&frame, &recipe));
        // The photo written until now may have turned the plugin off.
        self.check_format()?;
        running()?;
        progress(BatchStage::Developing);
        if origin != RecipeOrigin::Fixed {
            self.fit_missing_look(source.path(), session.as_mut(), &frame, &mut recipe);
            running()?;
        }
        drop(session);
        let (luts, lut_warning) = self.luts.load_for(&recipe);
        let pipeline = self.pipeline.clone().with_luts(luts);
        let demosaic_warning = pipeline.demosaic_warning(&frame, &recipe, self.render_options);
        let request = ExportRequest {
            backend: self.backend,
            pipeline: &pipeline,
            frame: &frame,
            recipe: &recipe,
            options: self.render_options,
            settings: &self.settings,
        };
        let develop_error = |error| match error {
            ExportRenderError::Cpu(PipelineError::Cancelled) => Stop::Cancelled,
            other => Stop::failed("could not develop the photo", other),
        };
        let (image, processor) = if let Some(headroom_stops) = gain_map_headroom(&self.settings) {
            let (image, processor) =
                render_gain_map(&mut self.exporter, request, headroom_stops, |error| {
                    tracing::warn!(%error, "GPU HDR export failed; using CPU reference");
                })
                .map_err(develop_error)?;
            (DevelopedImage::GainMap(image), processor)
        } else {
            let rendered = self
                .exporter
                .render_with_upscale(
                    request,
                    self.upscaler.as_deref(),
                    &|| cancel.load(Ordering::Relaxed),
                    |error| tracing::warn!(%error, "GPU export failed; using CPU reference"),
                    || progress(BatchStage::Upscaling),
                )
                .map_err(develop_error)?;
            let processor = Processor::from(&rendered);
            (DevelopedImage::Display(rendered.into_image()), processor)
        };
        Ok(DevelopedPhoto {
            image,
            info: frame.info,
            descriptive,
            destination,
            replace,
            recipe: origin,
            edit_recipe: recipe,
            processor,
            lut_warning,
            demosaic_warning,
            started,
        })
    }

    fn check_format(&self) -> Result<(), Stop> {
        (self.pipeline.plugins())
            .check_format(&self.settings.format)
            .map_err(|error| Stop::Failed(error.to_string()))
    }

    /// The memory that developing `frame` takes, for [`Writer::make_room`].
    fn needed_bytes(&self, frame: &RawFrame, recipe: &EditRecipe) -> usize {
        // An upscaled image is many times larger and takes far longer to make than to write.
        if self.upscaler.is_some() {
            return usize::MAX;
        }
        // The render itself reports a photo that is not valid or never fits.
        let options = self.pipeline.options_for(recipe, self.render_options);
        self.pipeline
            .export_working_set_bytes(frame, recipe, options, &self.settings)
            .unwrap_or(usize::MAX)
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

    /// [`fit_missing_look`] for a photo of the batch, with the preview from its open `session`.
    pub(super) fn fit_missing_look(
        &self,
        source: &Path,
        session: &mut dyn RawSession,
        frame: &RawFrame,
        recipe: &mut EditRecipe,
    ) {
        fit_missing_look(
            self.camera_look_cache.as_ref(),
            &self.pipeline,
            source,
            frame,
            || session.embedded_preview(),
            recipe,
            &CancellationToken::new(),
        );
    }
}

pub(crate) fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic payload")
}
