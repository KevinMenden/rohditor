//! Frontend-agnostic editing-tool state.
//!
//! One tool is active at a time; it decides what the tool panel shows and what
//! pointer gestures on the image mean. The caller schedules previews; changing
//! tools, and what that does to the open photo, is in `switching`.

mod crop;
mod masks;
mod retouch;
mod stroke;
mod switching;
mod tone_target;
mod view;

pub use crop::{CropAspect, CropHandle, CropToolSession, LineTool, StraightenLine};
pub use masks::{
    Bracket, BrushKeySteps, BrushSettings, BrushSlider, ColorPick, HandleMarker, LayerEdit,
    LocalSection, LocalSlider, MaskAction, MaskEditMode, MaskHandle, MaskLimit, MaskOutline,
    MaskPin, MaskPointerEvents, MaskToolSession, RangeKind, RangeSlider, SliderPhase, add_ai_mask,
    ai_mask_room, replace_ai_mask, tint_pixels,
};
pub(crate) use masks::{TintPlan, TintSource, plan_tint};
pub use retouch::{
    RetouchHandle, RetouchLimit, RetouchSettings, RetouchSlider, RetouchToolSession, SpotOutline,
};
pub use tone_target::{
    TONE_TARGET_OUTPUT_PER_PIXEL, TONE_TARGET_SLIDER_PER_PIXEL, ToneTarget, ToneTargetDrag,
    ToneTargetEdit,
};
pub use view::ToolView;

use rohditor_edit::EditRecipe;

/// The tools offered by the tool rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Edit,
    Crop,
    Retouch,
    Masks,
}

/// Viewport sampling modes of the Edit tool. They are mutually exclusive, so
/// one click can never be interpreted by two samplers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picker {
    WhiteBalance,
    ColorMixer,
    /// Adjusts the tone curve or a Light slider at the tone under the pointer; see
    /// [`ToneTargetDrag`]. Unlike the other pickers it stays on after a press, until it is
    /// switched off.
    ToneTarget(ToneTarget),
}

/// The single active tool together with its transient (non-recipe) state.
#[derive(Debug, Clone)]
pub enum ActiveTool {
    Edit { picker: Option<Picker> },
    Crop(CropToolSession),
    Retouch(RetouchToolSession),
    Masks(MaskToolSession),
}

impl Default for ActiveTool {
    fn default() -> Self {
        Self::Edit { picker: None }
    }
}

impl ActiveTool {
    pub const fn kind(&self) -> ToolKind {
        match self {
            Self::Edit { .. } => ToolKind::Edit,
            Self::Crop(_) => ToolKind::Crop,
            Self::Retouch(_) => ToolKind::Retouch,
            Self::Masks(_) => ToolKind::Masks,
        }
    }

    pub const fn picker(&self) -> Option<Picker> {
        match self {
            Self::Edit { picker } => *picker,
            Self::Crop(_) | Self::Retouch(_) | Self::Masks(_) => None,
        }
    }

    /// Sets or clears the Edit tool's picker. Pickers do not exist in other
    /// tools, so this is a no-op there.
    pub fn set_picker(&mut self, next: Option<Picker>) {
        if let Self::Edit { picker } = self {
            *picker = next;
        }
    }

    pub const fn crop(&self) -> Option<&CropToolSession> {
        match self {
            Self::Crop(session) => Some(session),
            Self::Edit { .. } | Self::Retouch(_) | Self::Masks(_) => None,
        }
    }

    pub fn crop_mut(&mut self) -> Option<&mut CropToolSession> {
        match self {
            Self::Crop(session) => Some(session),
            Self::Edit { .. } | Self::Retouch(_) | Self::Masks(_) => None,
        }
    }

    pub const fn retouch(&self) -> Option<&RetouchToolSession> {
        match self {
            Self::Retouch(session) => Some(session),
            Self::Edit { .. } | Self::Crop(_) | Self::Masks(_) => None,
        }
    }

    pub fn retouch_mut(&mut self) -> Option<&mut RetouchToolSession> {
        match self {
            Self::Retouch(session) => Some(session),
            Self::Edit { .. } | Self::Crop(_) | Self::Masks(_) => None,
        }
    }

    pub const fn masks(&self) -> Option<&MaskToolSession> {
        match self {
            Self::Masks(session) => Some(session),
            Self::Edit { .. } | Self::Crop(_) | Self::Retouch(_) => None,
        }
    }

    pub fn masks_mut(&mut self) -> Option<&mut MaskToolSession> {
        match self {
            Self::Masks(session) => Some(session),
            Self::Edit { .. } | Self::Crop(_) | Self::Retouch(_) => None,
        }
    }

    /// Switches to the Crop tool; an active picker is dropped.
    pub(crate) fn enter_crop(&mut self, session: CropToolSession) {
        *self = Self::Crop(session);
    }

