//! Retouch spots: spot heal and clone.
//!
//! Each spot paints over a target area with pixels from a source area of the same photo.
//! **Clone** copies the source as it is; **Heal** copies its texture and matches its color and
//! brightness to the target's surroundings. The pipeline applies the spots in order, in linear
//! light before the global and local adjustments, so every slider still applies on top.
//!
//! The target is a stroke in the representation of the brush mask (see `local`): one point is a
//! circle (a click), more points a painted stroke (a drag). Points use the coordinate contract of
//! the mask layers: normalized to the developed frame, with the radius in long-edge units, so a
//! spot stays on its content when the crop, straighten or keystone changes.

use serde::{Deserialize, Serialize};

use crate::local::error;
use crate::{EditError, MASK_POINT_RANGE, MASK_UNIT_RANGE, MaskPoint, ParameterRange};

/// Most spots in one recipe.
pub const MAX_RETOUCH_SPOTS: usize = 512;
/// Most target points summed over all spots of a recipe.
pub const MAX_RETOUCH_POINTS: usize = 50_000;

/// Spot radius, in long-edge units. The neutral value is the radius a new spot starts with.
pub const RETOUCH_RADIUS_RANGE: ParameterRange = ParameterRange {
    minimum: 0.0,
    maximum: 0.25,
    neutral: 0.02,
};
/// Smallest spot radius, in long-edge units.
pub const MIN_RETOUCH_RADIUS: f32 = 1e-4;
/// Source offset per axis, as a fraction of the frame's width (x) or height (y).
pub const RETOUCH_OFFSET_RANGE: ParameterRange = ParameterRange {
    minimum: -1.0,
    maximum: 1.0,
    neutral: 0.0,
};

/// How a spot fills its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetouchMode {
    /// Copy the source's texture, matched to the color and brightness around the target.
    Heal,
    /// Copy the source as it is.
    Clone,
}

impl RetouchMode {
    pub const ALL: [Self; 2] = [Self::Heal, Self::Clone];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Heal => "Heal",
            Self::Clone => "Clone",
        }
    }
}

/// One retouch spot: a target area and where its pixels come from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetouchSpot {
    pub mode: RetouchMode,
    /// The target stroke: one point is a circle, more points a painted stroke.
    pub points: Vec<MaskPoint>,
    /// Long-edge units.
    pub radius: f32,
    /// `0..=1`; 0 is a hard edge.
    pub feather: f32,
    /// `0..=1`.
    pub opacity: f32,
    /// The source is the target moved by this much: `x` as a fraction of the frame's width,
    /// `y` of its height.
    pub source_offset: MaskPoint,
}

/// The ordered retouch spots of a recipe. Empty is neutral.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetouchAdjustments {
    pub spots: Vec<RetouchSpot>,
}

impl RetouchSpot {
    /// Whether the spot changes pixels.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.opacity > 0.0
    }

    fn validate(&self) -> Result<(), EditError> {
        const POINTS: &str = "retouch.spots.points";
        if self.points.is_empty() {
            return Err(error(POINTS, "a spot needs at least one point".to_owned()));
        }
        for point in &self.points {
            MASK_POINT_RANGE.check(POINTS, point.x)?;
            MASK_POINT_RANGE.check(POINTS, point.y)?;
        }
        RETOUCH_RADIUS_RANGE.check("retouch.spots.radius", self.radius)?;
        if self.radius < MIN_RETOUCH_RADIUS {
            return Err(error(
                "retouch.spots.radius",
                format!("must be at least {MIN_RETOUCH_RADIUS}"),
            ));
        }
        MASK_UNIT_RANGE.check("retouch.spots.feather", self.feather)?;
        MASK_UNIT_RANGE.check("retouch.spots.opacity", self.opacity)?;
        RETOUCH_OFFSET_RANGE.check("retouch.spots.source_offset", self.source_offset.x)?;
        RETOUCH_OFFSET_RANGE.check("retouch.spots.source_offset", self.source_offset.y)
    }
}

