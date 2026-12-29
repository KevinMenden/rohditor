//! Export many photos one after another, each with its saved recipe.
//!
//! A batch is UI-free: a frontend builds a [`BatchRequest`], starts a
//! [`BatchExport`] and polls its [`BatchEvent`]s (it is woken through the same
//! [`WakeFn`] as the other workers).
//!
//! * Photos are developed strictly in order on one background thread, which
//!   keeps a single [`rohditor_gpu::FallbackExporter`] for the whole batch so
//!   the GPU device and its buffers are reused.
//! * A developed photo is encoded and written on a second thread while the
//!   next one develops. So at most one developed image is held next to the
//!   photo being developed, and only when both fit within
//!   [`rohditor_core::CPU_WORKING_SET_LIMIT_BYTES`]; otherwise the next photo
//!   waits for the file. The events still come in photo order: those of a
//!   photo wait until the one before it is finished.
//! * Output paths are planned up front with [`rohditor_core::BatchPlanner`], so
//!   a photo's sequence number depends only on its position and two photos
//!   never write the same file. A file that someone else creates after the
//!   planning is never replaced (unless the policy is `Overwrite`): that one
//!   photo fails with "already exists" and the batch carries on.
//! * A photo that fails (corrupt RAW, unreadable sidecar, write error, even a
//!   panic) is reported and the batch carries on.
//! * [`BatchExport::cancel`] stops before the next stage of the current photo.
//!   A file that is already being written is finished (unless a plugin encodes
//!   it), and the photo developed next to it is dropped. The output is only
//!   written at the very end, transactionally, so no partial file is left
//!   behind.
//!
//! The batch runs on its own thread, not the single-photo export worker, so a
//! long batch never blocks an interactive export or the previews.

mod naming;
mod reporter;
pub(crate) mod runner;
#[cfg(test)]
pub(crate) mod tests;
mod writer;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use rohditor_core::{
    BatchPlanner, CpuPipeline, DemosaicWarning, ExportError, ExportNaming, ExportReport,
    ExportSettings, NamingError, PhotoNameInfo, PlannedExport, PluginSet, RenderOptions,
};
use rohditor_edit::{EditError, EditRecipe};
use rohditor_gpu::ExportBackend;
use rohditor_neural::Upscaler;
use rohditor_raw::RawDecoder;
use thiserror::Error;

use crate::camera_look_cache::CameraLookCache;
use crate::export_metadata::ExportCredits;
use crate::export_processor::Processor;
use crate::luts::{LutStore, LutWarning};
use crate::noise_cache::NoiseCache;
use crate::wake::WakeFn;
pub use naming::{BatchNaming, DEFAULT_TEMPLATE, photo_info, photo_info_for};
use runner::BatchRunner;

/// What to export and how.
#[derive(Debug, Clone)]
pub struct BatchRequest {
    /// The photos, in export order. Fill in the capture date and camera when
    /// known (they feed the `{date}` and `{camera}` name tokens); a bare
    /// [`PhotoNameInfo::from_path`] is enough otherwise.
    pub photos: Vec<PhotoNameInfo>,
    pub settings: ExportSettings,
    /// File names, destination folder and collision policy. Its collision
    /// policy replaces the one in `settings`, so the two can never disagree.
    pub naming: ExportNaming,
    /// Their demosaic is the default for photos whose edit names no method.
    pub render_options: RenderOptions,
    /// Develop every photo with the demosaic of `render_options`, even one whose edit names a
    /// method.
    pub ignore_recipe_demosaic: bool,
    /// Which processor renders; the GPU may fall back to the CPU, unless it
    /// is required.
    pub backend: ExportBackend,
    pub recipe: RecipeSource,
    /// Where noise estimates are kept: a photo without a sidecar that was opened (or exported)
    /// before is not profiled again. `None` profiles every such photo.
    pub noise_cache: Option<NoiseCache>,
    /// Where fitted camera looks are kept: a photo that was opened (or exported) before is not
    /// fitted again. `None` fits every photo whose edit holds no look.
    pub camera_look_cache: Option<CameraLookCache>,
    /// Pre-loaded AI upscaler matching `settings.upscale`, if upscaling is enabled.
    pub upscaler: Option<Arc<Upscaler>>,
    /// The creator and copyright of photos whose sidecars name none.
    pub credits: ExportCredits,
    /// The installed LUTs, which recipes refer to.
    pub luts: LutStore,
}

/// Where each photo's recipe comes from.
#[derive(Debug, Clone, Default)]
pub enum RecipeSource {
    /// Each photo's own sidecar, or the defaults of a newly opened photo when
    /// it has none.
    #[default]
    Sidecar,
    /// The same recipe for every photo, ignoring sidecars.
    Fixed(Box<EditRecipe>),
}

