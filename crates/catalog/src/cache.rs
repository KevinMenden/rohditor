use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use image::GenericImageView;
use rohditor_raw::SourceIdentity;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{CatalogEntry, Thumbnail, ThumbnailOptions};

const CACHE_VERSION: u32 = 2;
/// Thumbnails of earlier edits kept per photo, so that going back to one is instant.
const EDITS_KEPT_PER_PHOTO: usize = 4;
static NEXT_TEMP_FILE: AtomicU64 = AtomicU64::new(0);

/// Errors while locating or writing the thumbnail cache.
#[derive(Debug, Error)]
pub enum CacheError {
    #[error("could not access thumbnail cache path {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("could not encode thumbnail cache metadata {path}: {source}")]
    MetadataEncode {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("thumbnail dimensions are invalid for cache entry: {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },

    #[error("thumbnail bytes do not decode to their declared dimensions {width}x{height}")]
    InvalidThumbnail { width: u32, height: u32 },
}

/// A stable filename-safe identity for one thumbnail variant.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThumbnailCacheKey(String);

impl ThumbnailCacheKey {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Identifies how an edited photo looks, to tell the thumbnails of its edits apart. The catalog
/// does not know what an edit is; whoever renders it chooses the text.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EditFingerprint(String);

impl EditFingerprint {
    #[must_use]
    pub fn new(fingerprint: impl Into<String>) -> Self {
        Self(fingerprint.into())
    }
}

/// A loaded cache entry with the metadata stored beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedThumbnail {
    pub thumbnail: Thumbnail,
    pub captured_at: Option<String>,
}

/// Persistent thumbnail storage.
#[derive(Debug, Clone)]
pub struct ThumbnailCache {
    root: PathBuf,
}

impl ThumbnailCache {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Calculate the cache identity for an entry and a thumbnail variant. `edit` is `None` for
    /// the camera's embedded preview.
    #[must_use]
    pub fn key_for(
        &self,
        entry: &CatalogEntry,
        options: ThumbnailOptions,
        edit: Option<&EditFingerprint>,
    ) -> ThumbnailCacheKey {
        cache_key(
            entry.path(),
            entry.copy(),
            entry.source_identity(),
            options,
            edit,
        )
    }

    /// Load a valid cached thumbnail of `edit`, treating stale or corrupt entries as
    /// cache misses so callers can regenerate them.
    pub fn load(
        &self,
        entry: &CatalogEntry,
        options: ThumbnailOptions,
        edit: Option<&EditFingerprint>,
    ) -> Result<Option<CachedThumbnail>, CacheError> {
        let key = self.key_for(entry, options, edit);
        let metadata_path = self.metadata_path(&key);
        let metadata_bytes = match fs::read(&metadata_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(CacheError::Io {
                    path: metadata_path,
                    source,
                });
            }
        };
        let metadata: CacheMetadata = match serde_json::from_slice(&metadata_bytes) {
            Ok(metadata) => metadata,
            Err(_) => return Ok(None),
        };
        if !metadata.matches(entry.copy(), entry.source_identity(), options, edit) {
            return Ok(None);
        }
        if metadata.width == 0 || metadata.height == 0 {
            return Ok(None);
        }

        let image_path = self.image_path(&key);
        let bytes = match fs::read(&image_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(CacheError::Io {
                    path: image_path,
                    source,
                });
            }
        };
        let decoded = match image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg) {
            Ok(decoded) => decoded,
            Err(_) => return Ok(None),
        };
        if decoded.dimensions() != (metadata.width, metadata.height) {
            return Ok(None);
        }
        if edit.is_some() {
            mark_used(&metadata_path);
        }
        Ok(Some(CachedThumbnail {
            thumbnail: Thumbnail::new(metadata.width, metadata.height, bytes),
            captured_at: metadata.captured_at,
        }))
    }

    /// Store a thumbnail using sibling temporary files and atomic renames.
    pub fn store(
        &self,
        entry: &CatalogEntry,
        options: ThumbnailOptions,
        edit: Option<&EditFingerprint>,
        thumbnail: &Thumbnail,
        captured_at: Option<&str>,
    ) -> Result<(), CacheError> {
        if thumbnail.width() == 0 || thumbnail.height() == 0 {
            return Err(CacheError::InvalidDimensions {
                width: thumbnail.width(),
                height: thumbnail.height(),
            });
        }
        let decoded =
            image::load_from_memory_with_format(thumbnail.bytes(), image::ImageFormat::Jpeg)
                .map_err(|_| CacheError::InvalidThumbnail {
                    width: thumbnail.width(),
                    height: thumbnail.height(),
                })?;
        if decoded.dimensions() != (thumbnail.width(), thumbnail.height()) {
            return Err(CacheError::InvalidThumbnail {
                width: thumbnail.width(),
                height: thumbnail.height(),
            });
        }

        fs::create_dir_all(&self.root).map_err(|source| CacheError::Io {
            path: self.root.clone(),
            source,
        })?;
        let key = self.key_for(entry, options, edit);
        let image_path = self.image_path(&key);
        write_atomically(&image_path, thumbnail.bytes())?;

        let metadata = CacheMetadata {
            version: CACHE_VERSION,
            source_path: entry.path().to_path_buf(),
            copy: entry.copy(),
            source_identity: entry.source_identity(),
            max_long_edge: options.max_long_edge(),
            jpeg_quality: options.jpeg_quality(),
            edit: edit.cloned(),
            width: thumbnail.width(),
            height: thumbnail.height(),
            captured_at: captured_at.map(str::to_owned),
        };
        let metadata_path = self.metadata_path(&key);
        let metadata_bytes =
            serde_json::to_vec(&metadata).map_err(|source| CacheError::MetadataEncode {
                path: metadata_path.clone(),
                source,
            })?;
        write_atomically(&metadata_path, &metadata_bytes)
    }

    fn image_path(&self, key: &ThumbnailCacheKey) -> PathBuf {
        self.root.join(format!("{}.jpg", key.as_str()))
    }

    fn metadata_path(&self, key: &ThumbnailCacheKey) -> PathBuf {
        self.root.join(format!("{}.json", key.as_str()))
    }

    /// Remove cache entries whose source lived in `folder` but has since been
    /// deleted or modified, and all but the most recently used edits of each
    /// photo.
    ///
    /// The cache is keyed by content fingerprints, so modified files leave
    /// orphaned pairs behind. This pass walks the cache directory, inspects
    /// sidecars belonging to `folder`, and deletes pairs whose source is gone
    /// or whose fingerprint no longer matches the current scan. Entries for
    /// other folders are left untouched. Individual failures (unreadable
    /// sidecars, permission errors) are skipped silently; the cache is
    /// best-effort. Returns the number of removed pairs.
    pub fn cleanup_folder(&self, folder: &Path, current_entries: &[CatalogEntry]) -> usize {
        let Ok(directory) = fs::read_dir(&self.root) else {
            return 0;
        };
        let mut removed = 0;
        // When each edited thumbnail of a photo or virtual copy was last used, with its sidecar.
        let mut edits: HashMap<rohditor_sidecar::PhotoId, Vec<(SystemTime, PathBuf)>> =
            HashMap::new();
        for directory_entry in directory.flatten() {
            let sidecar_path = directory_entry.path();
            if sidecar_path
                .extension()
                .is_none_or(|extension| extension != "json")
            {
                continue;
            }
            let Ok(metadata_bytes) = fs::read(&sidecar_path) else {
                continue;
            };
            let Ok(metadata) = serde_json::from_slice::<CacheMetadata>(&metadata_bytes) else {
                continue;
            };
            if metadata.source_path.parent() != Some(folder) {
                continue;
            }
            let still_current = current_entries
                .iter()
                .find(|entry| entry.path() == metadata.source_path && entry.copy() == metadata.copy)
                .is_some_and(|entry| entry.source_identity() == metadata.source_identity);
            if still_current {
                if metadata.edit.is_some() {
                    let used = directory_entry.metadata().and_then(|file| file.modified());
                    edits
                        .entry(rohditor_sidecar::PhotoId {
                            path: metadata.source_path,
                            copy: metadata.copy,
                        })
                        .or_default()
                        .push((used.unwrap_or(SystemTime::UNIX_EPOCH), sidecar_path));
                }
                continue;
            }
            removed += usize::from(remove_pair(&sidecar_path));
        }
        for mut used in edits.into_values() {
            used.sort_unstable_by(|left, right| right.cmp(left));
            for (_, sidecar_path) in used.iter().skip(EDITS_KEPT_PER_PHOTO) {
                removed += usize::from(remove_pair(sidecar_path));
            }
        }
        removed
    }
}

