//! A photo's **Rating** and **Color label**: library metadata, not edits.
//!
//! Both are stored in the photo's sidecar beside its recipe, so they travel
//! with the file and need no database (see [`crate::persistence`]). They never
//! reach the recipe, so they stay out of the render path and the preview cache.

use serde::{Deserialize, Serialize};

/// The most stars a photo can have.
pub const MAX_RATING: u8 = 5;

/// A color a photo can be labelled with, one at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorLabel {
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
}

impl ColorLabel {
    pub const ALL: [Self; 5] = [
        Self::Red,
        Self::Yellow,
        Self::Green,
        Self::Blue,
        Self::Purple,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Red => "Red",
            Self::Yellow => "Yellow",
            Self::Green => "Green",
            Self::Blue => "Blue",
            Self::Purple => "Purple",
        }
    }
}

/// A photo's rating and color label. The default is no stars and no label.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PhotoMarks {
    /// Stars from 0 (unrated) to [`MAX_RATING`].
    pub rating: u8,
    pub label: Option<ColorLabel>,
}

impl PhotoMarks {
    /// Whether the photo is unrated and unlabelled.
    pub fn is_unmarked(&self) -> bool {
        *self == Self::default()
    }

    pub fn is_valid(&self) -> bool {
        self.rating <= MAX_RATING
    }

    /// These marks after `change`.
    #[must_use]
    pub fn with(self, change: MarksChange) -> Self {
        match change {
            MarksChange::Rating(rating) => Self {
                rating: rating.min(MAX_RATING),
                ..self
            },
            MarksChange::Label(label) => Self { label, ..self },
        }
    }
}

/// One change to the marks of a set of photos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarksChange {
    /// Set the stars; 0 clears them. More than [`MAX_RATING`] is clamped.
    Rating(u8),
    /// Set the label, or clear it.
    Label(Option<ColorLabel>),
}

impl MarksChange {
    /// Toggle `label` on photos with these marks: clear it if every one of
    /// them has it already, and otherwise give it to all of them.
    pub fn toggle_label(label: ColorLabel, current: impl IntoIterator<Item = PhotoMarks>) -> Self {
        let all_have_it = current.into_iter().all(|marks| marks.label == Some(label));
        Self::Label((!all_have_it).then_some(label))
    }
}

/// Which photos the library shows. The default shows all of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MarksFilter {
    /// Only photos with at least this many stars.
    pub min_rating: u8,
    /// Only photos with this label.
    pub label: Option<ColorLabel>,
}

impl MarksFilter {
    pub fn matches(&self, marks: PhotoMarks) -> bool {
        marks.rating >= self.min_rating && self.label.is_none_or(|label| marks.label == Some(label))
    }

    /// Whether some photos may be hidden.
    pub fn is_active(&self) -> bool {
        *self != Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn marks(rating: u8, label: Option<ColorLabel>) -> PhotoMarks {
        PhotoMarks { rating, label }
    }

    #[test]
    fn changes_set_one_mark_and_keep_the_other() {
        let red_three = marks(3, Some(ColorLabel::Red));
        assert_eq!(
            red_three.with(MarksChange::Rating(0)),
            marks(0, Some(ColorLabel::Red))
        );
        assert_eq!(red_three.with(MarksChange::Label(None)), marks(3, None));
        assert_eq!(
            PhotoMarks::default().with(MarksChange::Rating(9)).rating,
            MAX_RATING
        );
        assert!(marks(0, None).is_unmarked());
        assert!(!marks(6, None).is_valid());
    }

    #[test]
    fn a_label_toggles_off_only_when_every_photo_has_it() {
        let red = marks(0, Some(ColorLabel::Red));
        let blue = marks(2, Some(ColorLabel::Blue));
        let toggle = |current: &[PhotoMarks]| {
            MarksChange::toggle_label(ColorLabel::Red, current.iter().copied())
        };
        assert_eq!(toggle(&[red, red]), MarksChange::Label(None));
        assert_eq!(
            toggle(&[red, blue]),
            MarksChange::Label(Some(ColorLabel::Red))
        );
        assert_eq!(toggle(&[blue]), MarksChange::Label(Some(ColorLabel::Red)));
    }

    #[test]
    fn the_filter_needs_enough_stars_and_the_label() {
        let all = MarksFilter::default();
        assert!(!all.is_active());
        assert!(all.matches(PhotoMarks::default()));

        let three_stars = MarksFilter {
            min_rating: 3,
            label: None,
        };
        assert!(three_stars.matches(marks(3, None)));
        assert!(three_stars.matches(marks(5, Some(ColorLabel::Green))));
        assert!(!three_stars.matches(marks(2, Some(ColorLabel::Green))));

        let green = MarksFilter {
            min_rating: 0,
            label: Some(ColorLabel::Green),
        };
        assert!(green.matches(marks(0, Some(ColorLabel::Green))));
        assert!(!green.matches(marks(5, Some(ColorLabel::Red))));
        assert!(!green.matches(marks(5, None)));
    }
}
