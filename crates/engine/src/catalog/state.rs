//! UI-thread catalog state.
//!
//! Pure event application with scan and source-identity guards, so results
//! from an earlier scan or a changed file never overwrite current state.
//! Deliberately free of UI toolkit, worker, and texture concerns for testability.

use std::collections::HashMap;
use std::path::Path;

use rohditor_catalog::{PlaceholderReason, ScannedFile, Thumbnail, UnsupportedRaw};
use rohditor_raw::SourceIdentity;
use rohditor_sidecar::PhotoId;

use super::{CatalogEvent, CatalogSource, ThumbnailResult};
use rohditor_sidecar::marks::PhotoMarks;

#[derive(Debug, PartialEq)]
pub enum ThumbnailSlot {
    Pending,
    Ready(Thumbnail),
    Placeholder(PlaceholderReason),
    Failed(String),
    /// An album's photo that is not there any more.
    Missing,
}

/// A version of a photo's file, and which of its thumbnails.
pub type ThumbnailVersion = (SourceIdentity, u64);

#[derive(Debug, Default)]
pub struct CatalogState {
    source: Option<CatalogSource>,
    /// The scan the state belongs to.
    generation: u64,
    /// Changes whenever the list of photos does.
    revision: u64,
    photos: Vec<Photo>,
    index_by_id: HashMap<PhotoId, usize>,
    failure: Option<String>,
    scanning: bool,
    /// The RAW formats of the folder shown that are not supported yet.
    unsupported_raw: Vec<UnsupportedRaw>,
}

#[derive(Debug)]
struct Photo {
    file: ScannedFile,
    slot: ThumbnailSlot,
    /// Counts the changes of `slot`: an edit gives an unchanged file another thumbnail.
    slot_revision: u64,
    /// EXIF capture date, known once the thumbnail resolved.
    captured_at: Option<String>,
    marks: PhotoMarks,
}

impl Photo {
    fn new(file: ScannedFile) -> Self {
        let slot = match file {
            ScannedFile::Found(_) => ThumbnailSlot::Pending,
            ScannedFile::Missing { .. } => ThumbnailSlot::Missing,
        };
        Self {
            file,
            slot,
            slot_revision: 0,
            captured_at: None,
            marks: PhotoMarks::default(),
        }
    }

    fn identity(&self) -> Option<SourceIdentity> {
        self.file.entry().map(|entry| entry.source_identity())
    }
}

impl CatalogState {
    pub fn apply_event(&mut self, event: CatalogEvent) {
        match event {
            CatalogEvent::ScanStarted { generation, source } => {
                // Scanning the same place again replaces its photos when they
                // are known, so that nothing flickers.
                let same = self
                    .source
                    .as_ref()
                    .is_some_and(|current| current.is_same_place(&source));
                if !same {
                    self.set_photos(Vec::new());
                }
                self.source = Some(source);
                self.generation = generation;
                self.failure = None;
                self.scanning = true;
                self.unsupported_raw.clear();
            }
            CatalogEvent::ScanEntries {
                generation,
                files,
                marks,
            } => {
                if generation == self.generation {
                    self.replace_photos(files, &marks);
                    self.scanning = false;
                }
            }
            CatalogEvent::ScanUnsupported {
                generation,
                formats,
            } => {
                if generation == self.generation {
                    self.unsupported_raw = formats;
                }
            }
            CatalogEvent::ScanFailed { generation, reason } => {
                if generation == self.generation {
                    self.set_photos(Vec::new());
                    self.failure = Some(reason);
                    self.scanning = false;
                }
            }
            CatalogEvent::ThumbnailReady {
                generation,
                id,
                identity,
                outcome,
                captured_at,
            } => {
                if generation == self.generation {
                    self.apply_thumbnail(&id, identity, outcome, captured_at);
                }
            }
            // The folder tree's.
            CatalogEvent::FolderListed { .. } => {}
            CatalogEvent::WorkerStopped { message } => {
                self.failure = Some(message);
                self.scanning = false;
            }
        }
    }

    /// Show nothing until the next scan starts.
    pub fn clear(&mut self) {
        self.set_photos(Vec::new());
        self.source = None;
        // What the scan still sends belongs nowhere; scans count up from one.
        self.generation = 0;
        self.failure = None;
        self.scanning = false;
        self.unsupported_raw.clear();
    }