    /// Switches to the Masks tool; an active picker is dropped.
    pub(crate) fn enter_masks(&mut self, session: MaskToolSession) {
        *self = Self::Masks(session);
    }

    /// Switches to the Retouch tool; an active picker is dropped.
    pub(crate) fn enter_retouch(&mut self, session: RetouchToolSession) {
        *self = Self::Retouch(session);
    }

    /// Rail click on `requested`: the active tool's own button returns to Edit.
    pub fn toggle_target(&self, requested: ToolKind) -> ToolKind {
        if self.kind() == requested {
            ToolKind::Edit
        } else {
            requested
        }
    }

    /// Leaves the current tool; returns the recipe to commit, if any.
    ///
    /// Pure over `EditRecipe`: the caller owns undo and revisions. A crop is
    /// only committed when the draft differs from the recipe's crop. Masks and spots have
    /// nothing to commit: every edit of them already went into the recipe as it happened.
    #[must_use]
    pub(crate) fn leave(self, recipe: &EditRecipe, commit: bool) -> Option<EditRecipe> {
        match self {
            Self::Crop(session) if commit && session.is_modified() => {
                let mut next = recipe.clone();
                next.geometry.crop = session.committed_crop();
                Some(next)
            }
            Self::Crop(_) | Self::Retouch(_) | Self::Masks(_) | Self::Edit { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modified_session() -> CropToolSession {
        let mut session = CropToolSession::new(None, 6000, 4000);
        session.set_aspect(CropAspect::Square);
        session
    }

    #[test]
    fn leaving_a_modified_crop_commits_only_when_asked() {
        let recipe = EditRecipe::default();
        let tool = ActiveTool::Crop(modified_session());
        let committed = tool.clone().leave(&recipe, true).expect("commit");
        assert!(committed.geometry.crop.is_some());
        assert_eq!(tool.leave(&recipe, false), None);
    }

    #[test]
    fn leaving_an_unmodified_crop_commits_nothing() {
        let recipe = EditRecipe::default();
        let untouched = CropToolSession::new(None, 6000, 4000);
        assert_eq!(ActiveTool::Crop(untouched).leave(&recipe, true), None);
        assert_eq!(ActiveTool::default().leave(&recipe, true), None);
    }

    #[test]
    fn the_active_tools_button_returns_to_edit() {
        let edit = ActiveTool::default();
        assert_eq!(edit.toggle_target(ToolKind::Crop), ToolKind::Crop);
        assert_eq!(edit.toggle_target(ToolKind::Edit), ToolKind::Edit);
        let crop = ActiveTool::Crop(modified_session());
        assert_eq!(crop.toggle_target(ToolKind::Crop), ToolKind::Edit);
        assert_eq!(crop.toggle_target(ToolKind::Edit), ToolKind::Edit);
    }

    #[test]
    fn entering_masks_drops_an_active_picker() {
        let mut tool = ActiveTool::Edit {
            picker: Some(Picker::ColorMixer),
        };
        tool.enter_masks(MaskToolSession::default());
        assert_eq!(tool.kind(), ToolKind::Masks);
        assert_eq!(tool.picker(), None);
        assert!(tool.masks().is_some() && tool.crop().is_none());
        // Pickers do not exist in the Masks tool.
        tool.set_picker(Some(Picker::WhiteBalance));
        assert_eq!(tool.picker(), None);
        // Returning to Edit starts without a picker.
        assert_eq!(ActiveTool::default().picker(), None);
    }

    #[test]
    fn leaving_masks_commits_nothing() {
        let mut session = MaskToolSession::default();
        session.selected_layer = Some(2);
        session.mode = MaskEditMode::CreateLinear;
        let tool = ActiveTool::Masks(session);
        // Committing or not, there is nothing to add: every edit already went into the recipe.
        let recipe = EditRecipe::default();
        assert_eq!(tool.clone().leave(&recipe, true), None);
        assert_eq!(tool.leave(&recipe, false), None);
    }

    #[test]
    fn the_masks_button_toggles_like_the_crop_button() {
        let masks = ActiveTool::Masks(MaskToolSession::default());
        assert_eq!(masks.toggle_target(ToolKind::Masks), ToolKind::Edit);
        assert_eq!(masks.toggle_target(ToolKind::Crop), ToolKind::Crop);
        assert_eq!(
            ActiveTool::default().toggle_target(ToolKind::Masks),
            ToolKind::Masks
        );
    }

    #[test]
    fn entering_crop_drops_an_active_picker() {
        let mut tool = ActiveTool::Edit {
            picker: Some(Picker::WhiteBalance),
        };
        tool.enter_crop(modified_session());
        assert_eq!(tool.kind(), ToolKind::Crop);
        assert_eq!(tool.picker(), None);
        tool.set_picker(Some(Picker::ColorMixer));
        assert_eq!(tool.picker(), None);
    }
}
