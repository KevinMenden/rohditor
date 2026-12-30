//! Publishing: exporting an album to the same folder every time, and only what changed.
//!
//! An album is linked to a folder by its [`PublishTarget`], which its own file holds. What was
//! published is in the target's record, a JSON file in a directory that the application passes in.
//!
//! * [`Publisher::plan`] compares the album with the record: which photos are new, changed, up to
//!   date or missing, and which published files no photo has any more.
//! * [`Publisher::start`] exports the new and changed ones as a [`BatchExport`], with its progress,
//!   cancel and failures. The record is saved after every photo, so a publish that was stopped
//!   goes on where it was.
//! * A photo keeps the file name it was first published under. Only files from the record are
//!   replaced, and only while they are as they were written; for any other file of that name the
//!   photo gets the next free one.
//! * Nothing is deleted.

mod fingerprint;
mod plan;
mod record;
mod stamp;
mod target;
#[cfg(test)]
mod tests;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rohditor_core::{
    BatchPlanner, CollisionPolicy, CpuPipeline, ExportDestination, ExportFolder, ExportNaming,
    FileNameTemplate, NamingError, PhotoNameInfo, PlannedExport, RenderOptions,
};
use rohditor_gpu::ExportBackend;
use rohditor_neural::Upscaler;
use rohditor_raw::RawDecoder;
use rohditor_sidecar::PhotoId;
use thiserror::Error;

use crate::albums::Album;
use crate::batch_export::{
    BatchError, BatchExport, BatchRequest, FileGuard, RecipeSource, photo_info_for,
};
use crate::camera_look_cache::CameraLookCache;
use crate::export_metadata::ExportCredits;
use crate::export_options::ExportOptions;
use crate::export_presets::ExportPresetStore;
use crate::luts::LutStore;
use crate::noise_cache::NoiseCache;
use crate::wake::WakeFn;
use fingerprint::Fingerprinter;
use plan::published_file;
use record::PublishRecord;
use stamp::FileStamp;

pub use plan::{PlannedPhoto, PublishPlan, PublishState, photo_exists};
pub use record::PublishedFile;
pub use target::{PublishTarget, PublishTargetError};

