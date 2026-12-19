//! A spot resolved to the pixels of one frame: its window and alpha, and the source offset.

use std::ops::Range;

use rohditor_edit::{BrushMask, BrushStroke, MaskShape, RetouchMode, RetouchSpot};
use rohditor_mask::{MaskArea, MaskFrame, PlaneCoverage};

use crate::RetouchError;

/// Pixels of known surroundings kept around the target, as a share of the radius. The heal
/// correction is fitted to the difference between target and source there.
const RING_SHARE: f32 = 0.5;
/// Fewest pixels of surroundings, so that even a tiny spot has some.
const MIN_RING_PX: usize = 2;

/// A rectangle of frame pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Window {
    pub(crate) columns: Range<usize>,
    pub(crate) rows: Range<usize>,
}

impl Window {
    pub(crate) fn width(&self) -> usize {
        self.columns.len()
    }

    pub(crate) fn height(&self) -> usize {
        self.rows.len()
    }

    pub(crate) fn pixels(&self) -> usize {
        self.width() * self.height()
    }
}

/// A spot in pixel space: where it reaches, with a ring of surroundings, and its alpha there.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedSpot {
    /// The target with its surroundings, clipped to the frame.
    pub(crate) window: Window,
    /// Size of the target's own extent (the stroke and its radius), before clipping.
    pub(crate) extent: [f32; 2],
    /// The stroke's alpha (before opacity) for each window pixel, row by row. Exactly 0
    /// outside the target.
    pub(crate) alpha: Vec<f32>,
    /// The source offset in whole pixels.
    pub(crate) offset: [isize; 2],
}

/// Where a spot reaches in a frame, before its alpha is rasterized.
#[derive(Debug, Clone)]
pub(crate) struct Located {
    /// The target with its surroundings, clipped to the frame.
    pub(crate) window: Window,
    /// Size of the target's own extent (the stroke and its radius), before clipping.
    pub(crate) extent: [f32; 2],
}

/// The window of `spot` in a `width` x `height` frame; `None` when the target misses the
/// frame. Cheap (no rasterizing), so callers that only need sizes use it instead of [`resolve`].
pub(crate) fn locate(spot: &RetouchSpot, width: usize, height: usize) -> Option<Located> {
    let radius = spot.radius * width.max(height) as f32;
    let xs = spot.points.iter().map(|p| p.x * width as f32);
    let ys = spot.points.iter().map(|p| p.y * height as f32);
    let (min_x, max_x) = bounds(xs);
    let (min_y, max_y) = bounds(ys);
    let ring = ((radius * RING_SHARE).ceil() as usize).max(MIN_RING_PX) as f32;
    // A pixel is reached when its centre (+0.5) is within `radius` of a point.
    let columns = pixel_range(min_x - radius - ring, max_x + radius + ring, width);
    let rows = pixel_range(min_y - radius - ring, max_y + radius + ring, height);
    if columns.is_empty() || rows.is_empty() {
        return None;
    }
    Some(Located {
        window: Window { columns, rows },
        extent: [max_x - min_x + 2.0 * radius, max_y - min_y + 2.0 * radius],
    })
}

/// Resolves `spot` for a `width` x `height` frame; `None` when the target misses the frame.
pub(crate) fn resolve(
    spot: &RetouchSpot,
    width: usize,
    height: usize,
) -> Result<Option<ResolvedSpot>, RetouchError> {
    let Some(Located { window, extent }) = locate(spot, width, height) else {
        return Ok(None);
    };
    let alpha = rasterize(spot, MaskFrame { width, height }, &window)?;
    let offset = [
        (spot.source_offset.x * width as f32).round() as isize,
        (spot.source_offset.y * height as f32).round() as isize,
    ];
    Ok(Some(ResolvedSpot {
        window,
        extent,
        alpha,
        offset,
    }))
}

/// One active spot resolved to the pixels of a frame, for a renderer that applies it itself
/// (the GPU twin of [`apply_spots`](crate::apply_spots)), so that both use the same window,
/// alpha and whole-pixel source offset.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedSpot {
    pub mode: RetouchMode,
    pub opacity: f32,
    /// The target with its ring of surroundings, clipped to the frame.
    pub columns: Range<usize>,
    pub rows: Range<usize>,
    /// The stroke's alpha (before opacity) for each window pixel, row by row; exactly 0 in
    /// the ring, where a heal's correction is known.
    pub alpha: Vec<f32>,
    /// The source offset in whole pixels.
    pub offset: [isize; 2],
}

/// The active spots of `spots` that reach a `width` x `height` frame, in order, resolved as
/// [`apply_spots`](crate::apply_spots) resolves them.
///
/// # Errors
/// [`RetouchError::Mask`] for a stroke that cannot be rasterized at this frame size.
pub fn place_spots(
    spots: &[RetouchSpot],
    width: usize,
    height: usize,
) -> Result<Vec<PlacedSpot>, RetouchError> {
    let mut placed = Vec::new();
    for spot in spots.iter().filter(|spot| spot.is_active()) {
        if let Some(resolved) = resolve(spot, width, height)? {
            placed.push(PlacedSpot {
                mode: spot.mode,
                opacity: spot.opacity,
                columns: resolved.window.columns,
                rows: resolved.window.rows,
                alpha: resolved.alpha,
                offset: resolved.offset,
            });
        }
    }
    Ok(placed)
}

