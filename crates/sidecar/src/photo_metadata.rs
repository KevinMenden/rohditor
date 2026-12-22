//! A photo's **Photo metadata**: title, caption, **Keywords**, creator and copyright.
//!
//! Library metadata like the [marks](crate::marks), not edits: they are stored in the photo's
//! sidecar beside its recipe and never reach the recipe or a render. An export writes them
//! into the finished file.

mod shared;

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

pub use shared::{MetadataChange, SharedMetadata, has_keyword};

/// What the user wrote about a photo. An empty text is one the user has not given.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PhotoMetadata {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// May have several lines.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub caption: String,
    /// `None` until keywords are set here: the photo then shows those of its XMP sidecar. An
    /// empty list means that they were taken away, so the XMP file's do not come back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub creator: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub copyright: String,
}

impl PhotoMetadata {
    /// Whether there is nothing to store.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The same metadata with the texts trimmed, and the keywords trimmed and without
    /// duplicates.
    #[must_use]
    pub fn normalized(self) -> Self {
        let trim = |text: String| text.trim().to_owned();
        Self {
            title: trim(self.title),
            caption: trim(self.caption),
            keywords: self.keywords.map(|keywords| normalize_keywords(&keywords)),
            creator: trim(self.creator),
            copyright: trim(self.copyright),
        }
    }
}

/// Trim whitespace, drop blanks, and deduplicate keywords case-insensitively
/// while preserving the first occurrence's casing.
pub fn normalize_keywords(keywords: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for keyword in keywords {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_lowercase();
        if seen.insert(lower) {
            normalized.push(trimmed.to_owned());
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizing_trims_texts_and_keywords_and_keeps_cleared_ones_apart_from_unset() {
        let metadata = PhotoMetadata {
            title: "  Heron ".to_owned(),
            caption: "At dawn.\nLow tide. \n".to_owned(),
            keywords: Some(["bird ", "", "Bird", "sea"].map(str::to_owned).to_vec()),
            creator: " ".to_owned(),
            ..PhotoMetadata::default()
        }
        .normalized();
        assert_eq!(metadata.title, "Heron");
        assert_eq!(metadata.caption, "At dawn.\nLow tide.");
        assert_eq!(
            metadata.keywords,
            Some(vec!["bird".to_owned(), "sea".to_owned()])
        );
        assert_eq!(metadata.creator, "");

        let cleared = PhotoMetadata {
            keywords: Some(vec![" ".to_owned()]),
            ..PhotoMetadata::default()
        }
        .normalized();
        assert_eq!(cleared.keywords, Some(Vec::new()));
        assert!(!cleared.is_empty());
        assert!(PhotoMetadata::default().is_empty());
    }
}