    /// Take over a scan, keeping the thumbnails of photos that did not change.
    fn replace_photos(&mut self, files: Vec<ScannedFile>, marks: &HashMap<PhotoId, PhotoMarks>) {
        let mut known: HashMap<PhotoId, Photo> = std::mem::take(&mut self.photos)
            .into_iter()
            .map(|photo| (photo.file.id(), photo))
            .collect();
        let photos = files.into_iter().map(|file| {
            let mut photo = Photo::new(file);
            let id = photo.file.id();
            photo.marks = marks.get(&id).copied().unwrap_or_default();
            if let Some(old) = known.remove(&id)
                && photo.identity().is_some()
                && old.identity() == photo.identity()
            {
                photo.slot = old.slot;
                photo.slot_revision = old.slot_revision;
                photo.captured_at = old.captured_at;
            }
            photo
        });
        let photos = photos.collect();
        self.set_photos(photos);
    }

    fn set_photos(&mut self, photos: Vec<Photo>) {
        self.index_by_id = photos
            .iter()
            .enumerate()
            .map(|(index, photo)| (photo.file.id(), index))
            .collect();
        self.photos = photos;
        self.revision += 1;
    }

    fn apply_thumbnail(
        &mut self,
        id: &PhotoId,
        identity: SourceIdentity,
        outcome: ThumbnailResult,
        captured_at: Option<String>,
    ) {
        let Some(&index) = self.index_by_id.get(id) else {
            return;
        };
        let photo = &mut self.photos[index];
        // A file replaced since the scan keeps its stale thumbnail out of the
        // catalog; the next scan of the folder picks up the new identity.
        if photo.identity() != Some(identity) {
            return;
        }
        let slot = match outcome {
            ThumbnailResult::Ready(thumbnail) => ThumbnailSlot::Ready(thumbnail),
            ThumbnailResult::Placeholder(reason) => ThumbnailSlot::Placeholder(reason),
            ThumbnailResult::Failed(message) => ThumbnailSlot::Failed(message),
        };
        // Scanning a folder again brings the thumbnails that are already there.
        if photo.slot != slot {
            photo.slot = slot;
            photo.slot_revision += 1;
        }
        photo.captured_at = captured_at;
    }

    /// The folder or album shown.
    pub fn source(&self) -> Option<&CatalogSource> {
        self.source.as_ref()
    }

    /// The folder shown, unless it is an album.
    pub fn folder(&self) -> Option<&Path> {
        match &self.source {
            Some(CatalogSource::Folder(folder)) => Some(folder),
            _ => None,
        }
    }

    /// Changes whenever the list of photos does.
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub fn scanning(&self) -> bool {
        self.scanning
    }

    /// The RAW files of the folder shown that are left out because their format is not supported
    /// yet. Empty for an album and until the folder is scanned.
    pub fn unsupported_raw(&self) -> &[UnsupportedRaw] {
        &self.unsupported_raw
    }

    /// Says that RAW files were left out because their format is not supported yet, for example
    /// `3 RAF, 1 ORF not supported yet`. `None` when there are none.
    pub fn unsupported_raw_note(&self) -> Option<String> {
        if self.unsupported_raw.is_empty() {
            return None;
        }
        let formats: Vec<String> = self
            .unsupported_raw
            .iter()
            .map(|format| format!("{} {}", format.count, format.extension))
            .collect();
        Some(format!("{} not supported yet", formats.join(", ")))
    }

