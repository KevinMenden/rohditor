//! A projective map between two pixel grids.

use crate::OrientationMap;

/// A 3×3 projective transform between pixel grids, in pixel-centre coordinates: the centre of
/// pixel `(x, y)` is the point `(x, y)`. It maps points of one image (for example a cropped
/// output) to points of another (the developed frame it is sampled from).
///
/// Orientation and crop are exact integer maps; rotation and perspective will add fractional
/// ones. Composing them into one matrix keeps a single seam that every renderer samples through.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Homography {
    rows: [[f64; 3]; 3],
}

impl Homography {
    pub const IDENTITY: Self = Self::from_rows([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);

    #[must_use]
    pub const fn from_rows(rows: [[f64; 3]; 3]) -> Self {
        Self { rows }
    }

    #[must_use]
    pub const fn rows(self) -> [[f64; 3]; 3] {
        self.rows
    }

    /// Move every point by `(dx, dy)`.
    #[must_use]
    pub const fn translation(dx: f64, dy: f64) -> Self {
        Self::from_rows([[1.0, 0.0, dx], [0.0, 1.0, dy], [0.0, 0.0, 1.0]])
    }

    /// Turn every point by `degrees` around `centre`, clockwise on screen (y points down) for a
    /// positive angle. Quarter turns are exact.
    #[must_use]
    pub fn rotation_about((cx, cy): (f64, f64), degrees: f64) -> Self {
        let (sin, cos) = exact_sin_cos(degrees);
        Self::translation(-cx, -cy)
            .followed_by(Self::from_rows([
                [cos, -sin, 0.0],
                [sin, cos, 0.0],
                [0.0, 0.0, 1.0],
            ]))
            .followed_by(Self::translation(cx, cy))
    }

    /// The map from an oriented output pixel to the source pixel it shows, agreeing exactly
    /// with [`OrientationMap::source_coordinate_in_bounds`] at every pixel centre.
    #[must_use]
    pub fn of_orientation(map: OrientationMap) -> Self {
        let (swap, flip_x, flip_y) = map.orientation().axes();
        let (width, height) = map.source_dimensions();
        // Source x reads output y when the axes swap, and a mirror reflects it about the
        // centre of the source's last pixel.
        let axis = |reads_y: bool, flip: bool, size: usize| -> [f64; 3] {
            let sign = if flip { -1.0 } else { 1.0 };
            let offset = if flip { (size - 1) as f64 } else { 0.0 };
            if reads_y {
                [0.0, sign, offset]
            } else {
                [sign, 0.0, offset]
            }
        };
        Self::from_rows([
            axis(swap, flip_x, width),
            axis(!swap, flip_y, height),
            [0.0, 0.0, 1.0],
        ])
    }

    /// The map that applies `self` and then `next`.
    #[must_use]
    pub fn followed_by(self, next: Self) -> Self {
        let mut rows = [[0.0; 3]; 3];
        for (row, out) in rows.iter_mut().enumerate() {
            for (column, value) in out.iter_mut().enumerate() {
                *value = (0..3)
                    .map(|k| next.rows[row][k] * self.rows[k][column])
                    .sum();
            }
        }
        Self { rows }
    }

    /// Map one point. Exact for the integer maps of orientation and crop: their entries are
    /// small integers, so every product and sum is representable and the divisor is one.
    #[inline(always)]
    #[must_use]
    pub fn apply(self, (x, y): (f64, f64)) -> (f64, f64) {
        let [r0, r1, r2] = self.rows;
        let w = r2[0] * x + r2[1] * y + r2[2];
        (
            (r0[0] * x + r0[1] * y + r0[2]) / w,
            (r1[0] * x + r1[1] * y + r1[2]) / w,
        )
    }

    /// The map in integer arithmetic when it takes every pixel centre to a pixel centre
    /// (an affine map with integer entries, such as orientation and crop), else `None`.
    #[must_use]
    pub fn as_whole_pixel_map(self) -> Option<WholePixelMap> {
        let [r0, r1, r2] = self.rows;
        if r2 != [0.0, 0.0, 1.0] {
            return None;
        }
        let whole = |value: f64| {
            (value.fract() == 0.0 && value.abs() <= i32::MAX as f64).then_some(value as isize)
        };
        let row = |row: [f64; 3]| -> Option<[isize; 3]> {
            Some([whole(row[0])?, whole(row[1])?, whole(row[2])?])
        };
        Some(WholePixelMap {
            rows: [row(r0)?, row(r1)?],
        })
    }

    /// The map back, or `None` for a singular matrix.
    #[must_use]
    pub fn inverse(self) -> Option<Self> {
        let m = self.rows;
        let cofactor = |r0: usize, r1: usize, c0: usize, c1: usize| {
            m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0]
        };
        let adjugate = [
            [
                cofactor(1, 2, 1, 2),
                -cofactor(0, 2, 1, 2),
                cofactor(0, 1, 1, 2),
            ],
            [
                -cofactor(1, 2, 0, 2),
                cofactor(0, 2, 0, 2),
                -cofactor(0, 1, 0, 2),
            ],
            [
                cofactor(1, 2, 0, 1),
                -cofactor(0, 2, 0, 1),
                cofactor(0, 1, 0, 1),
            ],
        ];
        let determinant =
            m[0][0] * adjugate[0][0] + m[0][1] * adjugate[1][0] + m[0][2] * adjugate[2][0];
        if determinant == 0.0 || !determinant.is_finite() {
            return None;
        }
        Some(Self {
            rows: adjugate.map(|row| row.map(|value| value / determinant)),
        })
    }
}

