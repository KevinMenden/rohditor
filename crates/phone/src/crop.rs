//! The crop of the open photo, on the upright canvas in which the desktop may have straightened or
//! keystoned the photo. It always stays inside the photo.

use rohditor_edit::{GeometryAdjustments, NormalizedCropRect, TransformedCanvas};

use crate::api::{CropRect, CropState};

/// A canvas of `size` pixels with the photo as `geometry` turns and warps it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CropCanvas<'a> {
    geometry: &'a GeometryAdjustments,
    size: (usize, usize),
    canvas: TransformedCanvas,
}

impl<'a> CropCanvas<'a> {
    pub(crate) fn new(geometry: &'a GeometryAdjustments, size: (usize, usize)) -> Self {
        Self {
            geometry,
            size,
            canvas: geometry.canvas(size),
        }
    }

    pub(crate) fn state(self) -> CropState {
        let reset = self.reset().crop;
        CropState {
            rect: self.crop().into(),
            // The dimensions of a sensor.
            canvas_width: self.size.0 as u32,
            canvas_height: self.size.1 as u32,
            is_changed: !self
                .crop()
                .is_close_to(reset.unwrap_or(NormalizedCropRect::FULL_FRAME)),
        }
    }

    fn crop(self) -> NormalizedCropRect {
        self.geometry.crop.unwrap_or(NormalizedCropRect::FULL_FRAME)
    }

    /// The crop on its way to `target`, as far as the photo goes. Unless the edges `move_together`, it
    /// then slides along the edge of the photo.
    pub(crate) fn dragged(self, target: CropRect, move_together: bool) -> GeometryAdjustments {
        if !target.is_valid() {
            return self.geometry.clone();
        }
        let target = NormalizedCropRect::from(target);
        // The desktop allows for a little rounding beyond the photo, from where there is no way.
        let from = self.canvas.fit(self.crop());
        let mut crop = self.canvas.furthest_fitting(from, target);
        if !move_together {
            for next in [
                NormalizedCropRect {
                    left: target.left,
                    right: target.right,
                    ..crop
                },
                NormalizedCropRect {
                    top: target.top,
                    bottom: target.bottom,
                    ..crop
                },
            ] {
                crop = self.canvas.furthest_fitting(crop, next);
            }
        }
        self.with(crop)
    }

    /// The crop at `target`, or as close to it as a crop of that size fits inside the photo. One that is
    /// too large for that is shrunk at the same aspect.
    pub(crate) fn fitted(self, target: CropRect) -> GeometryAdjustments {
        if !target.is_valid() {
            return self.geometry.clone();
        }
        let target = NormalizedCropRect::from(target);
        let half_width = (target.right - target.left) / 2.0;
        let half_height = (target.bottom - target.top) / 2.0;
        let centred = NormalizedCropRect {
            left: 0.5 - half_width,
            top: 0.5 - half_height,
            right: 0.5 + half_width,
            bottom: 0.5 + half_height,
        };
        self.with(if self.canvas.contains(centred, 0.0) {
            self.canvas.furthest_fitting(centred, target)
        } else {
            self.canvas.fit(target)
        })
    }

    /// All of the photo that fits, as without a crop of the user's own.
    pub(crate) fn reset(self) -> GeometryAdjustments {
        let uncropped = GeometryAdjustments {
            crop: None,
            ..self.geometry.clone()
        };
        uncropped.transformed(
            self.size,
            self.geometry.keystone,
            self.geometry.straighten_degrees,
        )
    }

    fn with(self, crop: NormalizedCropRect) -> GeometryAdjustments {
        // Rounding must not put an edge outside the canvas, where no recipe may have it.
        let crop = NormalizedCropRect {
            left: crop.left.clamp(0.0, 1.0),
            top: crop.top.clamp(0.0, 1.0),
            right: crop.right.clamp(0.0, 1.0),
            bottom: crop.bottom.clamp(0.0, 1.0),
        };
        GeometryAdjustments {
            crop: (!crop.is_close_to(NormalizedCropRect::FULL_FRAME)).then_some(crop),
            ..self.geometry.clone()
        }
    }
}

impl CropRect {
    /// Whether it has an area. It may reach outside the canvas.
    fn is_valid(self) -> bool {
        let edges = [self.left, self.top, self.right, self.bottom];
        edges.into_iter().all(f64::is_finite) && self.left < self.right && self.top < self.bottom
    }
}

impl From<NormalizedCropRect> for CropRect {
    fn from(crop: NormalizedCropRect) -> Self {
        Self {
            left: crop.left,
            top: crop.top,
            right: crop.right,
            bottom: crop.bottom,
        }
    }
}

