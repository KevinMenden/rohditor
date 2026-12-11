//! Straightening: turning the oriented photo by a small angle, and keeping a crop inside it.
//!
//! The photo turns around the centre of its oriented canvas, which keeps its size. A crop is
//! drawn in that canvas as before and must lie inside the turned photo, so that a straightened
//! photo never shows empty corners (Lightroom-style). Everything here is in pixels of the
//! canvas, relative to its centre, with y pointing down: a positive angle turns the photo
//! clockwise on screen.

use super::NormalizedCropRect;

/// The largest angle, either way, that a photo can be straightened by.
pub const STRAIGHTEN_LIMIT_DEGREES: f64 = 45.0;

/// How far a crop corner may lie outside the turned photo and still count as inside, in
/// pixels: the rounding of a fitted crop, and the slightly different aspect of a preview.
pub const CROP_TOLERANCE_PIXELS: f64 = 1.0;

/// An oriented canvas with the photo turned in it by a straighten angle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StraightenedCanvas {
    half_width: f64,
    half_height: f64,
    cos: f64,
    sin: f64,
}

/// A crop as its centre (relative to the canvas centre) and half its width and height, in
/// pixels.
#[derive(Debug, Clone, Copy)]
struct CentredRect {
    x: f64,
    y: f64,
    half_width: f64,
    half_height: f64,
}