/// Date a sidecar to now, so that cleanup keeps an edit the user went back to. Best-effort, like
/// the cleanup itself.
fn mark_used(sidecar_path: &Path) {
    drop(
        OpenOptions::new()
            .write(true)
            .open(sidecar_path)
            .and_then(|file| file.set_modified(SystemTime::now())),
    );
}

/// Remove a cached thumbnail by its sidecar. Returns whether the sidecar is gone.
fn remove_pair(sidecar_path: &Path) -> bool {
    let removed = fs::remove_file(sidecar_path).is_ok();
    // The sibling image shares the sidecar's `<hash>` stem.
    drop(fs::remove_file(sidecar_path.with_extension("jpg")));
    removed
}

#[derive(Debug, Serialize, Deserialize)]
struct CacheMetadata {
    version: u32,
    source_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    copy: Option<u32>,
    source_identity: SourceIdentity,
    max_long_edge: u32,
    jpeg_quality: u8,
    /// The edit it shows; `None` for the camera's embedded preview.
    edit: Option<EditFingerprint>,
    width: u32,
    height: u32,
    captured_at: Option<String>,
}

impl CacheMetadata {
    fn matches(
        &self,
        copy: Option<u32>,
        identity: SourceIdentity,
        options: ThumbnailOptions,
        edit: Option<&EditFingerprint>,
    ) -> bool {
        self.version == CACHE_VERSION
            && self.copy == copy
            && self.source_identity == identity
            && self.max_long_edge == options.max_long_edge()
            && self.jpeg_quality == options.jpeg_quality()
            && self.edit.as_ref() == edit
    }
}

