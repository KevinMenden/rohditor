//! Thumbnails of edited photos, kept as JPEG files.
//!
//! The file name is a hash of what decides the pixels, so a changed edit or smart preview, or a
//! LUT that arrives, gets a new file. Old ones stay until the system clears the app's cache folder.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageError};
use rohditor_sidecar::{PhotoId, write_transactionally};
use rohditor_smartpreview::{read_smart_preview_metadata, smart_preview_path};
use sha2::{Digest, Sha256};

use crate::library::stored_edit;
use crate::lut;
use crate::open_photo::{OpenPhoto, PhotoError};

/// Raise when the same edit renders differently, so that older files are not used.
const VERSION: u32 = 1;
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
        let name = file_name(id, long_edge)?;
        let path = cache_folder.join(&name);
        if path.exists() {
            return Ok(path);
        }
        let jpeg = render()?;
        // The edit or the smart preview may have changed meanwhile. Under the old name the
        // thumbnail would then be wrong for good.
        if file_name(id, long_edge)? == name {
            write_transactionally(&path, &jpeg)?;
            return Ok(path);
        }
    }
}

/// The JPEG of a photo or virtual copy as it is now.
fn render(id: &PhotoId, long_edge: u32) -> Result<Vec<u8>, ThumbnailError> {
    let image = OpenPhoto::load(id)?.render_rgb(long_edge)?;
    let rows = image.data().chunks(image.row_stride());
    let pixels: Vec<u8> = rows
        .flat_map(|row| &row[..image.width() * 3])
        .copied()
        .collect();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY).encode(
        &pixels,
        image.width() as u32,
        image.height() as u32,
        ExtendedColorType::Rgb8,
    )?;
    Ok(jpeg)
}

fn file_name(id: &PhotoId, long_edge: u32) -> Result<String, ThumbnailError> {
    let source = smart_preview_path(id.path()).ok_or(PhotoError::NoFileName)?;
    let metadata = read_smart_preview_metadata(&source).map_err(PhotoError::from)?;
    let recipe = stored_edit(id, &metadata).recipe;
    // `None` also for a LUT that is not here, without which the photo looks different.
    let lut = lut::file(id, &recipe).and_then(|file| version(&file).ok());
    let key = serde_json::to_vec(&(VERSION, &source, version(&source)?, long_edge, recipe, lut))?;
    let hash = Sha256::digest(key);
    let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{hex}.jpg"))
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

        fs::write(shared_lut_path(folder.path(), &"0a".repeat(32)), "").expect("its LUT arrives");
        assert_ne!(cached(&id, long_edge, &cache).expect("with LUT"), edited);
    }

    #[test]
    fn an_edit_that_changes_during_the_render_gets_its_own_thumbnail() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let cache = folder.path().join("cache");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        write_smart_preview(&id);
        let before = file_name(&id, 100).expect("name");
        let renders = Cell::new(0);
        let path = cached_with(&id, 100, &cache, || {
            renders.set(renders.get() + 1);
            save_recipe(&id, &EditRecipe::default()).expect("save");
            Ok(b"a JPEG".to_vec())
        });
        let after = file_name(&id, 100).expect("name");
        assert_ne!(before, after);
        assert_eq!(path.expect("thumbnail"), cache.join(after));
        assert_eq!(renders.get(), 2);
        assert!(!cache.join(before).exists());
    }
}