impl StraightenedCanvas {
    /// The oriented canvas of `width` × `height` pixels with the photo turned by `degrees`.
    #[must_use]
    pub fn new((width, height): (usize, usize), degrees: f64) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Self {
            half_width: width.max(1) as f64 * 0.5,
            half_height: height.max(1) as f64 * 0.5,
            cos,
            sin,
        }
    }

    /// The canvas's pixel aspect, width over height: the crop a straightened photo starts with
    /// keeps it.
    #[must_use]
    pub fn aspect(self) -> f64 {
        self.half_width / self.half_height
    }

    /// Whether every corner of `crop` lies inside the turned photo and the canvas, to within
    /// `tolerance` pixels.
    #[must_use]
    pub fn contains(self, crop: NormalizedCropRect, tolerance: f64) -> bool {
        let rect = self.centred(crop);
        let [photo_x, photo_y] = self.photo_extent(rect);
        photo_x <= self.half_width + tolerance
            && photo_y <= self.half_height + tolerance
            && rect.x.abs() + rect.half_width <= self.half_width + tolerance
            && rect.y.abs() + rect.half_height <= self.half_height + tolerance
    }

    /// The largest crop of pixel aspect `aspect` (width over height) inside the turned photo,
    /// centred on the canvas. Without a turn and at the canvas's aspect, the whole frame.
    #[must_use]
    pub fn largest_crop(self, aspect: f64) -> NormalizedCropRect {
        let half_height = self.largest_half_height(0.0, 0.0, aspect);
        self.normalized(CentredRect {
            x: 0.0,
            y: 0.0,
            half_width: half_height * aspect,
            half_height,
        })
    }

    /// `crop` shrunk just enough to lie inside the turned photo, at the same aspect: around its
    /// own centre, unless that keeps less than half of what moving it towards the middle of the
    /// canvas keeps (a crop near a corner). A crop that fits already comes back unchanged.
    #[must_use]
    pub fn fit(self, crop: NormalizedCropRect) -> NormalizedCropRect {
        if self.contains(crop, 0.0) {
            return crop;
        }
        let rect = self.centred(crop);
        let aspect = rect.half_width / rect.half_height;
        // Shrunk around its own centre.
        let in_place = self
            .largest_half_height(rect.x, rect.y, aspect)
            .min(rect.half_height);
        // Scaled by `k` towards the canvas centre: every constraint is linear in `k`.
        let [photo_x, photo_y] = self.photo_extent(rect);
        let scale = [
            self.half_width / photo_x,
            self.half_height / photo_y,
            self.half_width / (rect.x.abs() + rect.half_width),
            self.half_height / (rect.y.abs() + rect.half_height),
        ]
        .into_iter()
        .fold(1.0, f64::min);
        let fitted = if in_place >= 0.5 * scale * rect.half_height {
            CentredRect {
                half_width: in_place * aspect,
                half_height: in_place,
                ..rect
            }
        } else {
            CentredRect {
                x: rect.x * scale,
                y: rect.y * scale,
                half_width: rect.half_width * scale,
                half_height: rect.half_height * scale,
            }
        };
        self.normalized(fitted)
    }

    /// The rectangle furthest along the way from `from`, which fits, to `to` (every edge moved
    /// by the same share) that still fits. For the crop tool, so that a drag stops at the edge
    /// of the turned photo.
    #[must_use]
    pub fn furthest_fitting(
        self,
        from: NormalizedCropRect,
        to: NormalizedCropRect,
    ) -> NormalizedCropRect {
        if self.contains(to, 0.0) {
            return to;
        }
        let between = |share: f64| NormalizedCropRect {
            left: from.left + (to.left - from.left) * share,
            top: from.top + (to.top - from.top) * share,
            right: from.right + (to.right - from.right) * share,
            bottom: from.bottom + (to.bottom - from.bottom) * share,
        };
        // Containment is convex in the share, so bisection finds where it ends.
        let (mut inside, mut outside) = (0.0, 1.0);
        for _ in 0..40 {
            let middle = (inside + outside) * 0.5;
            if self.contains(between(middle), 0.0) {
                inside = middle;
            } else {
                outside = middle;
            }
        }
        between(inside)
    }

    /// How far the corners of `rect` reach along the photo's own axes, from its centre: the
    /// largest |x| and |y| of a corner turned back by the angle.
    fn photo_extent(self, rect: CentredRect) -> [f64; 2] {
        let (cos, sin) = (self.cos.abs(), self.sin.abs());
        let x = (self.cos * rect.x + self.sin * rect.y).abs();
        let y = (self.cos * rect.y - self.sin * rect.x).abs();
        [
            x + cos * rect.half_width + sin * rect.half_height,
            y + sin * rect.half_width + cos * rect.half_height,
        ]
    }

    /// The corners of the turned photo, normalized over the canvas (they reach outside it): its
    /// top left, top right, bottom right and bottom left.
    #[must_use]
    pub fn photo_corners(self) -> [(f64, f64); 4] {
        let (width, height) = (self.half_width * 2.0, self.half_height * 2.0);
        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(sx, sy)| {
            let (x, y) = (sx * self.half_width, sy * self.half_height);
            (
                (self.half_width + self.cos * x - self.sin * y) / width,
                (self.half_height + self.sin * x + self.cos * y) / height,
            )
        })
    }

    /// The largest half height of a crop of `aspect` centred at `(x, y)` that fits, or 0.
    fn largest_half_height(self, x: f64, y: f64, aspect: f64) -> f64 {
        let (cos, sin) = (self.cos.abs(), self.sin.abs());
        let along_x = (self.cos * x + self.sin * y).abs();
        let along_y = (self.cos * y - self.sin * x).abs();
        [
            (self.half_width - along_x) / (aspect * cos + sin),
            (self.half_height - along_y) / (aspect * sin + cos),
            (self.half_width - x.abs()) / aspect,
            self.half_height - y.abs(),
        ]
        .into_iter()
        .fold(f64::INFINITY, f64::min)
        .max(0.0)
            // Rounding to normalized edges must not push a corner out.
            * (1.0 - 1.0e-12)
    }

    fn centred(self, crop: NormalizedCropRect) -> CentredRect {
        let (width, height) = (self.half_width * 2.0, self.half_height * 2.0);
        CentredRect {
            x: (crop.left + crop.right) * 0.5 * width - self.half_width,
            y: (crop.top + crop.bottom) * 0.5 * height - self.half_height,
            half_width: (crop.right - crop.left) * 0.5 * width,
            half_height: (crop.bottom - crop.top) * 0.5 * height,
        }
    }

    fn normalized(self, rect: CentredRect) -> NormalizedCropRect {
        let (width, height) = (self.half_width * 2.0, self.half_height * 2.0);
        let x = |offset: f64| ((self.half_width + offset) / width).clamp(0.0, 1.0);
        let y = |offset: f64| ((self.half_height + offset) / height).clamp(0.0, 1.0);
        NormalizedCropRect {
            left: x(rect.x - rect.half_width),
            top: y(rect.y - rect.half_height),
            right: x(rect.x + rect.half_width),
            bottom: y(rect.y + rect.half_height),
        }
    }
}