/// Why an album could not be published.
#[derive(Debug, Error)]
pub enum PublishError {
    #[error("the album \"{0}\" is not linked to a folder")]
    NotLinked(String),
    #[error("the export preset \"{0}\" of this album does not exist any more")]
    PresetMissing(String),
    #[error("could not read what was published before: {0}")]
    ReadRecord(#[source] io::Error),
    #[error("could not save what is published: {0}")]
    SaveRecord(#[source] io::Error),
    #[error("could not create the folder {folder}: {source}")]
    CreateFolder {
        folder: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not compare the export settings: {0}")]
    Settings(#[from] serde_json::Error),
    #[error("invalid file name template: {0}")]
    Naming(#[from] NamingError),
    #[error(transparent)]
    Batch(#[from] BatchError),
}

/// How the photos are rendered, as in a [`BatchRequest`].
#[derive(Debug, Clone)]
pub struct PublishRendering {
    pub render_options: RenderOptions,
    pub backend: ExportBackend,
    pub noise_cache: Option<NoiseCache>,
    pub camera_look_cache: Option<CameraLookCache>,
    /// Loaded when [`Publisher::options`] ask for upscaling.
    pub upscaler: Option<Arc<Upscaler>>,
}

/// One album with what it is published with. Its methods read many files, so an interface calls
/// them in the background. Only one publish of an album may run at a time.
pub struct Publisher {
    photos: Vec<PhotoId>,
    target: PublishTarget,
    options: ExportOptions,
    credits: ExportCredits,
    luts: LutStore,
    pipeline: CpuPipeline,
    /// Where the records of all targets are.
    records: PathBuf,
    fingerprints: Arc<Fingerprinter>,
}

impl Publisher {
    /// `records` is the directory of the publish records. `pipeline` renders the photos, with the
    /// plugins and the neural model that are installed.
    ///
    /// # Errors
    ///
    /// Fails when the album has no publish target, or its export preset was deleted.
    pub fn new(
        album: &Album,
        presets: &ExportPresetStore,
        records: &Path,
        credits: ExportCredits,
        luts: LutStore,
        pipeline: CpuPipeline,
    ) -> Result<Self, PublishError> {
        let target = (album.publish_target())
            .ok_or_else(|| PublishError::NotLinked(album.name().to_owned()))?;
        // The naming of the preset is for a batch export; the target has its own.
        let options = (presets.get(target.preset()))
            .ok_or_else(|| PublishError::PresetMissing(target.preset().to_owned()))?
            .choices()
            .options
            .clone();
        let fingerprints =
            Fingerprinter::new(&options, credits.clone(), luts.clone(), pipeline.clone())?;
        Ok(Self {
            photos: album.photos().to_vec(),
            target: target.clone(),
            options,
            credits,
            luts,
            pipeline,
            records: records.to_path_buf(),
            fingerprints: Arc::new(fingerprints),
        })
    }

    /// The export options of the preset.
    #[must_use]
    pub fn options(&self) -> &ExportOptions {
        &self.options
    }

    /// Compare the album with what was published. Changes nothing.
    ///
    /// # Errors
    ///
    /// Fails when the record of earlier publishes cannot be read.
    pub fn plan(&self) -> Result<PublishPlan, PublishError> {
        let mut record = PublishRecord::load(&self.records, self.target.id())
            .map_err(PublishError::ReadRecord)?;
        record.forget_taken_over();
        Ok(PublishPlan::new(
            &self.photos,
            self.target.folder(),
            &self.options.extension(),
            record,
            &self.fingerprints,
        ))
    }

    /// Export the new and changed photos of `plan`, which [`Self::plan`] just made. The events
    /// count only these photos.
    ///
    /// # Errors
    ///
    /// Fails when nothing is to be exported ([`BatchError::NoPhotos`]), when the folder or the
    /// record cannot be written, or when a batch export with these settings could not start.
    pub fn start(
        &self,
        plan: PublishPlan,
        rendering: PublishRendering,
        decoder: Arc<dyn RawDecoder>,
        wake: WakeFn,
    ) -> Result<BatchExport, PublishError> {
        let naming = self.naming()?;
        let exported: Vec<_> = (plan.photos().iter().zip(1..))
            .filter(|(planned, _)| planned.state.is_exported())
            .map(|(planned, position)| {
                let info = photo_info_for(decoder.as_ref(), &planned.photo);
                (planned.clone(), info, position)
            })
            .collect();
        if exported.is_empty() {
            return Err(BatchError::NoPhotos.into());
        }
        let destinations = self.destinations(&naming, &plan.record, &exported)?;
        let folder = self.target.folder();
        std::fs::create_dir_all(folder).map_err(|source| PublishError::CreateFolder {
            folder: folder.to_path_buf(),
            source,
        })?;
        // Find out before the first export, not after it, that the record cannot be saved.
        plan.record.save().map_err(PublishError::SaveRecord)?;

        let (planned, photos): (Vec<_>, Vec<_>) = (exported.into_iter())
            .map(|(planned, info, _)| (planned, info))
            .unzip();
        let request = BatchRequest {
            photos,
            settings: self.options.core(),
            naming,
            render_options: rendering.render_options,
            ignore_recipe_demosaic: false,
            backend: rendering.backend,
            recipe: RecipeSource::Sidecar,
            noise_cache: rendering.noise_cache,
            camera_look_cache: rendering.camera_look_cache,
            upscaler: rendering.upscaler,
            credits: self.credits.clone(),
            luts: self.luts.clone(),
        };
        let recorder = Recorder {
            planned,
            record: Mutex::new(plan.record),
            fingerprints: Arc::clone(&self.fingerprints),
        };
        Ok(BatchExport::start_planned(
            request,
            destinations,
            Box::new(recorder),
            self.pipeline.clone(),
            decoder,
            wake,
        )?)
    }

    fn naming(&self) -> Result<ExportNaming, NamingError> {
        Ok(ExportNaming {
            template: FileNameTemplate::parse(self.target.template())?,
            destination: ExportDestination {
                folder: ExportFolder::Fixed(self.target.folder().to_path_buf()),
                subfolder: None,
            },
            // A file that is not in the record is never replaced.
            collision: CollisionPolicy::AutoRename,
            ..ExportNaming::default()
        })
    }

    /// Where each photo goes. One that was published before keeps its file; the others get a free
    /// name, with their position in the album as the sequence number.
    fn destinations(
        &self,
        naming: &ExportNaming,
        record: &PublishRecord,
        photos: &[(PlannedPhoto, PhotoNameInfo, u64)],
    ) -> Result<Vec<Result<PlannedExport, String>>, NamingError> {
        let mut planner = BatchPlanner::new(naming.clone(), &self.options.core().format)?;
        // Also those that are gone from the folder: their photos get them back.
        for file in record.files() {
            planner.reserve(&file.path);
        }
        let extension = self.options.extension();
        let destinations = photos.iter().map(|(planned, info, position)| {
            let folder = self.target.folder();
            match published_file(record, &planned.photo, folder, &extension) {
                Some(file) if planned.state == PublishState::Changed => {
                    Ok(PlannedExport::Replace(file.path.clone()))
                }
                Some(file) => Ok(PlannedExport::Write(file.path.clone())),
                None => (planner.plan_numbered(info, *position)).map_err(|error| error.to_string()),
            }
        });
        Ok(destinations.collect())
    }
}

/// Keeps the record up to date while a publish runs.
struct Recorder {
    /// The photos of the batch.
    planned: Vec<PlannedPhoto>,
    record: Mutex<PublishRecord>,
    fingerprints: Arc<Fingerprinter>,
}

impl Recorder {
    fn record(&self) -> MutexGuard<'_, PublishRecord> {
        self.record.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl FileGuard for Recorder {
    /// The plan checked this too, but a long publish may get to the photo much later.
    fn before_replacing(&self, _index: usize, path: &Path) -> Result<(), String> {
        let record = self.record();
        let known = record.files().iter().find(|file| file.path == path);
        if known.is_some_and(PublishedFile::is_taken_over) {
            return Err(format!(
                "{} was replaced by another file during the publish; publish again to export \
                 the photo under another name",
                path.display()
            ));
        }
        Ok(())
    }

    fn written(&self, index: usize, path: &Path) -> Result<(), String> {
        let PlannedPhoto {
            photo, fingerprint, ..
        } = &self.planned[index];
        // An edit that was saved since the plan may or may not be in the file.
        let now = self.fingerprints.of(photo).ok();
        let not_saved = |error| PublishError::SaveRecord(error).to_string();
        let stamp = FileStamp::of(path).map_err(not_saved)?;
        let mut record = self.record();
        record.insert(PublishedFile {
            photo: photo.clone(),
            path: path.to_path_buf(),
            fingerprint: now.filter(|now| Some(now) == fingerprint.as_ref()),
            stamp,
        });
        record.save().map_err(not_saved)
    }
}
