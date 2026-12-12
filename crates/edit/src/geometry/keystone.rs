//! Keystone: correcting the perspective of a photo taken at an angle to its subject, such as
//! the converging verticals of a building photographed from below.
//!
//! The correction is a projective warp of the oriented photo, before it is straightened. It
//! keeps the centre of the photo where it is and works in coordinates relative to that centre,
//! in units of half the photo's long edge, with y pointing down: a point `p` goes to
//! `p / (1 + n·p)`, where `n` comes from the two amounts. Its inverse is the warp with the
//! amounts negated.

use rohditor_image::Orientation;
use serde::{Deserialize, Serialize};

use crate::EditError;

/// How strong a full amount is: the `n` of an amount of 1. At most `n·p` reaches 0.8 at a
/// corner of a square photo with both amounts at their limit, so the warp stays finite there
/// (the corner grows fivefold).
const STRENGTH: f64 = 0.4;

/// The perspective correction of the oriented photo, each amount within `-1.0..=1.0` (shown
/// as -100 to 100) and neutral at 0, which is left out of a sidecar.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Keystone {
    /// Positive widens the top of the photo and narrows its bottom: verticals that meet above
    /// the photo, as when looking up at a building, become parallel.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub vertical: f64,
    /// Positive widens the right side of the photo and narrows its left: horizontals that meet
    /// to its left become parallel.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub horizontal: f64,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

impl Keystone {
    pub const NEUTRAL: Self = Self {
        vertical: 0.0,
        horizontal: 0.0,
    };

    #[must_use]
    pub fn is_neutral(self) -> bool {
        self == Self::NEUTRAL
    }

    /// Each amount clamped to its limit, without a negative zero, and 0 for a non-finite one.
    #[must_use]
    pub fn canonical(self) -> Self {
        let amount = |value: f64| {
            if value.is_finite() {
                value.clamp(-1.0, 1.0) + 0.0
            } else {
                0.0
            }
        };
        Self {
            vertical: amount(self.vertical),
            horizontal: amount(self.horizontal),
        }
    }

    /// The `n` of the warp `p / (1 + n·p)`, for a renderer that builds the warp as a matrix:
    /// `[[1, 0, 0], [0, 1, 0], [n.x, n.y, 1]]` over points relative to the photo's centre in
    /// half long edges.
    #[must_use]
    pub fn normal(self) -> (f64, f64) {
        (-self.horizontal * STRENGTH, self.vertical * STRENGTH)
    }

    /// The amounts whose warp has `normal` as its `n`.
    fn of_normal((x, y): (f64, f64)) -> Self {
        Self {
            vertical: y / STRENGTH,
            horizontal: -x / STRENGTH,
        }
    }

    /// Where the warp takes point `p` of the photo (relative to its centre, in half long edges).
    #[must_use]
    pub fn warp(self, (x, y): (f64, f64)) -> (f64, f64) {
        let (nx, ny) = self.normal();
        let divisor = 1.0 + nx * x + ny * y;
        (x / divisor, y / divisor)
    }

    /// Inverse of [`Self::warp`]: the point of the photo that the warp takes to `point`.
    #[must_use]
    pub fn unwarp(self, point: (f64, f64)) -> (f64, f64) {
        Self {
            vertical: -self.vertical,
            horizontal: -self.horizontal,
        }
        .warp(point)
    }

    /// The same correction of the same content after what is shown is turned or mirrored by
    /// `change`: a quarter turn makes a vertical correction a horizontal one.
    #[must_use]
    pub fn reoriented(self, change: Orientation) -> Self {
        // The change is a signed permutation `M` of the axes about the centre, and the warp
        // `M K M⁻¹` has the normal `M n`.
        let centre = change.output_point((0.5, 0.5));
        let axis = |x: f64, y: f64| {
            let (px, py) = change.output_point((0.5 + 0.5 * x, 0.5 + 0.5 * y));
            ((px - centre.0) * 2.0, (py - centre.1) * 2.0)
        };
        let ((xx, xy), (yx, yy)) = (axis(1.0, 0.0), axis(0.0, 1.0));
        let (nx, ny) = self.normal();
        Self::of_normal((xx * nx + yx * ny, xy * nx + yy * ny)).canonical()
    }

    pub(crate) fn validate(self) -> Result<(), EditError> {
        for (field, value) in [
            ("geometry.keystone.vertical", self.vertical),
            ("geometry.keystone.horizontal", self.horizontal),
        ] {
            if !value.is_finite() || value.abs() > 1.0 {
                return Err(EditError {
                    field,
                    reason: "must be finite and within -1.0..=1.0".to_owned(),
                });
            }
        }
        Ok(())
    }

