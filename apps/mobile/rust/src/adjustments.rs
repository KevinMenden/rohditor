//! Translates between the adjustments of `rohditor-phone` and the ones that Dart knows.

use rohditor_phone::api as phone;

use crate::api::{Adjustment, AdjustmentState, EditState};

impl Adjustment {
    pub(crate) const ALL: [Self; 14] = [
        Self::Exposure,
        Self::Contrast,
        Self::Highlights,
        Self::Shadows,
        Self::Whites,
        Self::Blacks,
        Self::Temperature,
        Self::Tint,
        Self::Saturation,
        Self::Vibrance,
        Self::Texture,
        Self::Clarity,
        Self::Dehaze,
        Self::Vignette,
    ];
}

impl From<Adjustment> for phone::Adjustment {
    fn from(adjustment: Adjustment) -> Self {
        match adjustment {
            Adjustment::Exposure => Self::Exposure,
            Adjustment::Contrast => Self::Contrast,
            Adjustment::Highlights => Self::Highlights,
            Adjustment::Shadows => Self::Shadows,
            Adjustment::Whites => Self::Whites,
            Adjustment::Blacks => Self::Blacks,
            Adjustment::Temperature => Self::Temperature,
            Adjustment::Tint => Self::Tint,
            Adjustment::Saturation => Self::Saturation,
            Adjustment::Vibrance => Self::Vibrance,
            Adjustment::Texture => Self::Texture,
            Adjustment::Clarity => Self::Clarity,
            Adjustment::Dehaze => Self::Dehaze,
            Adjustment::Vignette => Self::Vignette,
        }
    }
}

impl From<phone::EditState> for EditState {
    fn from(state: phone::EditState) -> Self {
        Self {
            adjustments: state
                .adjustments
                .into_iter()
                .filter_map(known_state)
                .collect(),
            black_and_white: state.black_and_white,
            can_undo: state.can_undo,
            can_redo: state.can_redo,
        }
    }
}

/// `None` for an adjustment that only the iPhone app has.
fn known_state(state: phone::AdjustmentState) -> Option<AdjustmentState> {
    let adjustment = Adjustment::ALL
        .into_iter()
        .find(|&adjustment| phone::Adjustment::from(adjustment) == state.adjustment)?;
    Some(AdjustmentState {
        adjustment,
        value: state.value,
        minimum: state.minimum,
        maximum: state.maximum,
        neutral: state.neutral,
        initial: state.initial,
        changed: state.changed,
    })
}
