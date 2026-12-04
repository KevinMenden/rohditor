//! Edge-aware refinement of a mask layer.
//!
//! A mask from a low-resolution model or a loose brush stroke is soft at the edges. Refinement
//! snaps the *combined* layer mask to the edges of the developed image with a guided filter
//! (`rohditor-mask` holds the maths). It applies to any mask shape, before the layer's opacity.

use serde::{Deserialize, Serialize};

use crate::local::check;
use crate::{EditError, ParameterRange};

/// Refinement window radius, in long-edge units (like every mask length). 0.01 is 1 % of the
/// longer side, about 60 px of a 6000 px frame.
pub const REFINE_RADIUS_RANGE: ParameterRange = ParameterRange {
    minimum: 0.0005,
    maximum: 0.05,
    neutral: 0.004,
};
/// How far the mask moves towards the refined one: 0 is off, 1 is fully refined.
pub const REFINE_STRENGTH_RANGE: ParameterRange = ParameterRange {
    minimum: 0.0,
    maximum: 1.0,
    neutral: 0.0,
};

/// Edge refinement of one mask layer. Off while `strength` is 0.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EdgeRefinement {
    /// Long-edge units, see [`REFINE_RADIUS_RANGE`]. A wider window catches softer edges but
    /// also lets the mask leak across fine detail.
    pub radius: f32,
    /// `0..=1`, see [`REFINE_STRENGTH_RANGE`].
    pub strength: f32,
}

impl Default for EdgeRefinement {
    fn default() -> Self {
        Self {
            radius: REFINE_RADIUS_RANGE.neutral,
            strength: REFINE_STRENGTH_RANGE.neutral,
        }
    }
}

impl EdgeRefinement {
    /// True when the layer's mask is refined at all.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.strength > 0.0
    }

    pub(crate) fn validate(&self) -> Result<(), EditError> {
        check(
            "local.layers.refine.radius",
            self.radius,
            REFINE_RADIUS_RANGE,
        )?;
        check(
            "local.layers.refine.strength",
            self.strength,
            REFINE_STRENGTH_RANGE,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_off_and_valid() {
        let refine = EdgeRefinement::default();
        assert!(!refine.is_active());
        assert!(refine.validate().is_ok());
    }

    #[test]
    fn out_of_range_values_are_rejected() {
        let valid = EdgeRefinement {
            radius: 0.01,
            strength: 1.0,
        };
        assert!(valid.is_active() && valid.validate().is_ok());
        for refine in [
            EdgeRefinement {
                radius: 0.0,
                ..valid
            },
            EdgeRefinement {
                radius: 0.2,
                ..valid
            },
            EdgeRefinement {
                strength: 1.5,
                ..valid
            },
            EdgeRefinement {
                strength: -0.1,
                ..valid
            },
            EdgeRefinement {
                radius: f32::NAN,
                ..valid
            },
            EdgeRefinement {
                strength: f32::NAN,
                ..valid
            },
        ] {
            assert!(refine.validate().is_err(), "{refine:?}");
        }
    }
}
