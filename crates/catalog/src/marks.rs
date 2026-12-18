//! A photo's **Rating**, **Color label** and **Pick flag**: library metadata, not edits.
//!
//! They are stored in the photo's sidecar beside its recipe, so they travel
//! with the file and need no database to remain durable. They never reach the
//! recipe, so they stay out of the render path and the preview cache.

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

    /// The stable lowercase name stored in sidecars and the catalog index.
    pub const fn stable_name(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Blue => "blue",
            Self::Purple => "purple",
        }
    }

    /// Parse a color label by its stable name (case-insensitive).
    pub fn from_stable_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|label| label.stable_name().eq_ignore_ascii_case(name.trim()))
    }
}

/// Whether culling kept a photo, dropped it, or has not decided yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickFlag {
    #[default]
    Unflagged,
    Picked,
    Rejected,
}

impl PickFlag {
    pub const ALL: [Self; 3] = [Self::Picked, Self::Rejected, Self::Unflagged];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Unflagged => "Unflagged",
            Self::Picked => "Picked",
            Self::Rejected => "Rejected",
        }
    }

    /// The stable lowercase name stored in sidecars and the catalog index.
    pub const fn stable_name(self) -> &'static str {
        match self {
            Self::Unflagged => "unflagged",
            Self::Picked => "picked",
            Self::Rejected => "rejected",
        }
    }

    /// Parse a pick flag by its stable name (case-insensitive).
    pub fn from_stable_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|flag| flag.stable_name().eq_ignore_ascii_case(name.trim()))
    }
}

/// A photo's rating, color label and pick flag. The default is no stars, no
/// label and no flag.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PhotoMarks {
    /// Stars from 0 (unrated) to [`MAX_RATING`].
    pub rating: u8,
    pub label: Option<ColorLabel>,
    pub flag: PickFlag,
}

impl PhotoMarks {
    /// Whether the photo is unrated, unlabelled and unflagged.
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
            MarksChange::Flag(flag) => Self { flag, ..self },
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
    /// Set the pick flag; [`PickFlag::Unflagged`] clears it.
    Flag(PickFlag),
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarksFilter {
    /// Only photos with at least this many stars.
    pub min_rating: u8,
    /// Only photos with this label.
    pub label: Option<ColorLabel>,
    /// Only photos with this pick flag; [`PickFlag::Unflagged`] shows those
    /// culling has not decided on yet.
    pub flag: Option<PickFlag>,
}

impl MarksFilter {
    pub fn matches(&self, marks: PhotoMarks) -> bool {
        marks.rating >= self.min_rating
            && self.label.is_none_or(|label| marks.label == Some(label))
            && self.flag.is_none_or(|flag| marks.flag == flag)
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
        PhotoMarks {
            rating,
            label,
            flag: PickFlag::Unflagged,
        }
    }

    const fn flagged(flag: PickFlag) -> PhotoMarks {
        PhotoMarks {
            rating: 0,
            label: None,
            flag,
        }
    }

    #[test]
    fn changes_set_one_mark_and_keep_the_others() {
        let red_three = PhotoMarks {
            flag: PickFlag::Picked,
            ..marks(3, Some(ColorLabel::Red))
        };
        assert_eq!(
            red_three.with(MarksChange::Rating(0)),
            PhotoMarks {
                rating: 0,
                ..red_three
            }
        );
        assert_eq!(
            red_three.with(MarksChange::Label(None)),
            PhotoMarks {
                label: None,
                ..red_three
            }
        );
        assert_eq!(
            red_three.with(MarksChange::Flag(PickFlag::Rejected)),
            PhotoMarks {
                flag: PickFlag::Rejected,
                ..red_three
            }
        );
        assert_eq!(
            PhotoMarks::default().with(MarksChange::Rating(9)).rating,
            MAX_RATING
        );
        assert!(marks(0, None).is_unmarked());
        assert!(!flagged(PickFlag::Rejected).is_unmarked());
        assert!(
            flagged(PickFlag::Picked)
                .with(MarksChange::Flag(PickFlag::Unflagged))
                .is_unmarked()
        );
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
            ..MarksFilter::default()
        };
        assert!(three_stars.matches(marks(3, None)));
        assert!(three_stars.matches(marks(5, Some(ColorLabel::Green))));
        assert!(!three_stars.matches(marks(2, Some(ColorLabel::Green))));

        let green = MarksFilter {
            label: Some(ColorLabel::Green),
            ..MarksFilter::default()
        };
        assert!(green.matches(marks(0, Some(ColorLabel::Green))));
        assert!(!green.matches(marks(5, Some(ColorLabel::Red))));
        assert!(!green.matches(marks(5, None)));
    }

    #[test]
    fn the_filter_shows_one_flag_and_unflagged_means_undecided() {
        let picked = flagged(PickFlag::Picked);
        let rejected = flagged(PickFlag::Rejected);
        let undecided = marks(4, Some(ColorLabel::Blue));
        let only = |flag| MarksFilter {
            flag: Some(flag),
            ..MarksFilter::default()
        };
        assert!(only(PickFlag::Picked).is_active());
        assert!(only(PickFlag::Picked).matches(picked));
        assert!(!only(PickFlag::Picked).matches(rejected));
        assert!(!only(PickFlag::Picked).matches(undecided));
        assert!(only(PickFlag::Rejected).matches(rejected));
        assert!(!only(PickFlag::Rejected).matches(picked));
        assert!(only(PickFlag::Unflagged).matches(undecided));
        assert!(!only(PickFlag::Unflagged).matches(picked));
        assert!(!only(PickFlag::Unflagged).matches(rejected));

        // Combined with the stars: a picked photo needs them too.
        let picked_three = MarksFilter {
            min_rating: 3,
            ..only(PickFlag::Picked)
        };
        assert!(!picked_three.matches(picked));
        assert!(picked_three.matches(PhotoMarks {
            rating: 3,
            ..picked
        }));
    }

    #[test]
    fn the_flag_is_stored_by_name_and_missing_means_unflagged() {
        let json = serde_json::to_string(&flagged(PickFlag::Rejected)).expect("serialize");
        assert!(json.contains(r#""flag":"rejected""#), "{json}");
        let old: PhotoMarks = serde_json::from_str(r#"{"rating":2}"#).expect("deserialize");
        assert_eq!(old.flag, PickFlag::Unflagged);
        let picked: PhotoMarks = serde_json::from_str(r#"{"flag":"picked"}"#).expect("parse");
        assert_eq!(picked, flagged(PickFlag::Picked));
    }

    #[test]
    fn stable_names_round_trip_case_insensitively() {
        for label in ColorLabel::ALL {
            assert_eq!(
                ColorLabel::from_stable_name(label.stable_name()),
                Some(label)
            );
            assert_eq!(ColorLabel::from_stable_name(label.label()), Some(label));
        }
        assert_eq!(ColorLabel::from_stable_name("orange"), None);
        for flag in PickFlag::ALL {
            assert_eq!(PickFlag::from_stable_name(flag.stable_name()), Some(flag));
            assert_eq!(PickFlag::from_stable_name(flag.label()), Some(flag));
        }
        assert_eq!(PickFlag::from_stable_name("maybe"), None);
    }
}