impl RetouchAdjustments {
    /// True when a spot changes pixels; the pipeline skips the stage otherwise.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active_spots().next().is_some()
    }

    /// The spots that change pixels, in order.
    pub fn active_spots(&self) -> impl Iterator<Item = &RetouchSpot> {
        self.spots.iter().filter(|spot| spot.is_active())
    }

    pub fn validate(&self) -> Result<(), EditError> {
        if self.spots.len() > MAX_RETOUCH_SPOTS {
            return Err(error(
                "retouch.spots",
                format!("at most {MAX_RETOUCH_SPOTS} spots"),
            ));
        }
        let points: usize = self.spots.iter().map(|spot| spot.points.len()).sum();
        if points > MAX_RETOUCH_POINTS {
            return Err(error(
                "retouch.spots.points",
                format!("at most {MAX_RETOUCH_POINTS} points per recipe"),
            ));
        }
        self.spots.iter().try_for_each(RetouchSpot::validate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EDIT_RECIPE_SCHEMA_VERSION, EditRecipe};

    fn point(x: f32, y: f32) -> MaskPoint {
        MaskPoint { x, y }
    }

    fn spot() -> RetouchSpot {
        RetouchSpot {
            mode: RetouchMode::Heal,
            points: vec![point(0.3, 0.6), point(0.35, 0.62)],
            radius: 0.03,
            feather: 0.4,
            opacity: 0.9,
            source_offset: point(-0.1, 0.05),
        }
    }

    #[test]
    fn spots_round_trip_and_older_schemas_load_without_spots() {
        let mut recipe = EditRecipe::default();
        recipe.retouch.spots = vec![
            spot(),
            RetouchSpot {
                mode: RetouchMode::Clone,
                points: vec![point(0.7, 0.2)],
                ..spot()
            },
        ];
        let json = serde_json::to_string(&recipe).expect("serialize");
        assert!(json.contains(r#""mode":"clone""#), "{json}");
        assert_eq!(
            serde_json::from_str::<EditRecipe>(&json).expect("deserialize"),
            recipe
        );

        // Schema 25 had no retouch spots.
        let mut previous = serde_json::to_value(&recipe).expect("serialize");
        previous["schema_version"] = 25.into();
        previous.as_object_mut().expect("object").remove("retouch");
        let migrated: EditRecipe = serde_json::from_value(previous).expect("migrate");
        assert_eq!(migrated.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(migrated.retouch, RetouchAdjustments::default());
        assert!(!migrated.retouch.is_active());
    }

    #[test]
    fn invalid_spots_are_rejected() {
        let invalid = |change: fn(&mut RetouchSpot)| {
            let mut bad = spot();
            change(&mut bad);
            RetouchAdjustments { spots: vec![bad] }.validate().is_err()
        };
        assert!(
            RetouchAdjustments {
                spots: vec![spot()]
            }
            .validate()
            .is_ok()
        );
        assert!(invalid(|s| s.points.clear()));
        assert!(invalid(|s| s.points[1].x = f32::NAN));
        assert!(invalid(|s| s.points[0].y = 2.5));
        assert!(invalid(|s| s.radius = 0.0));
        assert!(invalid(|s| s.radius = 0.3));
        assert!(invalid(|s| s.feather = 1.1));
        assert!(invalid(|s| s.opacity = -0.1));
        assert!(invalid(|s| s.source_offset.x = 1.5));
        assert!(invalid(|s| s.source_offset.y = f32::INFINITY));

        let too_many = RetouchAdjustments {
            spots: vec![spot(); MAX_RETOUCH_SPOTS + 1],
        };
        assert!(too_many.validate().is_err());
        let long = RetouchSpot {
            points: vec![point(0.5, 0.5); MAX_RETOUCH_POINTS / 2 + 1],
            ..spot()
        };
        let too_many_points = RetouchAdjustments {
            spots: vec![long.clone(), long],
        };
        assert!(too_many_points.validate().is_err());
    }

    #[test]
    fn only_a_visible_spot_is_active() {
        let mut retouch = RetouchAdjustments::default();
        assert!(!retouch.is_active());
        retouch.spots.push(RetouchSpot {
            opacity: 0.0,
            ..spot()
        });
        assert!(!retouch.is_active());
        retouch.spots.push(spot());
        assert!(retouch.is_active());
    }
}