fn bounds(values: impl Iterator<Item = f32>) -> (f32, f32) {
    values.fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
        (lo.min(v), hi.max(v))
    })
}

/// The pixels whose centres lie in `low..high`, clipped to `0..size`.
fn pixel_range(low: f32, high: f32, size: usize) -> Range<usize> {
    let first = (low - 0.5).floor().max(0.0);
    let end = (high - 0.5).ceil() + 1.0;
    let end = end.clamp(0.0, size as f32);
    (first.min(end) as usize)..(end as usize)
}

/// The stroke's alpha over `window`, through the brush mask's own rasterizer: one stroke at
/// full flow is the union of its dabs, with the spot's feather.
fn rasterize(
    spot: &RetouchSpot,
    frame: MaskFrame,
    window: &Window,
) -> Result<Vec<f32>, RetouchError> {
    let shape = MaskShape::Brush(BrushMask {
        strokes: vec![BrushStroke {
            points: spot.points.clone(),
            radius: spot.radius,
            feather: spot.feather,
            flow: 1.0,
            erase: false,
        }],
    });
    let area = MaskArea {
        columns: window.columns.clone(),
        rows: window.rows.clone(),
    };
    let coverage = PlaneCoverage::prepare_area(&shape, frame, &area)?;
    let mut alpha = vec![0.0; window.pixels()];
    let mut keep = Vec::new();
    for (row, y) in alpha
        .chunks_exact_mut(window.width())
        .zip(window.rows.clone())
    {
        coverage.evaluate_row(y, window.columns.start, row, &mut keep);
    }
    Ok(alpha)
}

#[cfg(test)]
mod tests {
    use rohditor_edit::MaskPoint;

    use super::*;

    fn circle(x: f32, y: f32, radius: f32) -> RetouchSpot {
        RetouchSpot {
            mode: RetouchMode::Clone,
            points: vec![MaskPoint { x, y }],
            radius,
            feather: 0.0,
            opacity: 1.0,
            source_offset: MaskPoint { x: 0.25, y: -0.5 },
        }
    }

    #[test]
    fn a_circle_reaches_its_radius_plus_the_ring_and_rounds_the_offset() {
        // 40x20: radius 0.1 is 4 px, the ring 2 px; the centre is at (10, 10). The window
        // rounds outwards by a pixel on each side.
        let resolved = resolve(&circle(0.25, 0.5, 0.1), 40, 20).unwrap().unwrap();
        assert_eq!(resolved.window.columns, 3..17);
        assert_eq!(resolved.window.rows, 3..17);
        assert_eq!(resolved.offset, [10, -10]);
        assert_eq!(resolved.extent, [8.0, 8.0]);
        let at = |x: usize, y: usize| {
            let w = &resolved.window;
            resolved.alpha[(y - w.rows.start) * w.width() + x - w.columns.start]
        };
        assert_eq!(at(10, 10), 1.0);
        assert_eq!(at(13, 9), 1.0);
        // The ring is outside the stroke: exactly 0 there.
        assert_eq!(at(4, 10), 0.0);
        assert_eq!(at(10, 15), 0.0);
    }

    #[test]
    fn a_spot_at_the_edge_is_clipped_and_one_outside_the_frame_is_nothing() {
        let edge = resolve(&circle(0.0, 0.0, 0.1), 40, 20).unwrap().unwrap();
        assert_eq!(edge.window.columns, 0..7);
        assert_eq!(edge.window.rows, 0..7);
        assert_eq!(edge.alpha.len(), 49);
        assert!(resolve(&circle(-0.5, 0.5, 0.1), 40, 20).unwrap().is_none());
    }

    #[test]
    fn placing_keeps_active_spots_in_frame_in_order() {
        let mut hidden = circle(0.5, 0.5, 0.1);
        hidden.opacity = 0.0;
        let outside = circle(-0.5, 0.5, 0.1);
        let mut second = circle(0.75, 0.5, 0.05);
        second.mode = RetouchMode::Heal;
        let placed =
            place_spots(&[circle(0.25, 0.5, 0.1), hidden, outside, second], 40, 20).unwrap();
        assert_eq!(placed.len(), 2);
        let first = resolve(&circle(0.25, 0.5, 0.1), 40, 20).unwrap().unwrap();
        assert_eq!(placed[0].columns, first.window.columns);
        assert_eq!(placed[0].alpha, first.alpha);
        assert_eq!(placed[0].offset, first.offset);
        assert_eq!(placed[1].mode, RetouchMode::Heal);
    }
}
