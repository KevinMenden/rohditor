//! The headless **Photo host**: photos and **Sidecars** on disk, rendered with the CPU pipeline.

use std::path::Path;
use std::sync::{Arc, Mutex};

use rohditor_catalog::list_folder;
use rohditor_core::{
    CancellationToken, CpuPipeline, PreviewOptions, RenderOptions, StartingWhiteBalance,
    decode_camera_preview, estimate_noise_profile, noise_estimate_options, starting_recipe,
};
use rohditor_edit::EditRecipe;
use rohditor_engine::persistence::{load_marks, load_recipe};
use rohditor_image::DisplayRgbImage;
use rohditor_raw::{RawDecoder, RawFrame};

use crate::host::{HostError, PhotoEntry, PhotoHost, PhotoListing, PhotoRecord, PreviewVariant};
use crate::jpeg::fit_long_edge;
use crate::roots::Roots;

/// Serves the RAW files below its root folders. It reads sidecars but never writes them.
pub struct HeadlessHost {
    roots: Roots,
    decoder: Arc<dyn RawDecoder>,
    pipeline: CpuPipeline,
    render_options: RenderOptions,
    /// Held while a RAW is developed: one develop holds hundreds of megabytes, and an agent
    /// may ask for many previews at once.
    developing: Mutex<()>,
}

impl HeadlessHost {
    #[must_use]
    pub fn new(roots: Roots, decoder: Arc<dyn RawDecoder>, pipeline: CpuPipeline) -> Self {
        Self {
            roots,
            decoder,
            pipeline,
            render_options: RenderOptions::default(),
            developing: Mutex::new(()),
        }
    }

    /// The resolved path of a photo, which must be a file inside the roots.
    fn photo_path(&self, photo: &Path) -> Result<std::path::PathBuf, HostError> {
        let path = self.roots.resolve(photo)?;
        if !path.is_file() {
            return Err(HostError::NotAPhoto { path });
        }
        Ok(path)
    }

    /// The camera's embedded JPEG, oriented like the photo.
    fn camera_preview(&self, path: &Path) -> Result<DisplayRgbImage<u8>, HostError> {
        let info = (self.decoder.probe(path))
            .map_err(|error| HostError::failed("could not read", path, error))?;
        let preview = (self.decoder.embedded_preview(path))
            .map_err(|error| HostError::failed("could not read the camera JPEG of", path, error))?
            .ok_or_else(|| HostError::NoCameraPreview {
                path: path.to_owned(),
            })?;
        decode_camera_preview(&preview, info.orientation)
            .map_err(|error| HostError::failed("could not decode the camera JPEG of", path, error))
    }

    /// Develop the photo with its saved recipe (`Edited`) or its default recipe.
    fn develop(
        &self,
        path: &Path,
        variant: PreviewVariant,
        max_long_edge: usize,
        cancel: &CancellationToken,
    ) -> Result<DisplayRgbImage<u8>, HostError> {
        // A panic in another develop leaves nothing behind that this one depends on.
        let _developing = self
            .developing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A request given up while it waited for the lock never decodes. The develop itself
        // runs to its end once started.
        checkpoint(cancel)?;
        let saved = match variant {
            PreviewVariant::Edited => load_recipe(path)
                .map_err(|error| HostError::failed("could not read the sidecar of", path, error))?,
            PreviewVariant::Unedited | PreviewVariant::Camera => None,
        };
        let frame = (self.decoder.decode(path))
            .map_err(|error| HostError::failed("could not decode", path, error))?;
        checkpoint(cancel)?;
        let recipe = saved.unwrap_or_else(|| self.default_recipe(&frame));
        let options = PreviewOptions {
            render: self.render_options,
            max_long_edge,
        };
        let rendered = (self.pipeline.render_preview(&frame, &recipe, options))
            .map_err(|error| HostError::failed("could not develop", path, error))?;
        Ok(rendered.image)
    }

    /// The recipe a newly opened photo without a sidecar starts from, as in the editor and the
    /// batch export: As Shot white balance and noise reduction from the photo's noise estimate.
    fn default_recipe(&self, frame: &RawFrame) -> EditRecipe {
        let options = noise_estimate_options(self.render_options);
        let noise = estimate_noise_profile(&self.pipeline, frame, &EditRecipe::default(), options)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "noise estimate failed; noise reduction stays off");
                None
            });
        starting_recipe(StartingWhiteBalance::AsShot, noise.as_ref())
    }
}

impl PhotoHost for HeadlessHost {
    fn list_photos(&self, folder: Option<&Path>) -> Result<PhotoListing, HostError> {
        let folder = match folder {
            Some(folder) => self.roots.resolve(folder)?,
            None => self.roots.first().to_owned(),
        };
        let listing = list_folder(&folder)
            .map_err(|error| HostError::failed("could not list", &folder, error))?;
        let photos = listing
            .files
            .into_iter()
            .map(|path| PhotoEntry {
                // A sidecar that cannot be read shows as unmarked and unedited here; reading
                // the photo itself reports why.
                marks: load_marks(&path).unwrap_or_default(),
                edited: load_recipe(&path).is_ok_and(|recipe| recipe.is_some()),
                path,
            })
            .collect();
        // A linked subfolder that leads out of the roots is left out.
        let folders = (listing.folders.into_iter())
            .filter(|subfolder| self.roots.resolve(subfolder).is_ok())
            .collect();
        Ok(PhotoListing {
            folder,
            folders,
            photos,
        })
    }

    fn photo(&self, photo: &Path) -> Result<PhotoRecord, HostError> {
        let path = self.photo_path(photo)?;
        let info = (self.decoder.probe(&path))
            .map_err(|error| HostError::failed("could not read", &path, error))?;
        let marks = load_marks(&path)
            .map_err(|error| HostError::failed("could not read the sidecar of", &path, error))?;
        let recipe = load_recipe(&path)
            .map_err(|error| HostError::failed("could not read the sidecar of", &path, error))?;
        Ok(PhotoRecord {
            path,
            info,
            marks,
            recipe,
        })
    }

    fn render(
        &self,
        photo: &Path,
        variant: PreviewVariant,
        max_long_edge: usize,
        cancel: &CancellationToken,
    ) -> Result<DisplayRgbImage<u8>, HostError> {
        let path = self.photo_path(photo)?;
        let image = match variant {
            PreviewVariant::Camera => self.camera_preview(&path)?,
            PreviewVariant::Edited | PreviewVariant::Unedited => {
                self.develop(&path, variant, max_long_edge, cancel)?
            }
        };
        // The develop already fits; the camera JPEG and a render that rounds up may not.
        fit_long_edge(image, max_long_edge)
            .map_err(|error| HostError::failed("could not scale the preview of", &path, error))
    }
}

fn checkpoint(cancel: &CancellationToken) -> Result<(), HostError> {
    if cancel.is_cancelled() {
        Err(HostError::Cancelled)
    } else {
        Ok(())
    }
}