    /// The mean direction of `lines` once warped, each turned to point the way of `towards`, as
    /// an angle clockwise from the x axis.
    fn middle_direction(self, lines: [((f64, f64), (f64, f64)); 2], towards: (f64, f64)) -> f64 {
        let (x, y) = lines.iter().fold((0.0, 0.0), |(x, y), (from, to)| {
            let (a, b) = (self.warp(*from), self.warp(*to));
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let length = dx.hypot(dy);
            let sign = if dx * towards.0 + dy * towards.1 < 0.0 {
                -1.0
            } else {
                1.0
            };
            (x + sign * dx / length, y + sign * dy / length)
        });
        y.atan2(x).to_degrees()
    }

    /// The vertical amount (for two `verticals`) or horizontal one (for two horizontals) that
    /// makes two lines of the photo parallel, keeping the other amount: the lines' vanishing
    /// point goes to infinity. Also the direction they then run in, as an angle clockwise from
    /// the x axis. An amount beyond the limit is clamped, and the direction is then halfway
    /// between the lines, which stay apart. The lines are pairs of points of the photo, as for
    /// [`Self::warp`]. `None`
    /// for a line without length, two lines on top of each other, or lines that meet across
    /// the other axis (two horizontals given as verticals).
    #[must_use]
    pub(crate) fn making_parallel(
        self,
        lines: [((f64, f64), (f64, f64)); 2],
        verticals: bool,
    ) -> Option<(Self, f64)> {
        let homogeneous = |(x, y): (f64, f64)| [x, y, 1.0];
        let [first, second] = lines.map(|(from, to)| cross(homogeneous(from), homogeneous(to)));
        if [first, second]
            .iter()
            .any(|line| line[0].hypot(line[1]) < 1.0e-9)
        {
            return None;
        }
        // Their meeting point, at infinity (w = 0) for parallel lines.
        let meeting = cross(first, second);
        let length = meeting[0].hypot(meeting[1]);
        if length < 1.0e-12 {
            return None;
        }
        let [x, y, w] = meeting.map(|value| value / length);
        // The warp takes the meeting point to infinity where `w + n·(x, y) = 0`: solve for the
        // amount's own component of `n`, which must have something to work with.
        let (nx, ny) = self.normal();
        let normal = if verticals {
            (y.abs() > 0.1).then(|| (nx, -(w + nx * x) / y))?
        } else {
            (x.abs() > 0.1).then(|| (-(w + ny * y) / x, ny))?
        };
        let solved = Self::of_normal(normal);
        // The other amount exactly as it was, not through `n` and back.
        let solved = if verticals {
            Self {
                horizontal: self.horizontal,
                ..solved
            }
        } else {
            Self {
                vertical: self.vertical,
                ..solved
            }
        }
        .canonical();
        if solved.vertical.abs() < 1.0 && solved.horizontal.abs() < 1.0 {
            // At infinity the warp keeps the direction `(x, y)`.
            return Some((solved, y.atan2(x).to_degrees()));
        }
        // Clamped at the limit, the lines stay apart: the direction halfway between them.
        Some((solved, solved.middle_direction(lines, (x, y))))
    }
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[cfg(test)]
mod tests {
    use rohditor_image::Orientation;

    use super::Keystone;

    const KEYSTONE: Keystone = Keystone {
        vertical: 0.5,
        horizontal: -0.25,
    };

    fn assert_near(a: (f64, f64), b: (f64, f64)) {
        assert!(
            (a.0 - b.0).abs() < 1e-12 && (a.1 - b.1).abs() < 1e-12,
            "{a:?} != {b:?}"
        );
    }

    #[test]
    fn a_positive_vertical_amount_widens_the_top_and_keeps_the_centre() {
        let keystone = Keystone {
            vertical: 1.0,
            horizontal: 0.0,
        };
        // n = (0, 0.4): the top edge of a square photo divides by 0.6, the bottom by 1.4.
        assert_near(keystone.warp((1.0, -1.0)), (1.0 / 0.6, -1.0 / 0.6));
        assert_near(keystone.warp((1.0, 1.0)), (1.0 / 1.4, 1.0 / 1.4));
        assert_near(keystone.warp((0.0, 0.0)), (0.0, 0.0));
        let horizontal = Keystone {
            vertical: 0.0,
            horizontal: 1.0,
        };
        assert_near(horizontal.warp((1.0, 1.0)), (1.0 / 0.6, 1.0 / 0.6));
        assert_near(horizontal.warp((-1.0, 1.0)), (-1.0 / 1.4, 1.0 / 1.4));
    }

    #[test]
    fn unwarp_inverts_warp() {
        for point in [(0.3, -0.7), (-1.0, 1.0), (0.9, 0.2)] {
            assert_near(KEYSTONE.unwarp(KEYSTONE.warp(point)), point);
        }
    }

