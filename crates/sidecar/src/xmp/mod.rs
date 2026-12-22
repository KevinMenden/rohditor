//! Reading and merging the **XMP sidecar** other editors keep beside a RAW file.
//!
//! Lightroom and Capture One write `photo.xmp`, darktable writes `photo.ARW.xmp`. They hold
//! the rating, color label and keywords this crate also knows as **Marks** and keywords, next
//! to much more (develop settings, edit history) that Rohditor must never lose. So reading
//! takes only those three things, and writing is a *merge*: [`merge`] returns the file's own
//! text with just those properties changed, and everything else byte for byte as it was.
//!
//! Reading and merging are pure over text; [`write_xmp_sidecar`] replaces the files
//! transactionally. Rohditor's recipe never goes into an XMP file.

mod edit;
mod merge;
mod scan;
#[cfg(test)]
mod tests;
mod write;

use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;
use tracing::warn;

use crate::marks::{ColorLabel, MAX_RATING, PhotoMarks, PickFlag};
use crate::photo_metadata::normalize_keywords;
use scan::{Property, scan};

pub use merge::{XmpUpdate, merge};
pub use write::write_xmp_sidecar;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum XmpError {
    #[error("not readable as XMP: {0}")]
    Malformed(String),
    #[error("the file has no rdf:Description to put the properties in")]
    NoDescription,
    #[error("the prefix {0} is bound to another namespace in the file")]
    PrefixConflict(&'static str),
}

/// What an XMP file says about a photo: its rating (or rejection) and label as **Marks**,
/// and its keywords.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XmpMetadata {
    /// `xmp:Rating` -1 is [`PickFlag::Rejected`]; XMP has no pick.
    pub marks: PhotoMarks,
    pub keywords: Vec<String>,
}

/// The rating, label and keywords in the XMP text `xml`. A property that is missing or that
/// Rohditor cannot map (a rating of 9, a label that is not one of its colors) is left out.
pub fn parse(xml: &str) -> Result<XmpMetadata, XmpError> {
    let scan = scan(xml)?;
    let first = |property| {
        scan.occurrences(property)
            .find_map(|value| value.items.first())
    };
    let mut marks = PhotoMarks::default();
    match first(Property::Rating).and_then(|text| parse_rating(text)) {
        Some(-1) => marks.flag = PickFlag::Rejected,
        Some(stars) => marks.rating = u8::try_from(stars).unwrap_or(0),
        None => {}
    }
    marks.label = first(Property::Label).and_then(|text| ColorLabel::from_stable_name(text));

    let mut keywords: Vec<String> = scan
        .occurrences(Property::Subject)
        .flat_map(|value| value.items.iter().cloned())
        .collect();
    // `Place|Europe|Paris` is the keywords Place, Europe and Paris.
    keywords.extend(
        scan.occurrences(Property::HierarchicalSubject)
            .flat_map(|value| &value.items)
            .flat_map(|path| path.split('|').map(str::to_owned)),
    );
    Ok(XmpMetadata {
        marks,
        keywords: normalize_keywords(&keywords),
    })
}

/// A rating from -1 to [`MAX_RATING`]; other numbers are not ratings Rohditor knows.
pub(crate) fn parse_rating(text: &str) -> Option<i8> {
    // Some writers give "3.0" or "+3".
    let value = text.trim().parse::<f64>().ok()?;
    let whole = value.round();
    (value.is_finite() && (-1.0..=f64::from(MAX_RATING)).contains(&whole)).then_some(whole as i8)
}

/// The XMP files that exist beside `source`, in the order they are preferred:
/// `photo.xmp` (Lightroom, Capture One) before `photo.ARW.xmp` (darktable).
pub fn existing_paths(source: &Path) -> Vec<PathBuf> {
    candidate_paths(source)
        .into_iter()
        .filter(|path| path.is_file())
        .collect()
}

/// Where an XMP file is created for `source` when there is none: `photo.xmp`.
pub fn default_path(source: &Path) -> PathBuf {
    source.with_extension("xmp")
}

fn candidate_paths(source: &Path) -> Vec<PathBuf> {
    let Some(file_name) = source.file_name() else {
        return Vec::new();
    };
    let mut appended = file_name.to_owned();
    appended.push(".xmp");
    let beside = source.with_file_name(appended);
    let mut paths = vec![default_path(source)];
    if beside != paths[0] {
        paths.push(beside);
    }
    paths
}

/// The metadata of the first XMP file beside `source`, or `None` if there is none or it
/// cannot be read: another editor's file must never keep a photo from being listed.
pub fn read_beside(source: &Path) -> Option<(PathBuf, XmpMetadata)> {
    let path = existing_paths(source).into_iter().next()?;
    let text = match fs::read(&path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) => {
            warn!(%error, path = %path.display(), "could not read XMP sidecar");
            return None;
        }
    };
    match parse(&text) {
        Ok(metadata) => Some((path, metadata)),
        Err(error) => {
            warn!(%error, path = %path.display(), "could not parse XMP sidecar");
            None
        }
    }
}
