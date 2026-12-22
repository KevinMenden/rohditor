//! Editing the **Photo metadata** of several photos at once: what they have in common, and a
//! change that leaves alone what they do not.

use super::PhotoMetadata;
use crate::photo_metadata::normalize_keywords;

/// The metadata of one or more photos, as a form shows it. A text is `None` where the photos
/// differ.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharedMetadata {
    pub title: Option<String>,
    pub caption: Option<String>,
    pub creator: Option<String>,
    pub copyright: Option<String>,
    /// The **Keywords** every photo has.
    pub keywords: Vec<String>,
    /// Those only some of the photos have.
    pub other_keywords: Vec<String>,
}

/// One change to the metadata of a set of photos. The default changes nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetadataChange {
    /// The new texts; empty takes a text away, `None` leaves each photo's own.
    pub title: Option<String>,
    pub caption: Option<String>,
    pub creator: Option<String>,
    pub copyright: Option<String>,
    /// Each photo keeps its other **Keywords**.
    pub added_keywords: Vec<String>,
    pub removed_keywords: Vec<String>,
}

impl SharedMetadata {
    pub fn of(photos: &[PhotoMetadata]) -> Self {
        let keywords = |photo: &PhotoMetadata| photo.keywords.clone().unwrap_or_default();
        let all = normalize_keywords(&photos.iter().flat_map(keywords).collect::<Vec<_>>());
        let (shared, other) = all.into_iter().partition(|keyword| {
            photos
                .iter()
                .all(|photo| has_keyword(photo.keywords.as_deref().unwrap_or_default(), keyword))
        });
        Self {
            title: same(photos, |photo| &photo.title),
            caption: same(photos, |photo| &photo.caption),
            creator: same(photos, |photo| &photo.creator),
            copyright: same(photos, |photo| &photo.copyright),
            keywords: shared,
            other_keywords: other,
        }
    }

    /// The change that makes `keywords` the ones every photo has.
    pub fn keyword_change(&self, keywords: &[String]) -> MetadataChange {
        let wanted = normalize_keywords(keywords);
        // Compared exactly, so that the case of a keyword can be corrected.
        let missing = |from: &[String], keyword: &String| !from.contains(keyword);
        MetadataChange {
            added_keywords: wanted
                .iter()
                .filter(|keyword| missing(&self.keywords, keyword))
                .cloned()
                .collect(),
            removed_keywords: self
                .keywords
                .iter()
                .filter(|keyword| missing(&wanted, keyword))
                .cloned()
                .collect(),
            ..MetadataChange::default()
        }
    }

    /// What the photos have in common after `change`.
    #[must_use]
    pub fn with(self, change: &MetadataChange) -> Self {
        let text = |old: Option<String>, new: &Option<String>| match new {
            Some(new) => Some(new.trim().to_owned()),
            None => old,
        };
        let mut other = change.keywords_of(self.other_keywords);
        other.retain(|keyword| !has_keyword(&change.added_keywords, keyword));
        Self {
            title: text(self.title, &change.title),
            caption: text(self.caption, &change.caption),
            creator: text(self.creator, &change.creator),
            copyright: text(self.copyright, &change.copyright),
            keywords: change.keywords_of(self.keywords),
            other_keywords: other,
        }
    }
}

impl MetadataChange {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn changes_keywords(&self) -> bool {
        !self.added_keywords.is_empty() || !self.removed_keywords.is_empty()
    }

    /// The metadata of one photo after this change.
    #[must_use]
    pub fn apply(&self, photo: PhotoMetadata) -> PhotoMetadata {
        let text = |old: String, new: &Option<String>| new.clone().unwrap_or(old);
        PhotoMetadata {
            title: text(photo.title, &self.title),
            caption: text(photo.caption, &self.caption),
            keywords: if self.changes_keywords() {
                Some(self.keywords_of(photo.keywords.unwrap_or_default()))
            } else {
                photo.keywords
            },
            creator: text(photo.creator, &self.creator),
            copyright: text(photo.copyright, &self.copyright),
        }
        .normalized()
    }

