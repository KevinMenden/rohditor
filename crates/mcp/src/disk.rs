//! The disk side of both **Photo hosts**: decoding and rendering RAW files, the cache of each
//! photo's default recipe, and **Sidecar** reads and writes. [`crate::HeadlessHost`] serves
//! every photo from here; [`crate::LiveHost`] serves the photos not open in the desktop app.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rohditor_catalog::list_folder;
use rohditor_core::{
    CancellationToken, CpuPipeline, NoiseProfile, PipelineError, PreviewOptions, RenderOptions,
    StartingWhiteBalance, auto_white_balance, decode_camera_preview, estimate_noise_profile,
    noise_estimate_options, resolve_as_shot_camera_color, starting_recipe,
};
use rohditor_edit::{AiMaskKind, CameraProfileSelection, EditRecipe, RasterMask, WhiteBalance};
use rohditor_engine::luts::LutStore;
use rohditor_engine::mask_inference::MaskModelProvider;
use rohditor_image::DisplayRgbImage;
use rohditor_raw::{RawDecoder, RawFileInfo, RawFrame};
use rohditor_sidecar::{load_marks, load_recipe, save_recipe};

use crate::host::{
    ChangedEdits, HostError, PhotoEdits, PhotoEntry, PhotoListing, PhotoRecord, PreviewVariant,
};
use crate::masks::{MaskModels, mask_proxy, render_with_mask, segment};
use crate::roots::Roots;

/// Disk-backed decoding, rendering, defaults cache, and sidecar persistence shared by
/// [`crate::HeadlessHost`] and [`crate::LiveHost`].
pub(crate) struct DiskStore {
    decoder: Arc<dyn RawDecoder>,
    pipeline: CpuPipeline,
    /// The configuration directory whose `luts` folder holds the installed LUTs.
    config_directory: Option<PathBuf>,
    /// Render options of the host, shared with a live frontend so settings changes apply to the
    /// next tool call.
    render_options: Arc<Mutex<RenderOptions>>,
    /// Held while a RAW is developed: one develop holds hundreds of megabytes, and an agent
    /// may ask for many previews at once.
    developing: Mutex<()>,
    /// Held from reading a recipe to saving the changed one, so two changes of one photo
    /// cannot both start from the same recipe and lose one of them.
    writing: Mutex<()>,
    /// What each photo's default recipe is made from, worked out on first use: the noise
    /// estimate develops the RAW. RAW files never change, so entries never go stale.
    defaults: Mutex<HashMap<PathBuf, Arc<PhotoDefaults>>>,
    /// The segmentation models of the AI masks.
    masks: MaskModels,
}

/// What a photo's default recipe is made from.
pub(crate) struct PhotoDefaults {
    info: RawFileInfo,
    /// The noise estimate; `None` leaves noise reduction off.
    noise: Option<NoiseProfile>,
}

impl PhotoDefaults {
    /// The recipe a newly opened photo starts from, as in the editor: the As Shot white balance
    /// as Temperature/Tint and noise reduction from the noise estimate. The coordinates of the
    /// As Shot balance depend on the camera profile, so they are those of `camera_profile`.
    pub(crate) fn recipe(&self, camera_profile: &CameraProfileSelection) -> EditRecipe {
        let coordinates = resolve_as_shot_camera_color(&self.info, camera_profile)
            .and_then(|color| color.as_shot_coordinates);
        starting_recipe(
            StartingWhiteBalance::Coordinates(coordinates),
            self.noise.as_ref(),
        )
    }

    /// `next`, made from `base`. A white balance left as shot follows a change of camera
    /// profile, as in the editor, since the As Shot coordinates depend on the profile.
    pub(crate) fn follow_camera_profile(
        &self,
        base: &EditRecipe,
        mut next: EditRecipe,
    ) -> EditRecipe {
        let (before, after) = (&base.color.camera_profile, &next.color.camera_profile);
        if before != after && next.color.white_balance == self.recipe(before).color.white_balance {
            next.color.white_balance = self.recipe(after).color.white_balance;
        }
        next
    }
}

impl DiskStore {
    pub(crate) fn new(
        decoder: Arc<dyn RawDecoder>,
        pipeline: CpuPipeline,
        render_options: RenderOptions,
    ) -> Self {
        Self {
            decoder,
            pipeline,
            config_directory: None,
            render_options: Arc::new(Mutex::new(render_options)),
            developing: Mutex::new(()),
            writing: Mutex::new(()),
            defaults: Mutex::new(HashMap::new()),
            masks: None,
        }
    }

    /// Make AI masks with the models of `provider`.
    pub(crate) fn with_mask_models(mut self, provider: Arc<dyn MaskModelProvider>) -> Self {
        self.masks = Some(provider);
        self
    }

