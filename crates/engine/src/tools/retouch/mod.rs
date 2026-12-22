//! The Retouch tool: placing spots that heal or clone, moving them and changing them.
//!
//! A press on the photo starts a new spot (a click makes a circle, a drag a painted stroke), or
//! grabs the target or the source of a spot that is there. A new spot is not in the recipe while
//! it is drawn: at the release it is handed to `OpenDocument::place_spot`, which finds a source
//! for it and then adds it as one undo step. Every other change goes into the recipe as it
//! happens, so leaving the tool needs no commit.
//!
//! As for the Masks tool, a frontend draws and forwards pointer input, in display positions
//! (`0..1` over the image on screen), and hands every returned recipe to
//! `EditSession::set_during_gesture`. All methods are pure over [`EditRecipe`]: the caller owns
//! undo and revisions.

mod gesture;
#[cfg(test)]
mod tests;

pub use gesture::{RetouchHandle, SpotOutline};

use rohditor_edit::{
    EditRecipe, MASK_UNIT_RANGE, MAX_RETOUCH_POINTS, MAX_RETOUCH_SPOTS, MaskPoint, ParameterRange,
    RETOUCH_RADIUS_RANGE, RetouchMode, RetouchSpot,
};
use thiserror::Error;

use super::masks::BrushKeySteps;
use super::stroke::{stepped_feather, stepped_radius};
use super::view;
use gesture::RetouchDrag;

/// Spot sizes the tool offers, as radii in long-edge units. The recipe accepts larger ones.
const SPOT_RADIUS_RANGE: ParameterRange = ParameterRange {
    minimum: 0.002,
    maximum: 0.15,
    neutral: RETOUCH_RADIUS_RANGE.neutral,
};

/// A numeric control of a spot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RetouchSlider {
    /// The radius.
    Size,
    Feather,
    Opacity,
}

impl RetouchSlider {
    pub const ALL: [Self; 3] = [Self::Size, Self::Feather, Self::Opacity];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Size => "Size",
            Self::Feather => "Feather",
            Self::Opacity => "Opacity",
        }
    }

    pub const fn range(self) -> ParameterRange {
        match self {
            Self::Size => SPOT_RADIUS_RANGE,
            Self::Feather => MASK_UNIT_RANGE,
            Self::Opacity => ParameterRange {
                neutral: 1.0,
                ..MASK_UNIT_RANGE
            },
        }
    }

    pub const fn get(self, settings: RetouchSettings) -> f32 {
        match self {
            Self::Size => settings.radius,
            Self::Feather => settings.feather,
            Self::Opacity => settings.opacity,
        }
    }

    /// The settings with this value, within the range.
    #[must_use]
    pub fn with(self, mut settings: RetouchSettings, value: f32) -> RetouchSettings {
        let range = self.range();
        let value = value.clamp(range.minimum, range.maximum);
        match self {
            Self::Size => settings.radius = value,
            Self::Feather => settings.feather = value,
            Self::Opacity => settings.opacity = value,
        }
        settings
    }
}

/// What a spot has besides its place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetouchSettings {
    pub mode: RetouchMode,
    /// Long-edge units.
    pub radius: f32,
    /// `0..=1`.
    pub feather: f32,
    /// `0..=1`.
    pub opacity: f32,
}

impl Default for RetouchSettings {
    fn default() -> Self {
        Self {
            mode: RetouchMode::Heal,
            radius: RetouchSlider::Size.range().neutral,
            feather: RetouchSlider::Feather.range().neutral,
            opacity: RetouchSlider::Opacity.range().neutral,
        }
    }
}

impl RetouchSettings {
    pub const fn of(spot: &RetouchSpot) -> Self {
        Self {
            mode: spot.mode,
            radius: spot.radius,
            feather: spot.feather,
            opacity: spot.opacity,
        }
    }

    const fn apply_to(self, spot: &mut RetouchSpot) {
        spot.mode = self.mode;
        spot.radius = self.radius;
        spot.feather = self.feather;
        spot.opacity = self.opacity;
    }

