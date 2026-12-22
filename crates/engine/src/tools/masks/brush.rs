//! Brush authoring: the settings copied into each stroke, the painting modes of the session,
//! and stroke simplification.

use rohditor_edit::{
    BrushStroke, EditRecipe, MASK_RADIUS_RANGE, MASK_UNIT_RANGE, MaskPoint, MaskShape,
    ParameterRange,
};

use super::{MaskEditMode, MaskToolSession};
use crate::tools::stroke::{stepped_feather, stepped_radius};

/// Brush sizes the tool offers, as radii in long-edge units. The recipe accepts far more (up to
/// `MASK_RADIUS_RANGE`), but a brush beyond this is a gradient in practice.
const BRUSH_RADIUS_RANGE: ParameterRange = ParameterRange {
    minimum: 0.002,
    maximum: 0.3,
    neutral: 0.05,
};

/// Smallest brush radius: the recipe needs a positive one.
const MIN_BRUSH_RADIUS: f32 = 1e-3;

/// A numeric control of the brush.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrushSlider {
    /// The radius.
    Size,
    Feather,
    Flow,
}

impl BrushSlider {
    pub const ALL: [Self; 3] = [Self::Size, Self::Feather, Self::Flow];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Size => "Size",
            Self::Feather => "Feather",
            Self::Flow => "Flow",
        }
    }

    pub const fn range(self) -> ParameterRange {
        match self {
            Self::Size => BRUSH_RADIUS_RANGE,
            Self::Feather => MASK_UNIT_RANGE,
            Self::Flow => ParameterRange {
                neutral: 1.0,
                ..MASK_UNIT_RANGE
            },
        }
    }

    pub const fn get(self, brush: BrushSettings) -> f32 {
        match self {
            Self::Size => brush.radius,
            Self::Feather => brush.feather,
            Self::Flow => brush.flow,
        }
    }

    /// The brush with this value, within the range.
    #[must_use]
    pub fn with(self, mut brush: BrushSettings, value: f32) -> BrushSettings {
        let range = self.range();
        let value = value.clamp(range.minimum, range.maximum);
        match self {
            Self::Size => brush.radius = value,
            Self::Feather => brush.feather = value,
            Self::Flow => brush.flow = value,
        }
        brush
    }
}

/// Authoring state of the brush. Each stroke copies it when it starts, so changing it later
/// never alters strokes already painted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrushSettings {
    /// Long-edge units.
    pub radius: f32,
    /// `0..=1`.
    pub feather: f32,
    /// `0..=1`.
    pub flow: f32,
}

impl Default for BrushSettings {
    fn default() -> Self {
        Self {
            radius: BrushSlider::Size.range().neutral,
            feather: BrushSlider::Feather.range().neutral,
            flow: BrushSlider::Flow.range().neutral,
        }
    }
}

impl BrushSettings {
    /// Grows (`steps > 0`) or shrinks the brush by whole size steps, within the offered sizes.
    /// Steps are relative, so they feel the same at any size.
    pub fn step_radius(&mut self, steps: i32) {
        self.radius = stepped_radius(self.radius, steps, BRUSH_RADIUS_RANGE);
    }

    /// Softens (`steps > 0`) or hardens the brush edge by whole feather steps.
    pub fn step_feather(&mut self, steps: i32) {
        self.feather = stepped_feather(self.feather, steps);
    }

    /// A new stroke with its first point, the settings clamped to what the recipe accepts.
    pub(super) fn begin_stroke(self, erase: bool, first: MaskPoint) -> BrushStroke {
        BrushStroke {
            points: vec![first],
            radius: self
                .radius
                .clamp(MIN_BRUSH_RADIUS, MASK_RADIUS_RANGE.maximum),
            feather: self.feather.clamp(0.0, 1.0),
            flow: self.flow.clamp(0.0, 1.0),
            erase,
        }
    }
}

impl MaskToolSession {
    pub const fn is_painting(&self) -> bool {
        matches!(self.mode, MaskEditMode::Paint { .. })
    }

    /// Whether a stroke that started now would erase: the painting mode, inverted while the
    /// erase modifier is held.
    pub const fn is_erasing(&self) -> bool {
        matches!(self.mode, MaskEditMode::Paint { erase } if erase != self.erase_held)
    }

    /// Switches between painting and erasing. Does nothing outside painting.
    pub fn toggle_erase(&mut self) {
        if let MaskEditMode::Paint { erase } = &mut self.mode {
            *erase = !*erase;
        }
    }

    /// Paints more strokes into the selected component. False, and nothing changes, when the
    /// selected component is not a brush.
    pub fn paint_selected(&mut self, recipe: &EditRecipe) -> bool {
        let is_brush = matches!(self.selected_shape(recipe), Some((_, MaskShape::Brush(_))));
        if is_brush {
            self.mode = MaskEditMode::Paint { erase: false };
            self.new_brush_component = false;
        }
        is_brush
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_steps_are_relative_and_stay_within_the_offered_sizes() {
        let mut brush = BrushSettings::default();
        brush.step_radius(1);
        assert!((brush.radius - 0.05 * 1.15).abs() < 1e-6);
        brush.step_radius(-1);
        assert!((brush.radius - 0.05).abs() < 1e-6);
        brush.step_radius(1000);
        assert_eq!(brush.radius, BRUSH_RADIUS_RANGE.maximum);
        brush.step_radius(-1000);
        assert_eq!(brush.radius, BRUSH_RADIUS_RANGE.minimum);
    }

    #[test]
    fn feather_steps_stay_within_zero_and_one() {
        let mut brush = BrushSettings::default();
        brush.step_feather(2);
        assert!((brush.feather - 0.6).abs() < 1e-6);
        brush.step_feather(100);
        assert_eq!(brush.feather, 1.0);
        brush.step_feather(-100);
        assert_eq!(brush.feather, 0.0);
    }

    #[test]
    fn a_slider_changes_its_own_value_within_its_range() {
        let brush = BrushSettings::default();
        for slider in BrushSlider::ALL {
            assert_eq!(slider.get(brush), slider.range().neutral);
            let changed = slider.with(brush, -1.0);
            assert_eq!(slider.get(changed), slider.range().minimum);
            for other in BrushSlider::ALL.into_iter().filter(|one| *one != slider) {
                assert_eq!(other.get(changed), other.get(brush));
            }
        }
    }

    #[test]
    fn settings_are_clamped_into_the_recipe_range_when_a_stroke_starts() {
        let stroke = BrushSettings {
            radius: -1.0,
            feather: 3.0,
            flow: -0.5,
        }
        .begin_stroke(true, MaskPoint { x: 0.1, y: 0.2 });
        assert_eq!(stroke.radius, MIN_BRUSH_RADIUS);
        assert_eq!((stroke.feather, stroke.flow), (1.0, 0.0));
        assert!(stroke.erase);
        assert_eq!(stroke.points, vec![MaskPoint { x: 0.1, y: 0.2 }]);
    }
}