/// Sine and cosine of an angle in degrees, exactly 0 and ±1 at quarter turns (where
/// `f64::sin_cos` of the radians leaves a residue of about 1e-16).
fn exact_sin_cos(degrees: f64) -> (f64, f64) {
    let quarter = degrees / 90.0;
    if quarter.fract() == 0.0 {
        return match (quarter as i64).rem_euclid(4) {
            0 => (0.0, 1.0),
            1 => (1.0, 0.0),
            2 => (0.0, -1.0),
            _ => (-1.0, 0.0),
        };
    }
    degrees.to_radians().sin_cos()
}

/// A [`Homography`] that maps pixel centres to pixel centres, evaluated in integers: the
/// fast path of per-pixel loops, giving the same pixels as the matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WholePixelMap {
    rows: [[isize; 3]; 2],
}

impl WholePixelMap {
    /// The pixel that pixel `(x, y)` maps to. May lie outside the target image; the caller
    /// knows the bounds.
    #[inline(always)]
    #[must_use]
    pub const fn apply(self, x: usize, y: usize) -> (isize, isize) {
        let [r0, r1] = self.rows;
        let (x, y) = (x as isize, y as isize);
        (r0[0] * x + r0[1] * y + r0[2], r1[0] * x + r1[1] * y + r1[2])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Orientation;

    const ORIENTATIONS: [Orientation; 8] = [
        Orientation::Normal,
        Orientation::HorizontalFlip,
        Orientation::Rotate180,
        Orientation::VerticalFlip,
        Orientation::Transpose,
        Orientation::Rotate90,
        Orientation::Transverse,
        Orientation::Rotate270,
    ];

    #[test]
    fn the_orientation_matrix_agrees_with_the_integer_table_at_every_pixel() {
        for orientation in ORIENTATIONS {
            let map = OrientationMap::new(5, 3, orientation).expect("valid map");
            let homography = Homography::of_orientation(map);
            let (width, height) = map.output_dimensions();
            for y in 0..height {
                for x in 0..width {
                    let (sx, sy) = map.source_coordinate_in_bounds(x, y);
                    assert_eq!(
                        homography.apply((x as f64, y as f64)),
                        (sx as f64, sy as f64),
                        "{orientation:?} at ({x}, {y})"
                    );
                    let whole = homography.as_whole_pixel_map().expect("integer map");
                    assert_eq!(whole.apply(x, y), (sx as isize, sy as isize));
                }
            }
        }
    }

    #[test]
    fn composition_applies_left_to_right_and_the_inverse_undoes_it() {
        let rotate = Homography::of_orientation(
            OrientationMap::new(5, 3, Orientation::Rotate90).expect("valid map"),
        );
        let shifted = Homography::translation(1.0, 2.0).followed_by(rotate);
        // (0, 0) moves to (1, 2), which Rotate90 reads from source (2, 3 - 1 - 1).
        assert_eq!(shifted.apply((0.0, 0.0)), (2.0, 1.0));
        let inverse = shifted.inverse().expect("invertible");
        assert_eq!(inverse.apply((2.0, 1.0)), (0.0, 0.0));
        let projective =
            Homography::from_rows([[1.0, 0.2, 3.0], [0.1, 0.9, -2.0], [1e-4, 2e-4, 1.0]]);
        let back = projective
            .followed_by(projective.inverse().expect("invertible"))
            .apply((17.0, 11.0));
        assert!((back.0 - 17.0).abs() < 1e-9 && (back.1 - 11.0).abs() < 1e-9);
        assert!(Homography::from_rows([[0.0; 3]; 3]).inverse().is_none());
        assert!(projective.as_whole_pixel_map().is_none());
        assert!(
            Homography::translation(0.5, 0.0)
                .as_whole_pixel_map()
                .is_none()
        );
    }

    #[test]
    fn a_rotation_turns_clockwise_on_screen_and_quarter_turns_are_exact() {
        let quarter = Homography::rotation_about((2.0, 1.0), 90.0);
        // One to the right of the centre goes to one below it.
        assert_eq!(quarter.apply((3.0, 1.0)), (2.0, 2.0));
        assert!(quarter.as_whole_pixel_map().is_some());
        let small = Homography::rotation_about((0.0, 0.0), 30.0);
        let (x, y) = small.apply((1.0, 0.0));
        assert!((x - 0.75_f64.sqrt()).abs() < 1e-15 && (y - 0.5).abs() < 1e-15);
        let back = small
            .followed_by(Homography::rotation_about((0.0, 0.0), -30.0))
            .apply((4.0, -3.0));
        assert!((back.0 - 4.0).abs() < 1e-12 && (back.1 + 3.0).abs() < 1e-12);
    }
}
