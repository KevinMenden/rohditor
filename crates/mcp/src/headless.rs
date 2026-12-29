//! The headless **Photo host**: photos and **Sidecars** on disk, rendered with the CPU pipeline.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use rohditor_core::{CancellationToken, CpuPipeline, RenderOptions};
use rohditor_edit::{AiMaskKind, EditRecipe, RasterMask, WhiteBalance};
use rohditor_engine::batch_export::{
    BatchEvent, BatchExport, BatchRequest, BatchSummary, RecipeSource, photo_info_for,
};
use rohditor_engine::camera_look_cache::CameraLookCache;
use rohditor_engine::export_choices::ExportChoices;
use rohditor_engine::luts::LutStore;
use rohditor_engine::mask_inference::MaskModelProvider;
use rohditor_engine::presets::{PackListing, Preset, PresetStore};
use rohditor_engine::settings;
use rohditor_engine::style_skills::{self, NewStyleSkill, StyleSkill, StyleSkills};
use rohditor_gpu::ExportBackend;
use rohditor_raw::RawDecoder;

use crate::disk::{DiskStore, checkpoint, lock};
use crate::host::{
    ChangedEdits, ExportRequest, HostError, ListedPreset, PhotoEdits, PhotoHost, PhotoListing,
    PhotoRecord, PresetListing, PreviewVariant, RenderedPhoto,
};
use crate::jpeg::fit_long_edge;
use crate::photo_path::photo_path;
use crate::roots::Roots;

/// Serves the RAW files below its root folders. Edits are saved to the photos' sidecars; the
/// RAW files are never written.
pub struct HeadlessHost {
    roots: Roots,
    disk: DiskStore,
    /// The configuration directory whose `presets` folder holds the user's presets; `None`
    /// lists none and saves none.
    config_directory: Option<PathBuf>,
    /// The presets and style skills of the enabled plugins' preset packs.
    packs: PackListing,
    /// Held from reading the presets folder to saving into it, so two saves of one name
    /// cannot both find it free.
    saving_preset: Mutex<()>,
    /// Which processor exports render on: the GPU with CPU fallback unless the user turned
    /// GPU processing off.
    export_backend: ExportBackend,
}

impl HeadlessHost {
    #[must_use]
    pub fn new(roots: Roots, decoder: Arc<dyn RawDecoder>, pipeline: CpuPipeline) -> Self {
        Self {
            roots,
            disk: DiskStore::new(decoder, pipeline, RenderOptions::default()),
            config_directory: None,
            packs: PackListing::default(),
            saving_preset: Mutex::new(()),
            export_backend: ExportBackend::PreferGpu,
        }
    }

    /// Keep fitted camera looks in `cache`, which the editor shares; without it every render of a
    /// photo whose edit holds no look fits it again.
    #[must_use]
    pub fn with_camera_look_cache(mut self, cache: Option<CameraLookCache>) -> Self {
        self.disk = self.disk.with_camera_look_cache(cache);
        self
    }

    /// Make AI masks with the models of `provider`; without it `add_mask` is refused.
    #[must_use]
    pub fn with_mask_models(mut self, provider: Arc<dyn MaskModelProvider>) -> Self {
        self.disk = self.disk.with_mask_models(provider);
        self
    }

    /// Render exports on `backend` instead of the GPU with CPU fallback.
    #[must_use]
    pub const fn with_export_backend(mut self, backend: ExportBackend) -> Self {
        self.export_backend = backend;
        self
    }

    /// Serve the user's presets from `<config_directory>/presets`, where the editor keeps
    /// them, and the presets of `packs`, and render with the LUTs installed there.
    #[must_use]
    pub fn with_presets(mut self, config_directory: Option<PathBuf>, packs: PackListing) -> Self {
        self.disk = self.disk.with_config_directory(config_directory.clone());
        self.config_directory = config_directory;
        self.packs = packs;
        self
    }

    /// The user's presets as they are on disk now: the editor may have saved one since the
    /// last call.
    fn preset_store(&self) -> PresetStore {
        PresetStore::load(self.config_directory.as_deref())
    }
}