    /// Apply the LUTs installed in `config_directory` to previews.
    pub(crate) fn with_config_directory(mut self, config_directory: Option<PathBuf>) -> Self {
        self.config_directory = config_directory;
        self
    }

    pub(crate) fn with_render_options(self, options: RenderOptions) -> Self {
        *lock(&self.render_options) = options;
        self
    }

    /// Share render options with a live frontend so settings changes apply to subsequent calls.
    pub(crate) fn with_shared_render_options(mut self, options: Arc<Mutex<RenderOptions>>) -> Self {
        self.render_options = options;
        self
    }

    pub(crate) fn render_options(&self) -> RenderOptions {
        *lock(&self.render_options)
    }

    pub(crate) fn decoder(&self) -> &Arc<dyn RawDecoder> {
        &self.decoder
    }

    pub(crate) fn pipeline(&self) -> &CpuPipeline {
        &self.pipeline
    }

    /// Wait until no other develop runs and keep others out while the guard lives: a
    /// full-size export holds it from start to end.
    pub(crate) fn hold_develop_lock(&self) -> MutexGuard<'_, ()> {
        lock(&self.developing)
    }

    /// List one folder, filtering subfolders through `roots`.
    pub(crate) fn list_folder_filtered(
        folder: &Path,
        roots: &Roots,
    ) -> Result<PhotoListing, HostError> {
        let listing = list_folder(folder)
            .map_err(|error| HostError::failed("could not list", folder, error))?;
        let photos = listing
            .files
            .into_iter()
            .map(|path| {
                let id = rohditor_sidecar::PhotoId::original(&path);
                PhotoEntry {
                    // A sidecar that cannot be read shows as unmarked and unedited here; reading
                    // the photo itself reports why.
                    marks: load_marks(&id).unwrap_or_default(),
                    edited: load_recipe(&id).is_ok_and(|recipe| recipe.is_some()),
                    path,
                }
            })
            .collect();
        // A linked subfolder that leads out of the roots is left out.
        let folders = (listing.folders.into_iter())
            .filter(|subfolder| roots.resolve(subfolder).is_ok())
            .collect();
        Ok(PhotoListing {
            folder: folder.to_owned(),
            folders,
            photos,
            active: None,
            selection: Vec::new(),
        })
    }

    pub(crate) fn probe(&self, path: &Path) -> Result<RawFileInfo, HostError> {
        self.decoder
            .probe(path)
            .map_err(|error| HostError::failed("could not read", path, error))
    }

    pub(crate) fn photo_record(&self, path: &Path) -> Result<PhotoRecord, HostError> {
        let info = self.probe(path)?;
        let id = rohditor_sidecar::PhotoId::original(path);
        let marks = load_marks(&id)
            .map_err(|error| HostError::failed("could not read the sidecar of", path, error))?;
        let recipe = load_recipe(&id)
            .map_err(|error| HostError::failed("could not read the sidecar of", path, error))?;
        Ok(PhotoRecord {
            path: path.to_owned(),
            info,
            marks,
            recipe,
        })
    }

    /// The camera's embedded JPEG, oriented like the photo.
    pub(crate) fn camera_preview(&self, path: &Path) -> Result<DisplayRgbImage<u8>, HostError> {
        let info = self.probe(path)?;
        let preview = (self.decoder.embedded_preview(path))
            .map_err(|error| HostError::failed("could not read the camera JPEG of", path, error))?
            .ok_or_else(|| HostError::NoCameraPreview {
                path: path.to_owned(),
            })?;
        decode_camera_preview(&preview, info.orientation)
            .map_err(|error| HostError::failed("could not decode the camera JPEG of", path, error))
    }

    /// Develop the photo with `recipe_override` (if provided), its saved recipe (`Edited` and
    /// `Mask`), or its default recipe.
    pub(crate) fn develop(
        &self,
        path: &Path,
        variant: PreviewVariant,
        recipe_override: Option<EditRecipe>,
        max_long_edge: usize,
        cancel: &CancellationToken,
    ) -> Result<DisplayRgbImage<u8>, HostError> {
        self.develop_with(path, variant, recipe_override, cancel, |frame, recipe| {
            self.render_frame(path, frame, recipe, variant, max_long_edge, cancel)
        })
    }

    /// Decode the photo and hand it to `work` with the recipe [`Self::develop`] would render.
    /// Holds the develop lock throughout.
    fn develop_with<T>(
        &self,
        path: &Path,
        variant: PreviewVariant,
        recipe_override: Option<EditRecipe>,
        cancel: &CancellationToken,
        work: impl FnOnce(&RawFrame, &EditRecipe) -> Result<T, HostError>,
    ) -> Result<T, HostError> {
        let _developing = lock(&self.developing);
        // A request given up while it waited for the lock never decodes. The develop itself
        // runs to its end once started.
        checkpoint(cancel)?;
        let saved =
            match variant {
                PreviewVariant::Edited | PreviewVariant::Mask { .. } => match recipe_override {
                    Some(recipe) => Some(recipe),
                    None => load_recipe(&rohditor_sidecar::PhotoId::original(path)).map_err(
                        |error| HostError::failed("could not read the sidecar of", path, error),
                    )?,
                },
                PreviewVariant::Unedited | PreviewVariant::Camera => recipe_override,
            };
        let frame = (self.decoder.decode(path))
            .map_err(|error| HostError::failed("could not decode", path, error))?;
        checkpoint(cancel)?;
        let recipe = match saved {
            Some(recipe) => recipe,
            None => self
                .defaults_of_frame(path, &frame)
                .recipe(&CameraProfileSelection::Automatic),
        };
        work(&frame, &recipe)
    }

    /// Render a decoded photo with `recipe`, with the mask overlay that `variant` asks for.
    pub(crate) fn render_frame(
        &self,
        path: &Path,
        frame: &RawFrame,
        recipe: &EditRecipe,
        variant: PreviewVariant,
        max_long_edge: usize,
        cancel: &CancellationToken,
    ) -> Result<DisplayRgbImage<u8>, HostError> {
        let options = PreviewOptions {
            render: self.render_options(),
            max_long_edge,
        };
        let develop_failed = pipeline_error("could not develop", path);
        let pipeline = self.pipeline_for(recipe);
        let PreviewVariant::Mask { layer } = variant else {
            let rendered =
                (pipeline.render_preview(frame, recipe, options)).map_err(develop_failed)?;
            return Ok(rendered.image);
        };
        render_with_mask(&pipeline, frame, recipe, options, layer, cancel)
            .map_err(develop_failed)?
            .ok_or_else(|| HostError::NoMaskLayer {
                path: path.to_owned(),
                layer,
            })
    }

    /// The pipeline with the LUT of `recipe`, if it is installed now: the editor may have
    /// installed or removed LUTs since the last call.
    fn pipeline_for(&self, recipe: &EditRecipe) -> CpuPipeline {
        let pipeline = self.pipeline.clone();
        if recipe.lut.is_none() {
            return pipeline;
        }
        let store = LutStore::open(self.config_directory.as_deref());
        pipeline.with_luts(store.load_for(recipe).0)
    }

    /// Hand `work` the open photo's `frame` and `recipe_override` when both are given, else
    /// the photo decoded from disk with `recipe_override` or its saved recipe (see
    /// [`Self::develop_with`]).
    fn with_frame<T>(
        &self,
        path: &Path,
        frame: Option<&RawFrame>,
        recipe_override: Option<EditRecipe>,
        cancel: &CancellationToken,
        work: impl FnOnce(&RawFrame, &EditRecipe) -> Result<T, HostError>,
    ) -> Result<T, HostError> {
        match (frame, recipe_override) {
            (Some(frame), Some(recipe)) => {
                checkpoint(cancel)?;
                work(frame, &recipe)
            }
            (_, recipe_override) => {
                self.develop_with(path, PreviewVariant::Edited, recipe_override, cancel, work)
            }
        }
    }

    /// An AI mask of `kind` on the photo, decoded from disk unless `frame` is given, with its
    /// white balance from `recipe_override` or else the saved recipe.
    pub(crate) fn find_ai_mask(
        &self,
        path: &Path,
        frame: Option<&RawFrame>,
        recipe_override: Option<EditRecipe>,
        kind: AiMaskKind,
        cancel: &CancellationToken,
    ) -> Result<RasterMask, HostError> {
        let render_options = self.render_options();
        let proxy = self.with_frame(path, frame, recipe_override, cancel, |frame, recipe| {
            mask_proxy(&self.pipeline, frame, recipe, render_options, cancel)
                .map_err(pipeline_error("could not render the proxy of", path))
        })?;
        // The model runs outside the develop lock: previews need not wait for it.
        checkpoint(cancel)?;
        segment(&self.masks, &proxy, kind, cancel)
    }

    /// The white balance that makes the photo neutral (see [`crate::PhotoHost::auto_white_balance`]),
    /// decoded from disk unless `frame` is given, with the raw settings of `recipe_override`
    /// or else the saved recipe.
    pub(crate) fn auto_white_balance(
        &self,
        path: &Path,
        frame: Option<&RawFrame>,
        recipe_override: Option<EditRecipe>,
        cancel: &CancellationToken,
    ) -> Result<Option<WhiteBalance>, HostError> {
        let options = PreviewOptions {
            render: self.render_options(),
            ..PreviewOptions::default()
        };
        let estimate = |frame: &RawFrame, recipe: &EditRecipe| {
            let reconstructed = (self.pipeline)
                .prepare_preview_reconstruction(frame, recipe, options, cancel)
                .map_err(pipeline_error("could not develop", path))?;
            Ok(auto_white_balance(
                &reconstructed,
                &recipe.color.camera_profile,
            ))
        };
        self.with_frame(path, frame, recipe_override, cancel, estimate)
    }

    /// What the photo's default recipe is made from, developing it the first time.
    /// Stops once `cancel` is cancelled, before decoding and before the noise estimate.
    pub(crate) fn photo_defaults(
        &self,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<Arc<PhotoDefaults>, HostError> {
        if let Some(defaults) = self.cached_defaults(path) {
            return Ok(defaults);
        }
        let _developing = lock(&self.developing);
        // Another call may have worked them out while this one waited.
        if let Some(defaults) = self.cached_defaults(path) {
            return Ok(defaults);
        }
        checkpoint(cancel)?;
        let frame = (self.decoder.decode(path))
            .map_err(|error| HostError::failed("could not decode", path, error))?;
        checkpoint(cancel)?;
        Ok(self.defaults_of_frame(path, &frame))
    }

    fn cached_defaults(&self, path: &Path) -> Option<Arc<PhotoDefaults>> {
        lock(&self.defaults).get(path).cloned()
    }

    /// The defaults of a decoded photo, from the cache or estimated now and cached.
    fn defaults_of_frame(&self, path: &Path, frame: &RawFrame) -> Arc<PhotoDefaults> {
        if let Some(defaults) = self.cached_defaults(path) {
            return defaults;
        }
        let options = noise_estimate_options(self.render_options());
        let noise = estimate_noise_profile(&self.pipeline, frame, &EditRecipe::default(), options)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "noise estimate failed; noise reduction stays off");
                None
            });
        let defaults = Arc::new(PhotoDefaults {
            info: frame.info.clone(),
            noise,
        });
        lock(&self.defaults).insert(path.to_owned(), Arc::clone(&defaults));
        defaults
    }

    /// The photo's saved recipe with the defaults for its camera profile.
    pub(crate) fn load_edits(
        path: &Path,
        defaults: &PhotoDefaults,
    ) -> Result<PhotoEdits, HostError> {
        let saved = load_recipe(&rohditor_sidecar::PhotoId::original(path))
            .map_err(|error| HostError::failed("could not read the sidecar of", path, error))?;
        let camera_profile = saved
            .as_ref()
            .map_or(CameraProfileSelection::Automatic, |recipe| {
                recipe.color.camera_profile.clone()
            });
        Ok(PhotoEdits {
            path: path.to_owned(),
            saved,
            defaults: defaults.recipe(&camera_profile),
        })
    }

    pub(crate) fn edits(
        &self,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<PhotoEdits, HostError> {
        let defaults = self.photo_defaults(path, cancel)?;
        Self::load_edits(path, &defaults)
    }

    pub(crate) fn change_recipe_on_disk(
        &self,
        path: &Path,
        change: &mut dyn FnMut(&PhotoEdits) -> EditRecipe,
        cancel: &CancellationToken,
    ) -> Result<ChangedEdits, HostError> {
        // Before taking the write lock: the first time, this develops the photo.
        let defaults = self.photo_defaults(path, cancel)?;
        checkpoint(cancel)?;
        let _writing = lock(&self.writing);
        let current = Self::load_edits(path, &defaults)?;
        let next = defaults.follow_camera_profile(current.recipe(), change(&current));
        if next == *current.recipe() {
            return Ok(ChangedEdits {
                edits: current,
                changed: false,
            });
        }
        next.validate().map_err(|error| HostError::InvalidRecipe {
            path: path.to_owned(),
            reason: error.to_string(),
        })?;
        // The save is transactional: when it fails, the old sidecar stays as it was.
        save_recipe(&rohditor_sidecar::PhotoId::original(path), &next)
            .map_err(|error| HostError::failed("could not save the sidecar of", path, error))?;
        let edits = PhotoEdits {
            defaults: defaults.recipe(&next.color.camera_profile),
            saved: Some(next),
            path: path.to_owned(),
        };
        Ok(ChangedEdits {
            edits,
            changed: true,
        })
    }
}

/// Lock `mutex`. A panic in another call leaves nothing behind that this one depends on.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Maps a pipeline failure on `path` to the host's error: a cancel stays a cancel.
pub(crate) fn pipeline_error<'a>(
    context: &'static str,
    path: &'a Path,
) -> impl Fn(PipelineError) -> HostError + 'a {
    move |error| match error {
        PipelineError::Cancelled => HostError::Cancelled,
        other => HostError::failed(context, path, other),
    }
}

pub(crate) fn checkpoint(cancel: &CancellationToken) -> Result<(), HostError> {
    if cancel.is_cancelled() {
        Err(HostError::Cancelled)
    } else {
        Ok(())
    }
}