/// The straighten angle that makes the line from `from` to `to` level or plumb, whichever it
/// is closer to, on a canvas of `width` × `height` pixels already straightened by `current`
/// degrees. The points are normalized over the shown canvas, as the crop. `None` for a line
/// without length.
#[must_use]
pub fn straighten_angle_for_line(
    (width, height): (usize, usize),
    current: f64,
    from: (f64, f64),
    to: (f64, f64),
) -> Option<f64> {
    let dx = (to.0 - from.0) * width as f64;
    let dy = (to.1 - from.1) * height as f64;
    if dx == 0.0 && dy == 0.0 {
        return None;
    }
    // Clockwise from level on screen, folded into -90..=90 since a line has no direction.
    let mut tilt = dy.atan2(dx).to_degrees();
    if tilt > 90.0 {
        tilt -= 180.0;
    } else if tilt <= -90.0 {
        tilt += 180.0;
    }
    // A steep line is meant to be plumb.
    if tilt.abs() > 45.0 {
        tilt -= 90.0_f64.copysign(tilt);
    }
    Some(canonical_degrees(current - tilt))
}

/// An angle as the recipe stores it: within the limit, and without a negative zero.
#[must_use]
pub fn canonical_degrees(degrees: f64) -> f64 {
    if degrees.is_finite() {
        degrees.clamp(-STRAIGHTEN_LIMIT_DEGREES, STRAIGHTEN_LIMIT_DEGREES) + 0.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A non-square canvas, so that a swapped axis cannot go unnoticed.
    const CANVAS: (usize, usize) = (600, 400);

    fn assert_close(a: NormalizedCropRect, b: NormalizedCropRect) {
        for (x, y) in [
            (a.left, b.left),
            (a.top, b.top),
            (a.right, b.right),
            (a.bottom, b.bottom),
        ] {
            assert!((x - y).abs() < 1e-9, "{a:?} != {b:?}");
        }
    }

    #[test]
    fn without_a_turn_the_largest_crop_is_the_whole_frame() {
        let canvas = StraightenedCanvas::new(CANVAS, 0.0);
        assert_close(
            canvas.largest_crop(canvas.aspect()),
            NormalizedCropRect::FULL_FRAME,
        );
        assert!(canvas.contains(NormalizedCropRect::FULL_FRAME, 0.0));
    }

    #[test]
    fn the_largest_crop_matches_the_hand_computed_one() {
        // Turned by θ, a centred crop of the canvas aspect a = 1.5 has half height
        // v = min(300 / (a cos θ + sin θ), 200 / (a sin θ + cos θ)).
        let degrees = 10.0_f64;
        let (sin, cos) = degrees.to_radians().sin_cos();
        let v = (300.0 / (1.5 * cos + sin)).min(200.0 / (1.5 * sin + cos));
        let canvas = StraightenedCanvas::new(CANVAS, degrees);
        let crop = canvas.largest_crop(1.5);
        let expected = NormalizedCropRect {
            left: (300.0 - 1.5 * v) / 600.0,
            top: (200.0 - v) / 400.0,
            right: (300.0 + 1.5 * v) / 600.0,
            bottom: (200.0 + v) / 400.0,
        };
        assert_close(crop, expected);
        assert!(canvas.contains(crop, 0.0));
        // Any larger, and a corner sticks out.
        let grown = NormalizedCropRect {
            left: crop.left - 1e-4,
            right: crop.right + 1e-4,
            top: crop.top - 1e-4,
            bottom: crop.bottom + 1e-4,
        };
        assert!(!canvas.contains(grown, 0.0));
        // The other way round gives the mirror image.
        assert_close(
            StraightenedCanvas::new(CANVAS, -degrees).largest_crop(1.5),
            crop,
        );
    }

    #[test]
    fn a_quarter_turn_fits_the_turned_photo_exactly() {
        // A 6×4 photo turned by 90° is 4 wide and 6 tall: at its aspect, the largest crop is
        // all of it that the canvas shows, 4×4 in the middle.
        let canvas = StraightenedCanvas::new((6, 4), 90.0);
        let crop = canvas.largest_crop(1.0);
        assert_close(
            crop,
            NormalizedCropRect {
                left: 1.0 / 6.0,
                top: 0.0,
                right: 5.0 / 6.0,
                bottom: 1.0,
            },
        );
    }

    #[test]
    fn the_photo_corners_turn_clockwise() {
        let corners = StraightenedCanvas::new((6, 4), 90.0).photo_corners();
        // A quarter turn clockwise takes the top left corner to the top right of the turned
        // photo: 2 right of the centre, 3 above it.
        let (x, y) = corners[0];
        assert!(
            (x - 5.0 / 6.0).abs() < 1e-12 && (y + 0.25).abs() < 1e-12,
            "{corners:?}"
        );
        let straight = StraightenedCanvas::new((6, 4), 0.0).photo_corners();
        assert_eq!(straight, [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]);
    }

    #[test]
    fn fitting_keeps_the_aspect_and_the_centre() {
        let canvas = StraightenedCanvas::new(CANVAS, 8.0);
        let crop = NormalizedCropRect {
            left: 0.05,
            top: 0.1,
            right: 0.6,
            bottom: 0.95,
        };
        assert!(!canvas.contains(crop, 0.0));
        let fitted = canvas.fit(crop);
        assert!(canvas.contains(fitted, 1e-9), "{fitted:?}");
        let centre = |c: NormalizedCropRect| ((c.left + c.right) * 0.5, (c.top + c.bottom) * 0.5);
        let ratio = |c: NormalizedCropRect| (c.right - c.left) / (c.bottom - c.top);
        assert!((centre(fitted).0 - centre(crop).0).abs() < 1e-12);
        assert!((centre(fitted).1 - centre(crop).1).abs() < 1e-12);
        assert!((ratio(fitted) - ratio(crop)).abs() < 1e-9);
        // A crop that fits stays as it is.
        assert_eq!(canvas.fit(fitted), fitted);
    }

    #[test]
    fn a_crop_in_a_corner_moves_towards_the_middle() {
        // Its centre lies outside the turned photo, so it cannot shrink in place.
        let canvas = StraightenedCanvas::new(CANVAS, 20.0);
        let corner = NormalizedCropRect {
            left: 0.0,
            top: 0.0,
            right: 0.1,
            bottom: 0.1,
        };
        let fitted = canvas.fit(corner);
        assert!(canvas.contains(fitted, 1e-9), "{fitted:?}");
        assert!(fitted.right - fitted.left > 0.01, "{fitted:?}");
    }

    #[test]
    fn a_drag_stops_at_the_edge_of_the_turned_photo() {
        let canvas = StraightenedCanvas::new(CANVAS, 10.0);
        let from = canvas.largest_crop(1.5);
        let to = NormalizedCropRect {
            left: from.left + 0.3,
            right: from.right + 0.3,
            ..from
        };
        let stopped = canvas.furthest_fitting(from, to);
        assert!(canvas.contains(stopped, 0.0));
        // The largest crop has no room to move.
        assert!((stopped.left - from.left).abs() < 1e-6, "{stopped:?}");
    }

    #[test]
    fn a_drawn_line_becomes_level_or_plumb() {
        // Rising by 1 over 10 pixels to the right is a counterclockwise tilt: turn clockwise.
        let tilt = (1.0_f64 / 10.0).atan().to_degrees();
        let level = straighten_angle_for_line(
            CANVAS,
            0.0,
            (0.1, 0.5),
            (0.1 + 10.0 / 600.0, 0.5 - 1.0 / 400.0),
        )
        .expect("line");
        assert!((level - tilt).abs() < 1e-9, "{level}");
        // Drawn the other way, the same.
        let back = straighten_angle_for_line(
            CANVAS,
            0.0,
            (0.1 + 10.0 / 600.0, 0.5 - 1.0 / 400.0),
            (0.1, 0.5),
        )
        .expect("line");
        assert!((back - tilt).abs() < 1e-9, "{back}");
        // A nearly vertical line, leaning right at the top, on a photo already turned by 2°.
        let plumb = straighten_angle_for_line(
            CANVAS,
            2.0,
            (0.5, 0.9),
            (0.5 + 1.0 / 600.0, 0.9 - 10.0 / 400.0),
        )
        .expect("line");
        assert!((plumb - (2.0 - tilt)).abs() < 1e-9, "{plumb}");
        assert_eq!(
            straighten_angle_for_line(CANVAS, 0.0, (0.3, 0.3), (0.3, 0.3)),
            None
        );
    }

    #[test]
    fn canonical_angles_stay_within_the_limit_and_have_no_negative_zero() {
        assert_eq!(canonical_degrees(-0.0).to_bits(), 0.0_f64.to_bits());
        assert_eq!(canonical_degrees(60.0), STRAIGHTEN_LIMIT_DEGREES);
        assert_eq!(canonical_degrees(f64::NAN), 0.0);
    }
}