impl PhotoHost for HeadlessHost {
    fn list_photos(&self, folder: Option<&Path>) -> Result<PhotoListing, HostError> {
        let folder = match folder {
            Some(folder) => self.roots.resolve(folder)?,
            None => self.roots.first().to_owned(),
        };
        DiskStore::list_folder_filtered(&folder, &self.roots)
    }

    fn photo(&self, photo: &Path) -> Result<PhotoRecord, HostError> {
        let id = self.roots.resolve_photo(photo)?;
        self.disk.photo_record(&id)
    }

    fn auto_tone(
        &self,
        photo: &Path,
        recipe: &EditRecipe,
        cancel: &CancellationToken,
    ) -> Result<Option<EditRecipe>, HostError> {
        let id = self.roots.resolve_photo(photo)?;
        self.disk.auto_tone(&id, None, recipe, cancel)
    }

    fn render(
        &self,
        photo: &Path,
        variant: PreviewVariant,
        max_long_edge: usize,
        cancel: &CancellationToken,
    ) -> Result<RenderedPhoto, HostError> {
        let id = self.roots.resolve_photo(photo)?;
        let mut rendered = match variant {
            PreviewVariant::Camera => RenderedPhoto {
                image: self.disk.camera_preview(id.path())?,
            },
            PreviewVariant::Edited | PreviewVariant::Unedited | PreviewVariant::Mask { .. } => self
                .disk
                .develop(&id, variant, None, max_long_edge, cancel)?,
        };
        // The develop already fits; the camera JPEG and a render that rounds up may not.
        rendered.image = fit_long_edge(rendered.image, max_long_edge).map_err(|error| {
            HostError::failed("could not scale the preview of", id.path(), error)
        })?;
        Ok(rendered)
    }

    fn edits(&self, photo: &Path, cancel: &CancellationToken) -> Result<PhotoEdits, HostError> {
        let id = self.roots.resolve_photo(photo)?;
        self.disk.edits(&id, cancel)
    }

    fn change_recipe(
        &self,
        photo: &Path,
        _label: &str,
        change: &mut dyn FnMut(&PhotoEdits) -> EditRecipe,
        cancel: &CancellationToken,
    ) -> Result<ChangedEdits, HostError> {
        let id = self.roots.resolve_photo(photo)?;
        self.disk.change_recipe_on_disk(&id, change, cancel)
    }

    fn find_ai_mask(
        &self,
        photo: &Path,
        kind: AiMaskKind,
        cancel: &CancellationToken,
    ) -> Result<RasterMask, HostError> {
        let id = self.roots.resolve_photo(photo)?;
        self.disk.find_ai_mask(&id, None, None, kind, cancel)
    }

    fn auto_white_balance(
        &self,
        photo: &Path,
        cancel: &CancellationToken,
    ) -> Result<Option<WhiteBalance>, HostError> {
        let id = self.roots.resolve_photo(photo)?;
        self.disk.auto_white_balance(&id, None, None, cancel)
    }

    fn presets(&self) -> Result<PresetListing, HostError> {
        let store = self.preset_store();
        let saved = store.presets().iter().map(|preset| ListedPreset {
            id: preset.name().to_owned(),
            preset: preset.clone(),
            plugin: None,
        });
        let packed = self.packs.presets.iter().map(|packed| ListedPreset {
            id: packed.key.clone(),
            preset: packed.preset.clone(),
            plugin: Some(packed.plugin_name.clone()),
        });
        Ok(PresetListing {
            presets: saved.chain(packed).collect(),
            warnings: [store.warnings(), &self.packs.warnings].concat(),
        })
    }

    fn style_skills(&self) -> StyleSkills {
        StyleSkills::load(self.config_directory.as_deref()).with_packs(&self.packs.styles)
    }

    fn save_style_skill(&self, skill: &NewStyleSkill) -> Result<StyleSkill, HostError> {
        style_skills::create(self.config_directory.as_deref(), skill)
            .map_err(|reason| HostError::style_not_saved(&skill.name, reason))
    }

    fn save_preset(&self, preset: Preset) -> Result<(), HostError> {
        let _saving = lock(&self.saving_preset);
        let name = preset.name().to_owned();
        (self.preset_store().save(preset)).map_err(|error| HostError::PresetNotSaved {
            name,
            reason: error.to_string(),
        })
    }