    /// `keywords` without the removed ones and with the added ones. An added one replaces the
    /// same keyword in another case.
    fn keywords_of(&self, mut keywords: Vec<String>) -> Vec<String> {
        keywords.retain(|keyword| {
            !has_keyword(&self.removed_keywords, keyword)
                && !has_keyword(&self.added_keywords, keyword)
        });
        keywords.extend(self.added_keywords.iter().cloned());
        normalize_keywords(&keywords)
    }
}

/// Whether `keyword` is one of `keywords`, whatever the case.
pub fn has_keyword(keywords: &[String], keyword: &str) -> bool {
    let keyword = keyword.to_lowercase();
    keywords.iter().any(|one| one.to_lowercase() == keyword)
}

/// The text all photos have, if it is the same.
fn same(photos: &[PhotoMetadata], text: impl Fn(&PhotoMetadata) -> &String) -> Option<String> {
    let first = text(photos.first()?);
    photos
        .iter()
        .all(|photo| text(photo) == first)
        .then(|| first.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(keywords: &[&str]) -> Vec<String> {
        keywords.iter().map(|&keyword| keyword.to_owned()).collect()
    }

    fn photo(title: &str, creator: &str, keywords: &[&str]) -> PhotoMetadata {
        PhotoMetadata {
            title: title.to_owned(),
            creator: creator.to_owned(),
            keywords: Some(names(keywords)),
            ..PhotoMetadata::default()
        }
    }

    #[test]
    fn what_photos_share_is_told_from_what_differs() {
        let photos = [
            photo("Dawn", "Zoë", &["sea", "heron"]),
            photo("Dusk", "Zoë", &["gull", "Sea"]),
        ];
        let shared = SharedMetadata::of(&photos);
        assert_eq!(shared.title, None);
        assert_eq!(shared.creator.as_deref(), Some("Zoë"));
        assert_eq!(shared.caption.as_deref(), Some(""));
        assert_eq!(shared.keywords, names(&["sea"]));
        assert_eq!(shared.other_keywords, names(&["heron", "gull"]));

        // A photo without keywords shares none.
        let with_bare = [photos[0].clone(), PhotoMetadata::default()];
        let shared = SharedMetadata::of(&with_bare);
        assert!(shared.keywords.is_empty());
        assert_eq!(shared.other_keywords, names(&["sea", "heron"]));
    }

    #[test]
    fn a_change_sets_its_fields_and_leaves_each_photo_the_rest() {
        let photos = [
            photo("Dawn", "Zoë", &["sea", "heron"]),
            photo("Dusk", "", &["gull", "sea"]),
        ];
        let shared = SharedMetadata::of(&photos);
        let change = MetadataChange {
            creator: Some(" Kim ".to_owned()),
            ..shared.keyword_change(&names(&["beach", "Gull"]))
        };
        assert_eq!(change.added_keywords, names(&["beach", "Gull"]));
        assert_eq!(change.removed_keywords, names(&["sea"]));

        let changed = photos.map(|photo| change.apply(photo));
        assert_eq!(
            changed[0],
            photo("Dawn", "Kim", &["heron", "beach", "Gull"])
        );
        assert_eq!(changed[1], photo("Dusk", "Kim", &["beach", "Gull"]));
        assert_eq!(shared.with(&change), SharedMetadata::of(&changed));
    }

    #[test]
    fn the_case_of_a_keyword_can_be_corrected() {
        let photos = [photo("", "", &["paris", "sea"])];
        let shared = SharedMetadata::of(&photos);
        assert!(shared.keyword_change(&names(&["paris", "sea"])).is_empty());
        let change = shared.keyword_change(&names(&["Paris", "sea"]));
        let [changed] = photos.map(|photo| change.apply(photo));
        assert_eq!(changed.keywords, Some(names(&["sea", "Paris"])));
    }

    #[test]
    fn other_fields_leave_unset_keywords_unset() {
        let change = MetadataChange {
            title: Some("Dawn".to_owned()),
            ..MetadataChange::default()
        };
        assert_eq!(change.apply(PhotoMetadata::default()).keywords, None);
    }
}