    /// A spot over `points` that has no source yet.
    const fn spot(self, points: Vec<MaskPoint>) -> RetouchSpot {
        RetouchSpot {
            mode: self.mode,
            points,
            radius: self.radius,
            feather: self.feather,
            opacity: self.opacity,
            source_offset: MaskPoint { x: 0.0, y: 0.0 },
        }
    }
}

/// A limit of the recipe that stopped a new spot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RetouchLimit {
    #[error("A photo can have at most {MAX_RETOUCH_SPOTS} spots")]
    Spots,
    #[error("The spots of a photo can have at most {MAX_RETOUCH_POINTS} points")]
    Points,
}

impl RetouchLimit {
    /// The limit that keeps `spot` out of `recipe`, if any.
    pub(crate) fn reached(recipe: &EditRecipe, spot: &RetouchSpot) -> Option<Self> {
        let spots = &recipe.retouch.spots;
        let points: usize = spots.iter().map(|spot| spot.points.len()).sum();
        if spots.len() >= MAX_RETOUCH_SPOTS {
            Some(Self::Spots)
        } else if points + spot.points.len() > MAX_RETOUCH_POINTS {
            Some(Self::Points)
        } else {
            None
        }
    }
}

/// Retouch tool state that is not part of the recipe.
#[derive(Debug, Clone, Default)]
pub struct RetouchToolSession {
    /// Index into the recipe's spots.
    selected: Option<usize>,
    /// Those of the selected spot, or else of the next one that is placed.
    settings: RetouchSettings,
    drag: Option<RetouchDrag>,
}

impl RetouchToolSession {
    pub const fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// What the panel shows: the settings of the selected spot, or else of the next one.
    pub const fn settings(&self) -> RetouchSettings {
        self.settings
    }

    /// Select a spot, or none.
    pub fn select(&mut self, recipe: &EditRecipe, spot: Option<usize>) {
        self.selected = spot;
        self.sync(recipe);
    }

    /// Select the spot at `index`, which was just added to the recipe. Not when the user has
    /// gone on meanwhile: to another gesture, or to other settings for the next spot.
    pub fn select_placed(&mut self, recipe: &EditRecipe, index: usize) {
        let as_placed = recipe
            .retouch
            .spots
            .get(index)
            .is_some_and(|spot| RetouchSettings::of(spot) == self.settings);
        if as_placed && self.drag.is_none() {
            self.selected = Some(index);
        }
    }

    /// Follow a recipe that may have changed: the selected spot can be gone or look different.
    pub(super) fn sync(&mut self, recipe: &EditRecipe) {
        let spot = self
            .selected
            .and_then(|index| recipe.retouch.spots.get(index));
        match spot {
            Some(spot) => self.settings = RetouchSettings::of(spot),
            None => self.selected = None,
        }
    }

    /// Change the selected spot and the ones placed from now on. Returns the recipe to install
    /// if a spot is selected.
    pub fn change_settings(
        &mut self,
        recipe: &EditRecipe,
        settings: RetouchSettings,
    ) -> Option<EditRecipe> {
        self.settings = settings;
        let index = self.selected?;
        let mut next = recipe.clone();
        settings.apply_to(next.retouch.spots.get_mut(index)?);
        Some(next)
    }

    /// The keys and the wheel change the brush at the pointer, that is the next spot. The
    /// selected one keeps its settings, and is not selected any more.
    pub fn step_brush(&mut self, steps: BrushKeySteps) {
        self.selected = None;
        let settings = &mut self.settings;
        settings.radius = stepped_radius(settings.radius, steps.size, SPOT_RADIUS_RANGE);
        settings.feather = stepped_feather(settings.feather, steps.feather);
    }

    /// The recipe without the selected spot.
    pub fn delete_selected(&mut self, recipe: &EditRecipe) -> Option<EditRecipe> {
        let index = self.selected.take()?;
        self.drag = None;
        let mut next = recipe.clone();
        if index < next.retouch.spots.len() {
            next.retouch.spots.remove(index);
        }
        Some(next)
    }
}