    fn export_choices(&self, preset: Option<&str>) -> Result<ExportChoices, HostError> {
        ExportChoices::starting_point(self.config_directory.as_deref(), preset)
            .map_err(|reason| HostError::Export { reason })
    }

    fn check_export(&self, request: &ExportRequest) -> Result<ExportRequest, HostError> {
        let refused = |reason: String| HostError::Export { reason };
        if request.photos.is_empty() {
            return Err(refused("there are no photos to export".to_owned()));
        }
        request
            .settings
            .validate()
            .map_err(|error| refused(error.to_string()))?;
        (self.disk.pipeline().plugins())
            .check_format(&request.settings.format)
            .map_err(|error| refused(error.to_string()))?;
        // No upscaler model is loaded here.
        if request.settings.upscale.is_some() {
            return Err(refused("AI upscaling is not available here".to_owned()));
        }
        request
            .naming
            .naming()
            .map_err(|error| refused(error.to_string()))?;
        let photos = (request.photos.iter())
            .map(|photo| Ok(photo_path(&self.roots.resolve_photo(photo)?)))
            .collect::<Result<_, _>>()?;
        let folder = match &request.naming.folder {
            Some(folder) => {
                let folder = self.roots.resolve(folder)?;
                if !folder.is_dir() {
                    return Err(refused(format!("{} is not a folder", folder.display())));
                }
                Some(folder)
            }
            None => None,
        };
        let mut checked = request.clone();
        checked.photos = photos;
        checked.naming.folder = folder;
        Ok(checked)
    }

    fn export(
        &self,
        request: &ExportRequest,
        cancel: &CancellationToken,
    ) -> Result<BatchSummary, HostError> {
        let request = self.check_export(request)?;
        // An export develops at full size: one at a time, and not beside a preview.
        let _developing = self.disk.hold_develop_lock();
        checkpoint(cancel)?;
        let naming = (request.naming.naming()).map_err(|error| HostError::Export {
            reason: error.to_string(),
        })?;
        let photos = (request.photos.iter())
            .map(|photo| {
                let id = self.roots.resolve_photo(photo)?;
                Ok(photo_info_for(self.disk.decoder().as_ref(), &id))
            })
            .collect::<Result<_, HostError>>()?;
        let batch = BatchRequest {
            photos,
            settings: request.settings,
            naming,
            render_options: self.disk.render_options(),
            ignore_recipe_demosaic: false,
            backend: self.export_backend,
            recipe: RecipeSource::Sidecar,
            noise_cache: None,
            camera_look_cache: self.disk.camera_look_cache().cloned(),
            upscaler: None,
            credits: settings::load(self.config_directory.as_deref())
                .settings
                .export_credits()
                .clone(),
            luts: LutStore::open(self.config_directory.as_deref()),
        };
        let (woken, wakes) = mpsc::channel();
        let wake = Arc::new(move || {
            // Nobody waits any more once the batch has finished.
            let _ = woken.send(());
        });
        let batch = BatchExport::start(
            batch,
            self.disk.pipeline().clone(),
            Arc::clone(self.disk.decoder()),
            wake,
        )
        .map_err(|error| HostError::Export {
            reason: error.to_string(),
        })?;
        let finished = |batch: &BatchExport| {
            batch.try_events().find_map(|event| match event {
                BatchEvent::Finished(summary) => Some(summary),
                _ => None,
            })
        };
        loop {
            if let Some(summary) = finished(&batch) {
                return Ok(summary);
            }
            if cancel.is_cancelled() {
                // The batch stops after its current stage and still finishes with a summary.
                batch.cancel();
            }
            // Every event comes with a wake; the timeout notices a cancel between them.
            if let Err(mpsc::RecvTimeoutError::Disconnected) = wakes.recv_timeout(CANCEL_POLL) {
                // The batch thread is gone, so every event it sent is queued.
                return finished(&batch).ok_or_else(|| HostError::Export {
                    reason: "the export thread stopped without finishing".to_owned(),
                });
            }
        }
    }
}

/// How often a running export looks whether its tool call was cancelled.
const CANCEL_POLL: Duration = Duration::from_millis(100);
