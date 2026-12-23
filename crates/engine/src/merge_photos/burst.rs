//! The steps of merging the files of a burst, free of threads. The background job runs them, and
//! so does the command line app.

use std::path::{Path, PathBuf};

use rohditor_core::ExportError;
use rohditor_merge::{
    BurstMerge, IsCancelled, MergeError, MergeStrength, Mismatch, check_compatible,
    check_supported, sharpness,
};
use rohditor_raw::{RawDecoder, RawError, RawFileInfo, RawFrame};
use rohditor_sidecar::{PhotoId, SidecarError};
use thiserror::Error;

/// Tries at finding a free name for the merged photo.
const MAX_NAMES: u32 = 10_000;

/// Why photos could not be merged.
#[derive(Debug, Error)]
pub enum MergePhotosError {
    #[error("merging needs at least two different photos")]
    TooFewPhotos,
    /// It names the photo.
    #[error(transparent)]
    Read(#[from] RawError),
    #[error("{} cannot be merged with {}: {source}", name(photo), name(base))]
    Mismatch {
        photo: PathBuf,
        base: PathBuf,
        #[source]
        source: Mismatch,
    },
    #[error("{}: {source}", name(photo))]
    Photo {
        photo: PathBuf,
        #[source]
        source: MergeError,
    },
    #[error("could not finish the merge: {0}")]
    Finish(#[source] MergeError),
    #[error("could not load the edits of the base photo: {0}")]
    BaseEdits(#[source] SidecarError),
    #[error("there is no free name for the merged photo next to {}", .0.display())]
    NoFreeName(PathBuf),
    #[error("could not save the merged photo: {0}")]
    Write(#[from] ExportError),
    #[error("merging was cancelled")]
    Cancelled,
}

/// What a merge is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeStep {
    /// Looking for the sharpest photo. `number` counts from one.
    MeasuringSharpness {
        number: usize,
        total: usize,
    },
    /// Adding photos to the base photo, which is not counted.
    Merging {
        number: usize,
        total: usize,
    },
    Saving,
}

/// The files of a burst. Photos are decoded one at a time, and again for the merge after their
/// sharpness was measured, so a long burst does not have to fit in memory.
pub struct BurstFiles<'a> {
    pub decoder: &'a dyn RawDecoder,
    pub photos: &'a [PathBuf],
    pub is_cancelled: IsCancelled<'a>,
}

impl BurstFiles<'_> {
    /// Checks by the metadata alone that every photo can be merged with the one at `reference`.
    ///
    /// # Errors
    /// The first problem found.
    pub fn check(&self, reference: usize) -> Result<(), MergePhotosError> {
        if self.photos.len() < 2 {
            return Err(MergePhotosError::TooFewPhotos);
        }
        let base = &self.photos[reference];
        let expected = self.probe(base)?;
        check_supported(&expected).map_err(|source| in_photo(base, source))?;
        for photo in self.photos {
            self.checkpoint()?;
            check_compatible(&expected, &self.probe(photo)?).map_err(|source| {
                MergePhotosError::Mismatch {
                    photo: photo.clone(),
                    base: base.clone(),
                    source,
                }
            })?;
        }
        Ok(())
    }

    /// The position of the sharpest photo, the first one if several are equally sharp.
    ///
    /// # Errors
    /// When a photo cannot be read or measured, or after a cancel.
    pub fn sharpest(&self, progress: &mut dyn FnMut(MergeStep)) -> Result<usize, MergePhotosError> {
        let mut best = (0, f64::NEG_INFINITY);
        for (index, photo) in self.photos.iter().enumerate() {
            progress(MergeStep::MeasuringSharpness {
                number: index + 1,
                total: self.photos.len(),
            });
            let score = sharpness(&self.decode(photo)?, self.is_cancelled)
                .map_err(|source| in_photo(photo, source))?;
            if score > best.1 {
                best = (index, score);
            }
        }
        Ok(best.0)
    }

    /// Merges the other photos into the one at `base`.
    ///
    /// # Errors
    /// When a photo cannot be read or merged, or after a cancel.
    pub fn merge(
        &self,
        base: usize,
        strength: MergeStrength,
        progress: &mut dyn FnMut(MergeStep),
    ) -> Result<RawFrame, MergePhotosError> {
        let photo = &self.photos[base];
        let mut burst = BurstMerge::new(self.decode(photo)?, strength, self.is_cancelled)
            .map_err(|source| in_photo(photo, source))?;
        let others = (self.photos.iter().enumerate()).filter(|(index, _)| *index != base);
        for (done, (_, photo)) in others.enumerate() {
            progress(MergeStep::Merging {
                number: done + 1,
                total: self.photos.len() - 1,
            });
            burst
                .add(&self.decode(photo)?, self.is_cancelled)
                .map_err(|source| in_photo(photo, source))?;
        }
        burst
            .finish(self.is_cancelled)
            .map_err(|source| match source {
                MergeError::Cancelled => MergePhotosError::Cancelled,
                source => MergePhotosError::Finish(source),
            })
    }

    fn probe(&self, photo: &Path) -> Result<RawFileInfo, MergePhotosError> {
        Ok(self.decoder.probe(photo)?)
    }

    fn decode(&self, photo: &Path) -> Result<RawFrame, MergePhotosError> {
        self.checkpoint()?;
        Ok(self.decoder.decode(photo)?)
    }

    pub(super) fn checkpoint(&self) -> Result<(), MergePhotosError> {
        if (self.is_cancelled)() {
            Err(MergePhotosError::Cancelled)
        } else {
            Ok(())
        }
    }
}

fn in_photo(photo: &Path, source: MergeError) -> MergePhotosError {
    match source {
        MergeError::Cancelled => MergePhotosError::Cancelled,
        source => MergePhotosError::Photo {
            photo: photo.to_owned(),
            source,
        },
    }
}

fn name(photo: &Path) -> String {
    let name = photo.file_name().unwrap_or(photo.as_os_str());
    name.to_string_lossy().into_owned()
}

/// Where the merged photo goes: `<name>-merged.dng` beside the base photo.
#[must_use]
pub fn merged_path(base: &Path) -> PathBuf {
    numbered_path(base, None)
}

fn numbered_path(base: &Path, number: Option<u32>) -> PathBuf {
    let mut name = base.file_stem().unwrap_or_default().to_owned();
    name.push("-merged");
    if let Some(number) = number {
        name.push(format!("-{number}"));
    }
    name.push(".dng");
    base.with_file_name(name)
}

/// [`merged_path`], with a number when that name is taken. The edits of a merged photo that was
/// deleted also take its name: the new photo must not open with them.
pub(super) fn free_merged_path(base: &Path) -> Result<PathBuf, MergePhotosError> {
    std::iter::once(None)
        .chain((1..MAX_NAMES).map(Some))
        .map(|number| numbered_path(base, number))
        .find(|path| !is_taken(path))
        .ok_or_else(|| MergePhotosError::NoFreeName(base.to_owned()))
}

fn is_taken(path: &Path) -> bool {
    path.exists()
        || PhotoId::original(path)
            .sidecar_path()
            .is_some_and(|sidecar| sidecar.exists())
        || !rohditor_sidecar::list_copy_numbers(path).is_empty()
}