    #[test]
    fn a_reoriented_keystone_warps_the_same_content() {
        for change in [
            Orientation::Rotate90,
            Orientation::Rotate180,
            Orientation::Rotate270,
            Orientation::HorizontalFlip,
            Orientation::VerticalFlip,
            Orientation::Transpose,
            Orientation::Transverse,
        ] {
            let turned = KEYSTONE.reoriented(change);
            // The change as a map of centred points: through normalized coordinates of a
            // square, which it maps the same way.
            let map = |(x, y): (f64, f64)| {
                let (u, v) = change.output_point((0.5 + 0.5 * x, 0.5 + 0.5 * y));
                (u * 2.0 - 1.0, v * 2.0 - 1.0)
            };
            for point in [(0.3, -0.7), (-1.0, 1.0), (0.9, 0.2)] {
                assert_near(turned.warp(map(point)), map(KEYSTONE.warp(point)));
            }
        }
        // A quarter turn clockwise takes the top to the right.
        let vertical = Keystone {
            vertical: 0.5,
            horizontal: 0.0,
        };
        assert_eq!(
            vertical.reoriented(Orientation::Rotate90),
            Keystone {
                vertical: 0.0,
                horizontal: 0.5
            }
        );
    }

    #[test]
    fn two_converging_verticals_become_parallel() {
        // A building seen from below: its sides lean towards each other at the top.
        let lines = [((-0.5, 0.8), (-0.3, -0.8)), ((0.6, 0.8), (0.35, -0.8))];
        let (solved, direction) = Keystone::NEUTRAL
            .making_parallel(lines, true)
            .expect("solvable");
        assert!(solved.vertical > 0.0, "{solved:?}");
        assert_eq!(solved.horizontal, 0.0);
        let direction_of = |(from, to): ((f64, f64), (f64, f64))| {
            let (a, b) = (solved.warp(from), solved.warp(to));
            (b.1 - a.1).atan2(b.0 - a.0).to_degrees()
        };
        let (first, second) = (direction_of(lines[0]), direction_of(lines[1]));
        assert!((first - second).abs() < 1e-9, "{first} {second}");
        // Both run in the direction reported, up to the way they were drawn.
        let difference = (first - direction).rem_euclid(180.0);
        assert!(
            difference.min(180.0 - difference) < 1e-9,
            "{first} {direction}"
        );
        // Horizontals given as verticals, and a line without length.
        let horizontals = [((-0.8, 0.1), (0.8, 0.0)), ((-0.8, 0.5), (0.8, 0.6))];
        assert_eq!(Keystone::NEUTRAL.making_parallel(horizontals, true), None);
        let point = [((0.1, 0.1), (0.1, 0.1)), lines[1]];
        assert_eq!(Keystone::NEUTRAL.making_parallel(point, true), None);
    }

    #[test]
    fn guides_beyond_the_limit_clamp_and_turn_halfway_between_them() {
        // Steeply converging verticals that lean right: they need more than a full amount.
        let lines = [((-0.9, 0.8), (-0.2, -0.8)), ((0.7, 0.8), (0.6, -0.8))];
        let (solved, direction) = Keystone::NEUTRAL
            .making_parallel(lines, true)
            .expect("solvable");
        assert_eq!(solved.vertical, 1.0);
        let angle_of = |(from, to): ((f64, f64), (f64, f64))| {
            let (a, b) = (solved.warp(from), solved.warp(to));
            (a.1 - b.1).atan2(a.0 - b.0).to_degrees()
        };
        // Both drawn upwards here, so both point down after `(a - b)`: compare with the middle.
        let (first, second) = (angle_of(lines[0]), angle_of(lines[1]));
        assert!(first != second);
        let middle = (first + second) / 2.0;
        let difference = (middle - direction).rem_euclid(180.0);
        assert!(
            difference.min(180.0 - difference) < 0.5,
            "{first} {second} {direction}"
        );
    }

    #[test]
    fn two_horizontals_keep_the_vertical_amount() {
        let start = Keystone {
            vertical: 0.2,
            horizontal: 0.0,
        };
        let lines = [((-0.8, -0.3), (0.8, -0.2)), ((-0.8, 0.4), (0.8, 0.3))];
        let (solved, _) = start.making_parallel(lines, false).expect("solvable");
        assert_eq!(solved.vertical, 0.2);
        let slope = |(from, to): ((f64, f64), (f64, f64))| {
            let (a, b) = (solved.warp(from), solved.warp(to));
            (b.1 - a.1) / (b.0 - a.0)
        };
        assert!(
            (slope(lines[0]) - slope(lines[1])).abs() < 1e-9,
            "{solved:?}"
        );
    }

    #[test]
    fn validation_and_canonical_amounts() {
        assert!(KEYSTONE.validate().is_ok());
        let beyond = Keystone {
            vertical: 1.5,
            horizontal: 0.0,
        };
        assert!(beyond.validate().is_err());
        assert_eq!(beyond.canonical().vertical, 1.0);
        let nan = Keystone {
            vertical: 0.0,
            horizontal: f64::NAN,
        };
        assert!(nan.validate().is_err());
        assert_eq!(nan.canonical(), Keystone::NEUTRAL);
        assert_eq!(
            Keystone {
                vertical: -0.0,
                horizontal: 0.0
            }
            .canonical()
            .vertical
            .to_bits(),
            0.0_f64.to_bits()
        );
    }
}