fn cache_key(
    path: &Path,
    copy: Option<u32>,
    identity: SourceIdentity,
    options: ThumbnailOptions,
    edit: Option<&EditFingerprint>,
) -> ThumbnailCacheKey {
    let mut hash = 0xcbf29ce484222325_u64;
    hash_bytes(&mut hash, b"rohditor-catalog-thumbnail-v1\0");
    hash_bytes(&mut hash, path.to_string_lossy().as_bytes());
    hash_bytes(&mut hash, &[0]);
    hash_bytes(&mut hash, &identity.size_bytes.to_le_bytes());
    hash_optional_u128(&mut hash, identity.modified_unix_nanos);
    hash_optional_u64(&mut hash, identity.filesystem_device);
    hash_optional_u64(&mut hash, identity.filesystem_inode);
    hash_bytes(&mut hash, &options.max_long_edge().to_le_bytes());
    hash_bytes(&mut hash, &[options.jpeg_quality()]);
    if let Some(EditFingerprint(edit)) = edit {
        hash_bytes(&mut hash, edit.as_bytes());
    }
    if let Some(copy) = copy {
        hash_bytes(&mut hash, b"\0copy\0");
        hash_bytes(&mut hash, &copy.to_le_bytes());
    }
    ThumbnailCacheKey(format!("{hash:016x}"))
}

fn hash_bytes(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x100000001b3);
    }
}

fn hash_optional_u128(hash: &mut u64, value: Option<u128>) {
    match value {
        Some(value) => {
            hash_bytes(hash, &[1]);
            hash_bytes(hash, &value.to_le_bytes());
        }
        None => hash_bytes(hash, &[0]),
    }
}

fn hash_optional_u64(hash: &mut u64, value: Option<u64>) {
    match value {
        Some(value) => {
            hash_bytes(hash, &[1]);
            hash_bytes(hash, &value.to_le_bytes());
        }
        None => hash_bytes(hash, &[0]),
    }
}

fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), CacheError> {
    let Some(parent) = path.parent() else {
        return Err(CacheError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(io::ErrorKind::InvalidInput, "cache path has no parent"),
        });
    };
    let file_name = path.file_name().map_or_else(
        || "thumbnail-cache-entry".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let sequence = NEXT_TEMP_FILE.fetch_add(1, Ordering::Relaxed);
    let temporary = parent.join(format!(
        ".{file_name}.tmp-{}-{sequence}",
        std::process::id()
    ));
    let result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(|source| CacheError::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use image::{Rgb, RgbImage};

    use crate::scan_folder;

    use super::*;

    static NEXT_TEST_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let id = NEXT_TEST_DIRECTORY.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rohditor-catalog-cache-{}-{id}",
                std::process::id()
            ));
            fs::create_dir(&path).expect("create cache test directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn entry(&self, size_bytes: u64) -> CatalogEntry {
            let path = self.path().join("image.ARW");
            let file = File::create(&path).expect("create cache source file");
            file.set_len(size_bytes).expect("set cache source size");
            scan_folder(self.path())
                .expect("scan cache source directory")
                .into_iter()
                .next()
                .expect("find cache source entry")
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn thumbnail() -> Thumbnail {
        let image = RgbImage::from_pixel(3, 2, Rgb([10, 20, 30]));
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 85)
            .encode_image(&image)
            .expect("encode cache thumbnail");
        Thumbnail::new(3, 2, bytes)
    }

    #[test]
    fn cache_round_trip_uses_the_source_identity() {
        let directory = TestDirectory::new();
        let cache = ThumbnailCache::new(directory.path().join("thumbs"));
        let entry = directory.entry(10);
        let options = ThumbnailOptions::default();
        let expected = thumbnail();
        let captured_at = "2024:01:02 03:04:05";

        assert_eq!(cache.load(&entry, options, None).expect("cache miss"), None);
        cache
            .store(&entry, options, None, &expected, Some(captured_at))
            .expect("store thumbnail");
        let loaded = cache
            .load(&entry, options, None)
            .expect("load thumbnail")
            .expect("cached thumbnail");
        assert_eq!(
            loaded,
            CachedThumbnail {
                thumbnail: expected,
                captured_at: Some(captured_at.to_owned()),
            }
        );

        let changed = directory.entry(11);
        assert_eq!(
            cache
                .load(&changed, options, None)
                .expect("changed cache miss"),
            None
        );
    }

    #[test]
    fn cache_options_are_part_of_the_key() {
        let directory = TestDirectory::new();
        let cache = ThumbnailCache::new(directory.path().join("thumbs"));
        let entry = directory.entry(10);
        let default_options = ThumbnailOptions::default();
        let other_options = ThumbnailOptions::new(256, 90).expect("valid options");

        assert_ne!(
            cache.key_for(&entry, default_options, None),
            cache.key_for(&entry, other_options, None)
        );
    }

    #[test]
    fn each_edit_of_a_photo_has_its_own_thumbnail() {
        let directory = TestDirectory::new();
        let cache = ThumbnailCache::new(directory.path().join("thumbs"));
        let entry = directory.entry(10);
        let options = ThumbnailOptions::default();
        let (first, second) = (
            EditFingerprint::new("first"),
            EditFingerprint::new("second"),
        );
        let stored = |edit| {
            cache
                .load(&entry, options, edit)
                .expect("load thumbnail")
                .is_some()
        };

        cache
            .store(&entry, options, Some(&first), &thumbnail(), None)
            .expect("store the first edit");
        assert!(stored(Some(&first)));
        assert!(!stored(Some(&second)) && !stored(None));
        cache
            .store(&entry, options, Some(&second), &thumbnail(), None)
            .expect("store the second edit");
        assert!(stored(Some(&first)), "undoing an edit finds it again");
    }

    #[test]
    fn cleanup_keeps_the_last_used_edits_and_the_unedited_thumbnail() {
        let directory = TestDirectory::new();
        let cache = ThumbnailCache::new(directory.path().join("thumbs"));
        let entry = directory.entry(10);
        let options = ThumbnailOptions::default();
        cache
            .store(&entry, options, None, &thumbnail(), None)
            .expect("store unedited thumbnail");
        let edits: Vec<_> = (0..EDITS_KEPT_PER_PHOTO + 2)
            .map(|edit| EditFingerprint::new(edit.to_string()))
            .collect();
        for (age, edit) in edits.iter().rev().enumerate() {
            cache
                .store(&entry, options, Some(edit), &thumbnail(), None)
                .expect("store edited thumbnail");
            let key = cache.key_for(&entry, options, Some(edit));
            let stored = SystemTime::now() - std::time::Duration::from_secs(60 * age as u64);
            File::options()
                .write(true)
                .open(cache.metadata_path(&key))
                .and_then(|file| file.set_modified(stored))
                .expect("age the cache entry");
        }
        // Undoing back to the oldest edit makes it the last used one.
        cache
            .load(&entry, options, Some(&edits[0]))
            .expect("load the oldest edit")
            .expect("the oldest edit is cached");

        assert_eq!(
            cache.cleanup_folder(directory.path(), std::slice::from_ref(&entry)),
            2
        );
        let kept = |edit| {
            cache
                .load(&entry, options, edit)
                .expect("load thumbnail")
                .is_some()
        };
        assert!(kept(None));
        let kept: Vec<_> = edits.iter().map(|edit| kept(Some(edit))).collect();
        assert_eq!(kept, [true, false, false, true, true, true]);
    }

    #[test]
    fn malformed_or_corrupt_entries_are_cache_misses() {
        let directory = TestDirectory::new();
        let cache = ThumbnailCache::new(directory.path().join("thumbs"));
        let entry = directory.entry(10);
        let options = ThumbnailOptions::default();
        fs::create_dir_all(cache.root()).expect("create cache directory");
        let key = cache.key_for(&entry, options, None);
        fs::write(cache.metadata_path(&key), b"not json").expect("write bad metadata");
        assert_eq!(
            cache
                .load(&entry, options, None)
                .expect("bad metadata miss"),
            None
        );

        cache
            .store(&entry, options, None, &thumbnail(), None)
            .expect("store valid thumbnail");
        fs::write(cache.image_path(&key), b"not an image").expect("write bad image");
        assert_eq!(
            cache.load(&entry, options, None).expect("bad image miss"),
            None
        );
    }

    #[test]
    fn invalid_thumbnail_is_rejected_before_writing() {
        let directory = TestDirectory::new();
        let cache = ThumbnailCache::new(directory.path().join("thumbs"));
        let entry = directory.entry(10);
        let invalid = Thumbnail::new(3, 2, vec![1, 2, 3]);

        assert!(matches!(
            cache.store(&entry, ThumbnailOptions::default(), None, &invalid, None),
            Err(CacheError::InvalidThumbnail { .. })
        ));
    }

    #[test]
    fn cleanup_folder_removes_stale_entries_and_keeps_current_and_foreign_ones() {
        let directory = TestDirectory::new();
        let other_directory = TestDirectory::new();
        let cache = ThumbnailCache::new(directory.path().join("thumbs"));
        let options = ThumbnailOptions::default();

        // Current file, deleted file, modified file, and a file in another
        // folder that this cleanup must never touch.
        let current = directory.entry(10);
        let deleted = {
            let path = directory.path().join("gone.ARW");
            File::create(&path).expect("create deleted source");
            scan_folder(directory.path())
                .expect("scan before deletion")
                .into_iter()
                .find(|entry| entry.path() == path)
                .expect("find deleted entry")
        };
        let modified = {
            let path = directory.path().join("changed.ARW");
            let file = File::create(&path).expect("create changed source");
            file.set_len(20).expect("set changed source size");
            scan_folder(directory.path())
                .expect("scan before modification")
                .into_iter()
                .find(|entry| entry.path() == path)
                .expect("find changed entry")
        };
        let foreign = other_directory.entry(30);

        for entry in [&current, &deleted, &modified, &foreign] {
            cache
                .store(entry, options, None, &thumbnail(), None)
                .expect("store cleanup fixture");
        }
        fs::remove_file(deleted.path()).expect("delete the gone source");
        let file = File::options()
            .write(true)
            .open(modified.path())
            .expect("open changed source");
        file.set_len(40).expect("modify the changed source");

        let current_entries = scan_folder(directory.path()).expect("scan current folder contents");
        let removed = cache.cleanup_folder(directory.path(), &current_entries);
        assert_eq!(removed, 2);
        assert_eq!(
            cache
                .load(&current, options, None)
                .expect("current entry survives"),
            Some(CachedThumbnail {
                thumbnail: thumbnail(),
                captured_at: None,
            })
        );
        assert_eq!(
            cache
                .load(&foreign, options, None)
                .expect("foreign entry survives"),
            Some(CachedThumbnail {
                thumbnail: thumbnail(),
                captured_at: None,
            })
        );
        assert_eq!(
            cache
                .load(&deleted, options, None)
                .expect("deleted is gone"),
            None
        );
        assert_eq!(
            cache
                .load(&modified, options, None)
                .expect("modified is stale"),
            None
        );

        // A second pass finds nothing left to remove.
        assert_eq!(cache.cleanup_folder(directory.path(), &current_entries), 0);
    }
}
