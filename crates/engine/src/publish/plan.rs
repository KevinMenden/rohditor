//! What publishing an album would do.

use std::collections::HashSet;
use std::path::Path;

use rohditor_sidecar::PhotoId;

use super::fingerprint::Fingerprinter;
use super::record::{PublishRecord, PublishedFile};

/// How a photo of the album compares with what was published of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishState {
    /// It has no published file, or that is gone from the folder or was replaced by another one.
    New,
    /// Exporting it now would give another file.
    Changed,
    UpToDate,
    /// The photo itself is not there, for example on an unplugged drive. It is left as it is.
    Missing,
}

impl PublishState {
    /// Whether a publish exports the photo.
    #[must_use]
    pub const fn is_exported(self) -> bool {
        matches!(self, Self::New | Self::Changed)
    }
}

/// One photo of the album.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedPhoto {
    pub photo: PhotoId,
    pub state: PublishState,
    /// What an export would be made from. `None` when the photo's files cannot be read, which
    /// its export then reports.
    pub(super) fingerprint: Option<String>,
}

/// What a publish would do, from [`Publisher::plan`](super::Publisher::plan).
#[derive(Debug, Clone)]
pub struct PublishPlan {
    /// In the order of the album.
    photos: Vec<PlannedPhoto>,
    leftovers: Vec<PublishedFile>,
    pub(super) record: PublishRecord,
}

impl PublishPlan {
    /// Compare `photos` with `record`, for files in `folder` that end in `extension`.
    pub(super) fn new(
        photos: &[PhotoId],
        folder: &Path,
        extension: &str,
        record: PublishRecord,
        fingerprints: &Fingerprinter,
    ) -> Self {
        let photos: Vec<_> = (photos.iter())
            .map(|photo| {
                let published = published_file(&record, photo, folder, extension);
                plan_photo(photo, published, fingerprints)
            })
            .collect();
        let in_album: HashSet<&PhotoId> = photos.iter().map(|planned| &planned.photo).collect();
        let leftovers = (record.files().iter())
            .filter(|file| {
                let current = in_album.contains(&file.photo) && fits(file, folder, extension);
                !current && file.path.is_file()
            })
            .cloned()
            .collect();
        Self {
            photos,
            leftovers,
            record,
        }
    }

    #[must_use]
    pub fn photos(&self) -> &[PlannedPhoto] {
        &self.photos
    }

    /// The published files that no photo of the album has any more: their photo left the album, or
    /// it is published in another format or folder now.
    #[must_use]
    pub fn leftovers(&self) -> &[PublishedFile] {
        &self.leftovers
    }

    /// Export the photos that are up to date once more too, in place of their files.
    pub fn publish_all_again(&mut self) {
        for planned in &mut self.photos {
            if planned.state == PublishState::UpToDate {
                planned.state = PublishState::Changed;
            }
        }
    }

    /// How many photos a publish exports.
    #[must_use]
    pub fn exported(&self) -> usize {
        (self.photos.iter())
            .filter(|planned| planned.state.is_exported())
            .count()
    }

    #[must_use]
    pub fn count(&self, state: PublishState) -> usize {
        (self.photos.iter())
            .filter(|planned| planned.state == state)
            .count()
    }
}

/// The file that `photo` has, or had, in `folder` in the format with this `extension`.
pub(super) fn published_file<'a>(
    record: &'a PublishRecord,
    photo: &PhotoId,
    folder: &Path,
    extension: &str,
) -> Option<&'a PublishedFile> {
    (record.files().iter()).find(|file| file.photo == *photo && fits(file, folder, extension))
}

fn fits(file: &PublishedFile, folder: &Path, extension: &str) -> bool {
    file.path.parent() == Some(folder) && file.path.extension().is_some_and(|own| own == extension)
}

fn plan_photo(
    photo: &PhotoId,
    published: Option<&PublishedFile>,
    fingerprints: &Fingerprinter,
) -> PlannedPhoto {
    let (state, fingerprint) = if photo_exists(photo) {
        let fingerprint = fingerprints.of(photo).ok();
        let state = match published {
            Some(file) if file.path.is_file() => {
                if fingerprint.is_some() && file.fingerprint == fingerprint {
                    PublishState::UpToDate
                } else {
                    PublishState::Changed
                }
            }
            _ => PublishState::New,
        };
        (state, fingerprint)
    } else {
        (PublishState::Missing, None)
    };
    PlannedPhoto {
        photo: photo.clone(),
        state,
        fingerprint,
    }
}

/// Whether the photo can be published. A virtual copy exists while its sidecar does.
#[must_use]
pub fn photo_exists(photo: &PhotoId) -> bool {
    photo.path().is_file()
        && (photo.is_original()
            || photo
                .sidecar_path()
                .is_some_and(|sidecar| sidecar.is_file()))
}