/// Why a batch could not start.
#[derive(Debug, Error)]
pub enum BatchError {
    #[error("there are no photos to export")]
    NoPhotos,
    #[error(transparent)]
    Settings(#[from] ExportError),
    #[error("upscaler configuration is invalid: {0}")]
    Upscaler(String),
    #[error("the recipe for the batch is invalid: {0}")]
    Recipe(#[source] EditError),
    #[error(transparent)]
    Naming(#[from] NamingError),
    #[error("could not start the batch export thread: {0}")]
    Thread(#[source] std::io::Error),
}

/// The step the current photo is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchStage {
    Decoding,
    /// A photo without a saved recipe is profiled for its default noise
    /// reduction, which needs a full-resolution demosaic.
    EstimatingNoise,
    Developing,
    Upscaling,
    Encoding,
}

/// Where the photo's recipe came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecipeOrigin {
    /// The photo's saved sidecar.
    Saved,
    /// The photo has no sidecar: the defaults a newly opened photo starts from.
    Default,
    /// The recipe the whole batch was asked to use.
    Fixed,
}

/// The result for one photo.
#[derive(Debug, Clone, PartialEq)]
pub enum FileOutcome {
    Exported {
        destination: PathBuf,
        report: ExportReport,
        recipe: RecipeOrigin,
        /// The exact recipe used, so frontends can explain unavailable plugin edits.
        edit_recipe: Box<rohditor_edit::EditRecipe>,
        processor: Processor,
        /// From the start of the photo to its finished file. Photos overlap, so these add up to
        /// more than the time of the batch.
        elapsed: Duration,
        /// Set when the photo was exported without the LUT of its recipe.
        lut_warning: Option<LutWarning>,
        /// Set when the photo was developed with another demosaic than its recipe asks for.
        demosaic_warning: Option<DemosaicWarning>,
    },
    /// The destination exists and the collision policy is to skip.
    SkippedExisting {
        destination: PathBuf,
    },
    Failed {
        reason: String,
    },
    /// The batch was cancelled while this photo was being exported.
    Cancelled,
}

/// One photo of the batch and what happened to it.
#[derive(Debug, Clone, PartialEq)]
pub struct FileReport {
    pub source: PathBuf,
    pub outcome: FileOutcome,
}

/// Progress of a batch, in order. `index` is the photo's position in the
/// request.
#[derive(Debug, Clone, PartialEq)]
pub enum BatchEvent {
    FileStarted {
        index: usize,
        total: usize,
        source: PathBuf,
    },
    FileProgress {
        index: usize,
        stage: BatchStage,
    },
    FileFinished {
        index: usize,
        report: FileReport,
    },
    /// Always the last event.
    Finished(BatchSummary),
}

/// How a batch ended.
#[derive(Debug, Clone, PartialEq)]
pub struct BatchSummary {
    /// The photos in the request.
    pub total: usize,
    /// One entry per photo that was started, in order.
    pub files: Vec<FileReport>,
    pub cancelled: bool,
}

impl BatchSummary {
    pub fn exported(&self) -> usize {
        self.count(|outcome| matches!(outcome, FileOutcome::Exported { .. }))
    }

    pub fn skipped(&self) -> usize {
        self.count(|outcome| matches!(outcome, FileOutcome::SkippedExisting { .. }))
    }

    pub fn failed(&self) -> usize {
        self.count(|outcome| matches!(outcome, FileOutcome::Failed { .. }))
    }

    /// Photos that were never reached because of a cancel, including the one
    /// that was interrupted.
    pub fn not_exported_after_cancel(&self) -> usize {
        self.total - self.files.len()
            + self.count(|outcome| matches!(outcome, FileOutcome::Cancelled))
    }

    fn count(&self, matches: impl Fn(&FileOutcome) -> bool) -> usize {
        self.files
            .iter()
            .filter(|file| matches(&file.outcome))
            .count()
    }
}

/// Watches over the files of a batch whose destinations the caller planned. Called on the thread
/// that writes them; an error makes the photo at `index` a failed one.
pub(crate) trait FileGuard: Send + Sync {
    /// Before the file at `path` is replaced ([`PlannedExport::Replace`]). An error leaves it as
    /// it is.
    fn before_replacing(&self, index: usize, path: &Path) -> Result<(), String>;

    /// As soon as the file at `path` is written, which an error does not undo.
    fn written(&self, index: usize, path: &Path) -> Result<(), String>;
}

/// A request with its settings checked and every output path planned.
struct Prepared {
    settings: ExportSettings,
    recipe: RecipeSource,
    sources: Vec<rohditor_sidecar::PhotoId>,
    /// `plans[i]` is where `sources[i]` goes, or why that cannot be decided.
    plans: Vec<Result<PlannedExport, String>>,
}

impl Prepared {
    fn new(request: &BatchRequest, plugins: &PluginSet) -> Result<Self, BatchError> {
        let settings = Self::check(request, plugins)?;
        let mut planner = BatchPlanner::new(request.naming.clone(), &settings.format)?;
        let plans = request
            .photos
            .iter()
            .map(|photo| planner.plan(photo).map_err(|error| error.to_string()))
            .collect();
        Ok(Self::with_plans(request, settings, plans))
    }

    /// The settings to export with, if the request can be run.
    fn check(request: &BatchRequest, plugins: &PluginSet) -> Result<ExportSettings, BatchError> {
        if request.photos.is_empty() {
            return Err(BatchError::NoPhotos);
        }
        let mut settings = request.settings.clone();
        settings.collision = request.naming.collision;
        settings.validate()?;
        plugins.check_format(&settings.format)?;
        match (settings.upscale, request.upscaler.as_ref()) {
            (None, None) => {}
            (Some(factor), None) => {
                return Err(BatchError::Upscaler(format!(
                    "AI upscaling ({factor}) requested without a loaded upscaler"
                )));
            }
            (None, Some(_)) => {
                return Err(BatchError::Upscaler(
                    "upscaler model supplied when upscaling is disabled".to_owned(),
                ));
            }
            (Some(requested), Some(upscaler)) if upscaler.factor() != requested => {
                return Err(BatchError::Upscaler(format!(
                    "loaded upscaler is {} but {requested} was requested",
                    upscaler.factor()
                )));
            }
            (Some(_), Some(_)) => {}
        }
        if let RecipeSource::Fixed(recipe) = &request.recipe {
            recipe.validate().map_err(BatchError::Recipe)?;
        }
        Ok(settings)
    }

    fn with_plans(
        request: &BatchRequest,
        settings: ExportSettings,
        plans: Vec<Result<PlannedExport, String>>,
    ) -> Self {
        let sources = request
            .photos
            .iter()
            .map(|photo| rohditor_sidecar::PhotoId {
                path: photo.source.clone(),
                copy: photo.copy,
            })
            .collect();
        Self {
            settings,
            recipe: request.recipe.clone(),
            sources,
            plans,
        }
    }
}

/// A running batch. Dropping it cancels the batch; the thread ends after the
/// stage it is in.
pub struct BatchExport {
    events: mpsc::Receiver<BatchEvent>,
    cancel: Arc<AtomicBool>,
}

impl BatchExport {
    /// Plan the output paths and start exporting in the background.
    ///
    /// `pipeline` and `decoder` are the same ones an interactive session uses
    /// (the pipeline carries the lens database and the neural demosaicer).
    pub fn start(
        request: BatchRequest,
        pipeline: CpuPipeline,
        decoder: Arc<dyn RawDecoder>,
        wake: WakeFn,
    ) -> Result<Self, BatchError> {
        let prepared = Prepared::new(&request, pipeline.plugins())?;
        Self::run(request, prepared, None, pipeline, decoder, wake)
    }

    /// As [`Self::start`], but the caller has planned where each photo goes, one plan per photo
    /// of the request. `guard` hears of every file.
    pub(crate) fn start_planned(
        request: BatchRequest,
        plans: Vec<Result<PlannedExport, String>>,
        guard: Box<dyn FileGuard>,
        pipeline: CpuPipeline,
        decoder: Arc<dyn RawDecoder>,
        wake: WakeFn,
    ) -> Result<Self, BatchError> {
        let settings = Prepared::check(&request, pipeline.plugins())?;
        let prepared = Prepared::with_plans(&request, settings, plans);
        Self::run(request, prepared, Some(guard), pipeline, decoder, wake)
    }

    fn run(
        request: BatchRequest,
        prepared: Prepared,
        guard: Option<Box<dyn FileGuard>>,
        pipeline: CpuPipeline,
        decoder: Arc<dyn RawDecoder>,
        wake: WakeFn,
    ) -> Result<Self, BatchError> {
        let Prepared {
            settings,
            recipe,
            sources,
            plans,
        } = prepared;

        let (sender, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let runner = BatchRunner::new(
            decoder,
            pipeline,
            settings,
            recipe,
            request.render_options,
            request.ignore_recipe_demosaic,
            request.backend,
            request.noise_cache.clone(),
            request.camera_look_cache.clone(),
            request.upscaler,
            request.credits,
            request.luts,
        )
        .with_guard(guard);
        let cancelled = Arc::clone(&cancel);
        thread::Builder::new()
            .name("rohditor-batch-export".to_owned())
            .spawn(move || {
                runner.run(sources, plans, &cancelled, &mut |event| {
                    // The receiver is gone when the handle was dropped.
                    if sender.send(event).is_ok() {
                        wake();
                    }
                });
            })
            .map_err(BatchError::Thread)?;
        Ok(Self { events, cancel })
    }

    /// Stop after the stage of the current photo. The batch still ends with
    /// [`BatchEvent::Finished`].
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn try_events(&self) -> impl Iterator<Item = BatchEvent> + '_ {
        self.events.try_iter()
    }
}

impl Drop for BatchExport {
    fn drop(&mut self) {
        self.cancel();
    }
}
