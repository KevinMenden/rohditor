//! Components that a GPU reads as a coverage plane: brushes and raster masks.
//!
//! Their alpha is not a formula a shader can evaluate from a handful of numbers, so a renderer
//! rasterizes them here, a row span at a time, and uploads the result.

use rohditor_edit::MaskShape;

use crate::brush::PreparedBrush;
use crate::raster::PreparedRaster;
use crate::{MaskArea, MaskError, MaskFrame};

/// Whether `shape` reaches a GPU as a coverage plane ([`PlaneCoverage`]) rather than as
/// parameters.
#[must_use]
pub const fn reads_coverage_plane(shape: &MaskShape) -> bool {
    matches!(shape, MaskShape::Brush(_) | MaskShape::Raster(_))
}

/// One brush or raster component resolved to pixel space, rasterized a row span at a time.
#[derive(Debug, Clone)]
pub struct PlaneCoverage(Plane);

#[derive(Debug, Clone)]
enum Plane {
    Brush(PreparedBrush),
    Raster(PreparedRaster),
}

impl PlaneCoverage {
    /// Resolves `shape` for `frame`: places the dabs of a brush, or scales a raster map.
    ///
    /// # Errors
    /// [`MaskError`] for a degenerate stroke or map, a brush too dense for this frame, or a shape
    /// that is not a plane ([`reads_coverage_plane`]).
    pub fn prepare(shape: &MaskShape, frame: MaskFrame) -> Result<Self, MaskError> {
        Self::prepare_area(shape, frame, &MaskArea::whole(frame))
    }

    /// As [`Self::prepare`], to evaluate only `area`: strokes that do not reach it are left out.
    ///
    /// # Errors
    /// As [`Self::prepare`].
    pub fn prepare_area(
        shape: &MaskShape,
        frame: MaskFrame,
        area: &MaskArea,
    ) -> Result<Self, MaskError> {
        match shape {
            MaskShape::Brush(brush) => {
                let strokes = brush
                    .strokes
                    .iter()
                    .filter(|stroke| area.is_reached_by(stroke, frame));
                PreparedBrush::prepare_strokes(strokes, frame).map(Plane::Brush)
            }
            MaskShape::Raster(raster) => PreparedRaster::prepare(raster, frame).map(Plane::Raster),
            _ => Err(MaskError::Degenerate {
                shape: "plane",
                reason: "the shape is not a brush or a raster mask",
            }),
        }
        .map(Self)
    }

    /// Writes the alpha (before the component's `invert`) for the `out.len()` pixels of row `y`
    /// starting at column `x_start`. `keep` is scratch a caller can reuse across rows.
    pub fn evaluate_row(&self, y: usize, x_start: usize, out: &mut [f32], keep: &mut Vec<f32>) {
        match &self.0 {
            Plane::Brush(brush) => brush.evaluate_row(y, x_start, out, keep),
            Plane::Raster(raster) => raster.evaluate_row(y, x_start, out),
        }
    }

    /// Bytes held by the placed dabs. A raster map is shared with the recipe and not counted.
    #[must_use]
    pub fn bytes(&self) -> usize {
        match &self.0 {
            Plane::Brush(brush) => brush.bytes(),
            Plane::Raster(_) => 0,
        }
    }
}

impl MaskArea {
    /// Where the coverage of two components that read a plane can differ; `None` if nowhere in
    /// the frame. Brushes are compared stroke by stroke. A raster mask is replaced as a whole.
    #[must_use]
    pub fn changed_shape(before: &MaskShape, after: &MaskShape, frame: MaskFrame) -> Option<Self> {
        match (before, after) {
            (MaskShape::Brush(before), MaskShape::Brush(after)) => {
                Self::changed(before, after, frame)
            }
            _ => (before != after).then(|| Self::whole(frame)),
        }
    }
}

#[cfg(test)]
mod tests {
    use rohditor_edit::{BrushMask, BrushStroke, MaskPoint, RasterMask};

    use super::*;

    const FRAME: MaskFrame = MaskFrame {
        width: 8,
        height: 4,
    };

    fn raster(first: u8) -> MaskShape {
        MaskShape::Raster(RasterMask::new(2, 1, vec![first, 255]).expect("test fixture"))
    }

    #[test]
    fn a_raster_plane_reads_its_map_and_a_gradient_is_no_plane() {
        let plane = PlaneCoverage::prepare(&raster(0), FRAME).expect("test fixture");
        let mut row = [0.0; 8];
        plane.evaluate_row(2, 0, &mut row, &mut Vec::new());
        // Nothing at the left edge, everything at the right, rising in between.
        assert_eq!((row[0], row[7]), (0.0, 1.0));
        assert!((row[3] - 0.375).abs() < 1e-6, "{row:?}");
        assert!(row.windows(2).all(|pair| pair[0] <= pair[1]), "{row:?}");
        assert_eq!(plane.bytes(), 0);

        let gradient = MaskShape::Linear(rohditor_edit::LinearGradient {
            start: MaskPoint { x: 0.0, y: 0.0 },
            end: MaskPoint { x: 1.0, y: 0.0 },
        });
        assert!(!reads_coverage_plane(&gradient));
        assert!(PlaneCoverage::prepare(&gradient, FRAME).is_err());
    }

    #[test]
    fn changed_shape_is_nowhere_for_equal_shapes_and_the_whole_frame_for_a_new_raster() {
        assert_eq!(MaskArea::changed_shape(&raster(0), &raster(0), FRAME), None);
        assert_eq!(
            MaskArea::changed_shape(&raster(0), &raster(9), FRAME),
            Some(MaskArea::whole(FRAME))
        );
        let brush = MaskShape::Brush(BrushMask::default());
        assert_eq!(MaskArea::changed_shape(&brush, &brush, FRAME), None);
        assert_eq!(
            MaskArea::changed_shape(&brush, &raster(0), FRAME),
            Some(MaskArea::whole(FRAME))
        );
        let painted = MaskShape::Brush(BrushMask {
            strokes: vec![BrushStroke {
                points: vec![MaskPoint { x: 0.5, y: 0.5 }],
                radius: 0.1,
                feather: 0.0,
                flow: 1.0,
                erase: false,
            }],
        });
        assert!(MaskArea::changed_shape(&brush, &painted, FRAME).is_some());
    }
}
