//! Rating and labelling photos. Both live in the sidecar beside the edit and never in it.

use rohditor_sidecar::marks::{ColorLabel, MarksChange};
use rohditor_sidecar::{PhotoId, SidecarError, update_marks};

use crate::api::PhotoLabel;

pub(crate) fn set_rating(id: &PhotoId, rating: u8) -> Result<(), SidecarError> {
    change(id, MarksChange::Rating(rating))
}

pub(crate) fn set_label(id: &PhotoId, label: Option<PhotoLabel>) -> Result<(), SidecarError> {
    change(id, MarksChange::Label(label.map(Into::into)))
}

fn change(id: &PhotoId, change: MarksChange) -> Result<(), SidecarError> {
    update_marks(id, |marks| marks.with(change)).map(drop)
}

impl From<ColorLabel> for PhotoLabel {
    fn from(label: ColorLabel) -> Self {
        match label {
            ColorLabel::Red => Self::Red,
            ColorLabel::Yellow => Self::Yellow,
            ColorLabel::Green => Self::Green,
            ColorLabel::Blue => Self::Blue,
            ColorLabel::Purple => Self::Purple,
        }
    }
}

impl From<PhotoLabel> for ColorLabel {
    fn from(label: PhotoLabel) -> Self {
        match label {
            PhotoLabel::Red => Self::Red,
            PhotoLabel::Yellow => Self::Yellow,
            PhotoLabel::Green => Self::Green,
            PhotoLabel::Blue => Self::Blue,
            PhotoLabel::Purple => Self::Purple,
        }
    }
}

#[cfg(test)]
mod tests {
    use rohditor_edit::EditRecipe;
    use rohditor_sidecar::marks::{PhotoMarks, PickFlag};
    use rohditor_sidecar::{load_marks, load_recipe, save_recipe};

    use super::*;

    #[test]
    fn marks_change_on_their_own_and_leave_the_rest_of_the_sidecar() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let id = PhotoId::original(folder.path().join("a.ARW"));
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 0.5;
        save_recipe(&id, &recipe).expect("save");
        update_marks(&id, |marks| marks.with(MarksChange::Flag(PickFlag::Picked))).expect("pick");

        set_rating(&id, 4).expect("rate");
        set_label(&id, Some(PhotoLabel::Purple)).expect("label");
        set_rating(&id, 2).expect("rate again");
        let expected = PhotoMarks {
            rating: 2,
            label: Some(ColorLabel::Purple),
            flag: PickFlag::Picked,
        };
        assert_eq!(load_marks(&id).expect("marks"), expected);
        set_label(&id, None).expect("take the label away");
        assert_eq!(load_marks(&id).expect("marks").label, None);
        assert_eq!(load_recipe(&id).expect("recipe"), Some(recipe));
    }
}