    /// The identities of all photos and virtual copies, missing ones included.
    pub fn ids(&self) -> impl Iterator<Item = PhotoId> + '_ {
        self.photos.iter().map(|photo| photo.file.id())
    }

    /// The paths of all photos, missing ones included.
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.photos.iter().map(|photo| photo.file.path())
    }

    pub fn entry_id(&self, index: usize) -> Option<PhotoId> {
        self.photos.get(index).map(|photo| photo.file.id())
    }

    pub fn entry_path(&self, index: usize) -> Option<&Path> {
        self.photos.get(index).map(|photo| photo.file.path())
    }

    pub fn entry_copy(&self, index: usize) -> Option<u32> {
        self.photos.get(index).and_then(|photo| photo.file.copy())
    }

    pub fn entry_name(&self, index: usize) -> Option<&str> {
        self.photos.get(index).map(|photo| photo.file.file_name())
    }

    /// What tells versions of the file apart; `None` for a missing file.
    pub fn identity(&self, index: usize) -> Option<SourceIdentity> {
        self.photos.get(index).and_then(Photo::identity)
    }

    /// What tells the thumbnails of a photo apart; `None` for a missing file.
    pub fn thumbnail_version(&self, index: usize) -> Option<ThumbnailVersion> {
        let photo = self.photos.get(index)?;
        Some((photo.identity()?, photo.slot_revision))
    }

    pub fn is_missing(&self, index: usize) -> bool {
        matches!(self.slot(index), Some(ThumbnailSlot::Missing))
    }

    pub fn slot(&self, index: usize) -> Option<&ThumbnailSlot> {
        self.photos.get(index).map(|photo| &photo.slot)
    }

    /// EXIF capture date for one entry, available once its thumbnail resolved.
    pub fn capture_date(&self, index: usize) -> Option<&str> {
        self.photos.get(index)?.captured_at.as_deref()
    }

    /// The rating and color label of one entry, as its sidecar had them
    /// when scanned or as [`Self::set_marks`] changed them since.
    pub fn marks(&self, index: usize) -> Option<PhotoMarks> {
        self.photos.get(index).map(|photo| photo.marks)
    }

    /// A photo's or virtual copy's marks were changed in its sidecar. Entries not shown are
    /// ignored.
    pub fn set_marks(&mut self, id: &PhotoId, marks: PhotoMarks) {
        if let Some(&index) = self.index_by_id.get(id) {
            self.photos[index].marks = marks;
        }
    }

    pub fn entry_index_for_id(&self, id: &PhotoId) -> Option<usize> {
        self.index_by_id.get(id).copied()
    }

    /// Look up the original photo entry for `path`.
    pub fn entry_index_for_path(&self, path: &Path) -> Option<usize> {
        self.entry_index_for_id(&PhotoId::original(path))
    }

    /// The name of the folder or album shown.
    pub fn title(&self) -> Option<String> {
        self.source.as_ref().map(CatalogSource::title)
    }

    pub fn entry_count(&self) -> usize {
        self.photos.len()
    }

    /// Entries whose thumbnail outcome (ready, placeholder, failure, or missing)
    /// is known.
    pub fn resolved_count(&self) -> usize {
        self.slots()
            .filter(|slot| !matches!(slot, ThumbnailSlot::Pending))
            .count()
    }

    pub fn ready_count(&self) -> usize {
        self.slots()
            .filter(|slot| matches!(slot, ThumbnailSlot::Ready(_)))
            .count()
    }

    pub fn placeholder_count(&self) -> usize {
        self.slots()
            .filter(|slot| matches!(slot, ThumbnailSlot::Placeholder(_)))
            .count()
    }

    pub fn failure_count(&self) -> usize {
        self.slots()
            .filter(|slot| matches!(slot, ThumbnailSlot::Failed(_)))
            .count()
    }

    pub fn pending_count(&self) -> usize {
        self.entry_count() - self.resolved_count()
    }

    /// Encoded bytes retained by ready thumbnails.
    pub fn resident_thumbnail_bytes(&self) -> usize {
        self.slots()
            .filter_map(|slot| match slot {
                ThumbnailSlot::Ready(thumbnail) => Some(thumbnail.bytes().len()),
                _ => None,
            })
            .sum()
    }

    fn slots(&self) -> impl Iterator<Item = &ThumbnailSlot> {
        self.photos.iter().map(|photo| &photo.slot)
    }

    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use rohditor_catalog::{CatalogEntry, scan_files, scan_folder};

    use super::*;
    use crate::catalog::test_directory::TestDirectory;

    fn scan(directory: &TestDirectory) -> Vec<CatalogEntry> {
        scan_folder(directory.path()).expect("scan catalog state test folder")
    }

    #[test]
    fn a_cleared_catalog_ignores_the_rest_of_its_scan() {
        let directory = TestDirectory::new();
        let mut state = CatalogState::default();
        let source = CatalogSource::Folder(directory.path().to_path_buf());
        start(&mut state, 1, source);
        state.clear();
        state.apply_event(CatalogEvent::ScanEntries {
            generation: 1,
            files: scan_files(&[directory.create_arw("a.arw")]),
            marks: HashMap::new(),
        });
        assert_eq!((state.entry_count(), state.source()), (0, None));
        assert!(!state.scanning());
    }

    #[test]
    fn unsupported_formats_belong_to_the_scan_that_found_them() {
        let directory = TestDirectory::new();
        let source = CatalogSource::Folder(directory.path().to_path_buf());
        let raf = |count| {
            vec![UnsupportedRaw {
                extension: "RAF".to_owned(),
                count,
            }]
        };
        let mut state = CatalogState::default();
        start(&mut state, 2, source.clone());
        state.apply_event(CatalogEvent::ScanUnsupported {
            generation: 1,
            formats: raf(9),
        });
        assert!(state.unsupported_raw().is_empty());
        assert_eq!(state.unsupported_raw_note(), None);
        state.apply_event(CatalogEvent::ScanUnsupported {
            generation: 2,
            formats: raf(3),
        });
        assert_eq!(state.unsupported_raw(), raf(3));
        assert_eq!(
            state.unsupported_raw_note().as_deref(),
            Some("3 RAF not supported yet")
        );
        // A new scan, and clearing, forget them until the scan reports again.
        start(&mut state, 3, source);
        assert!(state.unsupported_raw().is_empty());
        state.apply_event(CatalogEvent::ScanUnsupported {
            generation: 3,
            formats: raf(1),
        });
        state.clear();
        assert!(state.unsupported_raw().is_empty());
    }

    fn start(state: &mut CatalogState, generation: u64, source: CatalogSource) {
        state.apply_event(CatalogEvent::ScanStarted { generation, source });
    }

    fn entries(state: &mut CatalogState, generation: u64, files: Vec<ScannedFile>) {
        let marks = HashMap::new();
        state.apply_event(CatalogEvent::ScanEntries {
            generation,
            files,
            marks,
        });
    }

    fn apply_scan(
        state: &mut CatalogState,
        generation: u64,
        folder: &Path,
        found: Vec<CatalogEntry>,
    ) {
        start(
            state,
            generation,
            CatalogSource::Folder(folder.to_path_buf()),
        );
        let files = found.into_iter().map(ScannedFile::Found).collect();
        entries(state, generation, files);
    }

    fn apply_album(state: &mut CatalogState, generation: u64, photos: Vec<PathBuf>) {
        let files = scan_files(&photos);
        let name = "Best".to_owned();
        let photos = photos.into_iter().map(PhotoId::original).collect();
        start(state, generation, CatalogSource::Album { name, photos });
        entries(state, generation, files);
    }

    /// Resolve the thumbnail of `path` with a message to recognise it by.
    fn resolve(state: &mut CatalogState, generation: u64, path: &Path, message: &str) {
        let identity = scan_files(&[path.to_path_buf()])[0]
            .entry()
            .expect("the file exists")
            .source_identity();
        state.apply_event(CatalogEvent::ThumbnailReady {
            generation,
            id: PhotoId::original(path),
            identity,
            outcome: ThumbnailResult::Failed(message.to_owned()),
            captured_at: Some("2024:05:06 07:08:09".to_owned()),
        });
    }

    fn is_resolved(state: &CatalogState, index: usize, message: &str) -> bool {
        matches!(state.slot(index), Some(ThumbnailSlot::Failed(reason)) if reason == message)
    }

    #[test]
    fn entry_accessors_mirror_scan_results() {
        let directory = TestDirectory::new();
        directory.create_arw("a.arw");

        let mut state = CatalogState::default();
        apply_scan(&mut state, 1, directory.path(), scan(&directory));

        assert_eq!(state.entry_name(0), Some("a.arw"));
        assert!(state.entry_path(0).expect("entry path").ends_with("a.arw"));
        assert_eq!(state.folder(), Some(directory.path()));
        assert!(matches!(state.slot(0), Some(ThumbnailSlot::Pending)));
        assert!(state.identity(0).is_some());
        assert_eq!(state.entry_name(1), None);
        assert_eq!(state.entry_path(1), None);
        assert_eq!(state.slot(1), None);
        let name = directory.path().file_name().expect("test folder name");
        assert_eq!(state.title(), Some(name.to_string_lossy().into_owned()));
        assert_eq!(state.entry_count(), 1);
        assert_eq!(state.resolved_count(), 0);
        assert_eq!(state.pending_count(), 1);
        assert!(!state.scanning());
        assert_eq!(state.failure(), None);
    }

    #[test]
    fn results_of_an_earlier_scan_or_version_of_a_file_never_apply() {
        let directory = TestDirectory::new();
        let first = directory.create_arw("a.arw");
        let second = directory.create_arw("b.arw");
        let found = scan(&directory);
        let identity = found[0].source_identity();

        let mut state = CatalogState::default();
        apply_scan(&mut state, 1, directory.path(), found.clone());
        apply_scan(&mut state, 2, directory.path(), found);

        resolve(&mut state, 1, &first, "old scan");
        assert_eq!(state.resolved_count(), 0);
        entries(&mut state, 1, Vec::new());
        assert_eq!(state.entry_count(), 2);
        state.apply_event(CatalogEvent::ScanFailed {
            generation: 1,
            reason: "old scan".to_owned(),
        });
        assert_eq!(state.failure(), None);

        // A result whose source changed since the scan is rejected.
        let mut replaced = identity;
        replaced.size_bytes += 17;
        state.apply_event(CatalogEvent::ThumbnailReady {
            generation: 2,
            id: PhotoId::original(first),
            identity: replaced,
            outcome: ThumbnailResult::Failed("changed file".to_owned()),
            captured_at: None,
        });
        assert_eq!(state.resolved_count(), 0);

        // Matching results apply to their own entries only.
        resolve(&mut state, 2, &second, "unreadable");
        assert_eq!(state.resolved_count(), 1);
        assert!(is_resolved(&state, 1, "unreadable"));
        assert!(matches!(state.slot(0), Some(ThumbnailSlot::Pending)));
        assert_eq!(state.capture_date(1), Some("2024:05:06 07:08:09"));
        assert_eq!(state.capture_date(0), None);
    }

    #[test]
    fn scanning_again_keeps_the_thumbnails_of_unchanged_photos() {
        let directory = TestDirectory::new();
        let kept = directory.create_arw("b.arw");
        let changed = directory.create_arw("c.arw");
        let mut state = CatalogState::default();
        apply_scan(&mut state, 1, directory.path(), scan(&directory));
        resolve(&mut state, 1, &kept, "kept");
        resolve(&mut state, 1, &changed, "changed");
        let revision = state.revision();

        // A new photo shifts the others.
        directory.create_arw("a.arw");
        std::fs::write(&changed, b"longer now").expect("change a photo");
        start(
            &mut state,
            2,
            CatalogSource::Folder(directory.path().to_path_buf()),
        );
        assert!(state.scanning());
        assert_eq!(state.entry_count(), 2, "shown until the scan is done");
        assert_eq!(state.revision(), revision);

        let files = scan(&directory).into_iter().map(ScannedFile::Found);
        let files = files.collect();
        entries(&mut state, 2, files);
        assert_ne!(state.revision(), revision);
        assert!(matches!(state.slot(0), Some(ThumbnailSlot::Pending)));
        assert!(is_resolved(&state, 1, "kept"));
        assert!(state.capture_date(1).is_some());
        assert!(matches!(state.slot(2), Some(ThumbnailSlot::Pending)));
        assert_eq!(state.capture_date(2), None);
    }

    #[test]
    fn an_album_marks_missing_photos_and_takes_them_back() {
        let directory = TestDirectory::new();
        let here = directory.create_arw("a.arw");
        let gone = directory.path().join("gone.arw");
        let mut state = CatalogState::default();
        apply_album(&mut state, 1, vec![gone.clone(), here.clone()]);

        assert_eq!(state.title().as_deref(), Some("Best"));
        assert_eq!(state.folder(), None);
        assert_eq!(state.paths().collect::<Vec<_>>(), [&here, &gone]);
        assert!(!state.is_missing(0));
        assert!(state.is_missing(1));
        assert_eq!(state.entry_name(1), Some("gone.arw"));
        assert_eq!(state.identity(1), None);
        assert_eq!(state.pending_count(), 1, "nothing to wait for");

        directory.create_arw("gone.arw");
        apply_album(&mut state, 2, vec![gone, here]);
        assert!(matches!(state.slot(1), Some(ThumbnailSlot::Pending)));
    }

    #[test]
    fn another_source_starts_empty() {
        let directory = TestDirectory::new();
        directory.create_arw("a.arw");
        let mut state = CatalogState::default();
        apply_scan(&mut state, 1, directory.path(), scan(&directory));

        start(&mut state, 2, CatalogSource::Folder("/elsewhere".into()));
        assert_eq!(state.entry_count(), 0);
        assert_eq!(
            state.entry_index_for_path(&directory.path().join("a.arw")),
            None
        );
    }

    #[test]
    fn scan_failures_are_reported_and_a_new_scan_clears_them() {
        let directory = TestDirectory::new();
        directory.create_arw("a.arw");
        let mut state = CatalogState::default();
        apply_scan(&mut state, 1, directory.path(), scan(&directory));

        let folder = CatalogSource::Folder(directory.path().to_path_buf());
        start(&mut state, 2, folder);
        assert!(state.scanning());
        state.apply_event(CatalogEvent::ScanFailed {
            generation: 2,
            reason: "permission denied".to_owned(),
        });
        assert_eq!(state.failure(), Some("permission denied"));
        assert_eq!(state.entry_count(), 0);
        assert_eq!(state.pending_count(), 0);
        assert!(!state.scanning());

        apply_scan(&mut state, 3, directory.path(), scan(&directory));
        assert_eq!(state.failure(), None);

        state.apply_event(CatalogEvent::WorkerStopped {
            message: "worker stopped".to_owned(),
        });
        assert_eq!(state.failure(), Some("worker stopped"));
    }
}
