//! Thumbnails of edited photos, kept as JPEG files.
//!
//! The file name says which photo it is, and has a hash of what decides the pixels, so a changed edit
//! or smart preview, or a LUT that arrives, gets a new file in place of the old one. The last one
//! stays when the smart preview makes room for others ([`KeptThumbnails`]), until the system clears
//! the app's cache folder.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use image::ImageError;
use rohditor_sidecar::{PhotoId, write_transactionally};
use rohditor_smartpreview::{read_smart_preview_metadata, smart_preview_path};
use sha2::{Digest, Sha256};

use crate::jpeg;
use crate::library::stored_edit;
use crate::lut;
use crate::open_photo::{OpenPhoto, PhotoError};

/// Raise when the same edit renders differently, so that older files are not used.
const VERSION: u32 = 2;
const JPEG_QUALITY: u8 = 85;

#[derive(Debug, thiserror::Error)]
pub(crate) enum ThumbnailError {
    #[error(transparent)]
    Photo(#[from] PhotoError),
    #[error("could not encode the thumbnail: {0}")]
    Encode(#[from] ImageError),
    #[error("could not describe the thumbnail: {0}")]
    Key(#[from] serde_json::Error),
    #[error("could not read the smart preview or store the thumbnail: {0}")]
    Io(#[from] io::Error),
}

/// The thumbnail file of a photo or virtual copy in `cache_folder`, rendered if it is not there.
pub(crate) fn cached(
    id: &PhotoId,
    long_edge: u32,
    cache_folder: &Path,
) -> Result<PathBuf, ThumbnailError> {
    cached_with(id, long_edge, cache_folder, || render(id, long_edge))
}

fn cached_with(
    id: &PhotoId,
    long_edge: u32,
    cache_folder: &Path,
    render: impl Fn() -> Result<Vec<u8>, ThumbnailError>,
) -> Result<PathBuf, ThumbnailError> {
    loop {
        let version = pixel_hash(id, long_edge)?;
        let photo = photo_hash(id, cache_folder);
        let name = format!("{photo}-{version}.jpg");
        let path = cache_folder.join(&name);
        if path.exists() {
            return Ok(path);
        }
        let jpeg = render()?;
        // The edit or the smart preview may have changed meanwhile. Under the old name the
        // thumbnail would then be wrong for good.
        if pixel_hash(id, long_edge)? == version {
            write_transactionally(&path, &jpeg)?;
            remove_others(cache_folder, &photo, &name);
            return Ok(path);
        }
    }
}

/// The JPEG of a photo or virtual copy as it is now.
fn render(id: &PhotoId, long_edge: u32) -> Result<Vec<u8>, ThumbnailError> {
    let image = OpenPhoto::load(id)?.render_rgb(long_edge)?;
    Ok(jpeg::encode(&image, JPEG_QUALITY)?)
}

/// The last thumbnail of each photo, also of those whose smart preview is not on the phone any more.
pub(crate) struct KeptThumbnails {
    folder: PathBuf,
    /// The names of the files, by the hash of the photo.
    files: HashMap<String, String>,
}

impl KeptThumbnails {
    /// There are none when the folder cannot be read, as before the first one is written.
    pub(crate) fn read(cache_folder: &Path) -> Self {
        let files = file_names(cache_folder)
            .filter_map(|name| Some((name.split_once('-')?.0.to_owned(), name)))
            .collect();
        Self {
            folder: cache_folder.to_owned(),
            files,
        }
    }

    pub(crate) fn find(&self, id: &PhotoId) -> Option<PathBuf> {
        if self.files.is_empty() {
            return None;
        }
        let file = self.files.get(&photo_hash(id, &self.folder))?;
        Some(self.folder.join(file))
    }
}

/// The names of the finished thumbnails.
fn file_names(cache_folder: &Path) -> impl Iterator<Item = String> {
    (fs::read_dir(cache_folder).into_iter().flatten().flatten())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.') && name.ends_with(".jpg"))
}

/// Remove the older thumbnails of a photo. If it fails, they only take space.
fn remove_others(cache_folder: &Path, photo: &str, name: &str) {
    for other in file_names(cache_folder) {
        if other != name && other.starts_with(photo) {
            let _ = fs::remove_file(cache_folder.join(other));
        }
    }
}

/// What tells the photo from the others. Not its whole path, because iOS moves the folder that holds
/// the photos and the cache with every update of the app.
fn photo_hash(id: &PhotoId, cache_folder: &Path) -> String {
    let shared = (id.path().components())
        .zip(cache_folder.components())
        .take_while(|(photo, cache)| photo == cache)
        .count();
    let path: PathBuf = id.path().components().skip(shared).collect();
    let key = format!("{}/{}", id.copy().unwrap_or(0), path.to_string_lossy());
    hex(&Sha256::digest(key)[..16])
}

/// A hash of what decides the pixels of the thumbnail.
fn pixel_hash(id: &PhotoId, long_edge: u32) -> Result<String, ThumbnailError> {
    let source = smart_preview_path(id.path()).ok_or(PhotoError::NoFileName)?;
    let metadata = read_smart_preview_metadata(&source).map_err(PhotoError::from)?;
    let recipe = stored_edit(id, &metadata).recipe;
    // `None` also for a LUT that is not here, without which the photo looks different.
    let lut = lut::file(id, &recipe).and_then(|file| version(&file).ok());
    let key = serde_json::to_vec(&(VERSION, version(&source)?, long_edge, recipe, lut))?;
    Ok(hex(&Sha256::digest(key)))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Size and time of the last change, in nanoseconds, which tell one version of a file from another.
fn version(file: &Path) -> io::Result<(u64, u64)> {
    let file = fs::metadata(file)?;
    let modified = file.modified()?.duration_since(UNIX_EPOCH);
    Ok((file.len(), modified.unwrap_or_default().as_nanos() as u64))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use rohditor_edit::{EditRecipe, LutLook};
    use rohditor_lut::shared_lut_path;
    use rohditor_sidecar::save_recipe;

    use super::*;
    use crate::test_support::{HEIGHT, WIDTH, write_smart_preview};

    #[test]
    fn a_thumbnail_is_kept_until_the_edit_changes_or_its_lut_arrives() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let cache = folder.path().join("cache");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let long_edge = WIDTH as u32 / 2;
        let first = cached(&id, long_edge, &cache).expect("thumbnail");
        let size = image::image_dimensions(&first).expect("a JPEG");
        assert_eq!(size, (HEIGHT as u32 / 2, long_edge));

        fs::write(&first, "kept").expect("mark the file");
        assert_eq!(cached(&id, long_edge, &cache).expect("cached"), first);
        assert_eq!(fs::read(&first).expect("read"), b"kept");

        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 1.0;
        recipe.lut = Some(LutLook {
            name: "Night".to_owned(),
            content_hash: "0a".repeat(32),
            amount: 1.0,
        });
        save_recipe(&id, &recipe).expect("save");
        let edited = cached(&id, long_edge, &cache).expect("new edit");
        assert_ne!(edited, first);
        assert!(!first.exists(), "the new one takes its place");

        recipe.color.black_and_white.enabled = true;
        save_recipe(&id, &recipe).expect("black and white");
        let monochrome = cached(&id, long_edge, &cache).expect("black and white");
        assert_ne!(monochrome, edited);
        assert!(!edited.exists());

        fs::write(shared_lut_path(folder.path(), &"0a".repeat(32)), "").expect("its LUT arrives");
        assert_ne!(
            cached(&id, long_edge, &cache).expect("with LUT"),
            monochrome
        );
    }

    #[test]
    fn an_edit_that_changes_during_the_render_gets_its_own_thumbnail() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let cache = folder.path().join("cache");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let before = pixel_hash(&id, 100).expect("hash");
        let renders = Cell::new(0);
        let path = cached_with(&id, 100, &cache, || {
            renders.set(renders.get() + 1);
            save_recipe(&id, &EditRecipe::default()).expect("save");
            Ok(b"a JPEG".to_vec())
        });
        let after = pixel_hash(&id, 100).expect("hash");
        assert_ne!(before, after);
        let name = format!("{}-{after}.jpg", photo_hash(&id, &cache));
        assert_eq!(path.expect("thumbnail"), cache.join(&name));
        assert_eq!(renders.get(), 2);
        assert_eq!(file_names(&cache).collect::<Vec<_>>(), [name]);
    }

    #[test]
    fn a_photo_keeps_its_name_when_ios_moves_the_app() {
        let hash = |app: &str, photo: &str, copy| {
            let id = PhotoId::from_copy(format!("/apps/{app}/Library/cloud/{photo}"), copy);
            photo_hash(
                &id,
                Path::new(&format!("/apps/{app}/Library/Caches/thumbs")),
            )
        };
        let first = hash("1", "a/1.ARW", None);
        assert_eq!(first, hash("2", "a/1.ARW", None));
        assert_ne!(first, hash("1", "b/1.ARW", None));
        assert_ne!(first, hash("1", "a/1.ARW", Some(2)));
    }
}