impl From<CropRect> for NormalizedCropRect {
    fn from(crop: CropRect) -> Self {
        Self {
            left: crop.left,
            top: crop.top,
            right: crop.right,
            bottom: crop.bottom,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (usize, usize) = (600, 400);

    const fn rect(left: f64, top: f64, right: f64, bottom: f64) -> CropRect {
        CropRect {
            left,
            top,
            right,
            bottom,
        }
    }

    fn cropped(crop: CropRect) -> GeometryAdjustments {
        GeometryAdjustments {
            crop: Some(crop.into()),
            ..GeometryAdjustments::default()
        }
    }

    #[track_caller]
    fn assert_crop(geometry: &GeometryAdjustments, expected: CropRect) {
        let crop = geometry.crop.expect("a crop");
        let (a, b) = (CropRect::from(crop), expected);
        for (a, b) in [
            (a.left, b.left),
            (a.top, b.top),
            (a.right, b.right),
            (a.bottom, b.bottom),
        ] {
            assert!((a - b).abs() < 1e-9, "{crop:?} is not {expected:?}");
        }
    }

    #[test]
    fn a_moved_crop_slides_along_the_edge() {
        let geometry = cropped(rect(0.1, 0.2, 0.5, 0.6));
        let canvas = CropCanvas::new(&geometry, SIZE);
        // 0.3 to the left, where there is only 0.1, and 0.1 down.
        let moved = canvas.dragged(rect(-0.2, 0.3, 0.2, 0.7), false);
        assert_crop(&moved, rect(0.0, 0.3, 0.4, 0.7));
        // The edges of a fixed aspect stop together, after a third of the way.
        let grown = canvas.dragged(rect(-0.2, -0.1, 0.5, 0.6), true);
        assert_crop(&grown, rect(0.0, 0.1, 0.5, 0.6));
    }

    #[test]
    fn a_drag_stays_inside_a_straightened_photo() {
        let geometry = GeometryAdjustments::default().straightened(SIZE, 10.0);
        let inside = |geometry: &GeometryAdjustments| {
            let crop = geometry.crop.expect("a crop");
            geometry.canvas(SIZE).contains(crop, 2e-9)
        };
        let canvas = CropCanvas::new(&geometry, SIZE);
        for move_together in [false, true] {
            let dragged = canvas.dragged(rect(0.0, 0.0, 0.5, 0.5), move_together);
            assert!(inside(&dragged), "{dragged:?}");
            assert_eq!(dragged.straighten_degrees, 10.0);
        }
        assert!(inside(&canvas.fitted(rect(-0.5, 0.0, 1.5, 1.0))));
    }

    #[test]
    fn a_crop_at_a_turned_edge_moves_inside_and_keeps_its_size() {
        let geometry = GeometryAdjustments::default().straightened(SIZE, 5.0);
        let canvas = CropCanvas::new(&geometry, SIZE);
        // 180 by 120 pixels beyond the right edge of the turned photo.
        let fitted = canvas.fitted(rect(0.7, 0.2, 1.0, 0.5));
        let crop = fitted.crop.expect("a crop");
        assert!(geometry.canvas(SIZE).contains(crop, 2e-9), "{crop:?}");
        assert!((crop.right - crop.left - 0.3).abs() < 1e-9, "{crop:?}");
        assert!((crop.bottom - crop.top - 0.3).abs() < 1e-9, "{crop:?}");
        assert!(crop.right > 0.9, "no further than it has to: {crop:?}");
    }

    #[test]
    fn a_crop_that_lies_a_little_outside_can_still_be_dragged() {
        let mut geometry = GeometryAdjustments::default().straightened(SIZE, 10.0);
        let crop = geometry.crop.as_mut().expect("a crop");
        crop.left -= 0.5 / 600.0;
        let bottom = crop.bottom - 0.01;
        let target = CropRect {
            left: crop.left - 0.1,
            bottom,
            ..(*crop).into()
        };
        let dragged = CropCanvas::new(&geometry, SIZE).dragged(target, false);
        let crop = dragged.crop.expect("a crop");
        assert!((crop.bottom - bottom).abs() < 1e-9, "{crop:?}");
    }

    #[test]
    fn the_whole_photo_is_no_crop() {
        let geometry = cropped(rect(0.1, 0.2, 0.5, 0.6));
        let canvas = CropCanvas::new(&geometry, SIZE);
        assert!(canvas.state().is_changed);
        let half = canvas.dragged(rect(0.1, 0.2, 2.0, 2.0), false);
        let whole = CropCanvas::new(&half, SIZE).dragged(rect(-1.0, -1.0, 1.0, 1.0), false);
        assert_eq!(whole, GeometryAdjustments::default());
        assert_eq!(canvas.reset(), GeometryAdjustments::default());
        let state = CropCanvas::new(&whole, SIZE).state();
        assert_eq!(state.rect, rect(0.0, 0.0, 1.0, 1.0));
        assert!(!state.is_changed);
    }

    #[test]
    fn a_reset_shows_all_that_fits_of_a_straightened_photo() {
        let straightened = GeometryAdjustments::default().straightened(SIZE, 5.0);
        assert!(!CropCanvas::new(&straightened, SIZE).state().is_changed);
        let geometry = GeometryAdjustments {
            crop: Some(rect(0.4, 0.4, 0.6, 0.6).into()),
            ..straightened.clone()
        };
        let canvas = CropCanvas::new(&geometry, SIZE);
        assert!(canvas.state().is_changed);
        assert_eq!(canvas.reset(), straightened);
    }

    #[test]
    fn a_rectangle_without_an_area_changes_nothing() {
        let geometry = cropped(rect(0.1, 0.2, 0.5, 0.6));
        let canvas = CropCanvas::new(&geometry, SIZE);
        for target in [rect(0.5, 0.0, 0.5, 1.0), rect(f64::NAN, 0.0, 1.0, 1.0)] {
            assert_eq!(canvas.dragged(target, false), geometry);
            assert_eq!(canvas.fitted(target), geometry);
        }
    }
}
