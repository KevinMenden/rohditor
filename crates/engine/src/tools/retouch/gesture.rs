//! Pointer gestures of the Retouch tool: drawing a new spot, and moving a target or a source.

use rohditor_edit::{EditRecipe, MaskPoint, RETOUCH_OFFSET_RANGE, RetouchSpot};

use super::RetouchToolSession;
use super::view::{Space, ToolView, Vec2, add, distance, distance_to_segment, sub};
use crate::tools::stroke::{POINT_SPACING_PER_RADIUS, SIMPLIFY_TOLERANCE_PER_RADIUS, simplify};

/// How close, in screen pixels, a press must at least come to the center of a small spot.
const GRAB_RADIUS_PX: f64 = 8.0;

/// How far, in screen pixels, the pointer must travel before a click becomes a painted stroke.
const STROKE_MIN_DRAG_PX: f64 = 4.0;

/// A part of a spot that can be dragged. The numbers are indices into the recipe's spots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetouchHandle {
    Target(usize),
    Source(usize),
}

/// Where a spot is on screen, in display positions. The areas are strokes (or circles, for a
/// single point) of the spot's radius.
#[derive(Debug, Clone, PartialEq)]
pub struct SpotOutline {
    pub target: Vec<(f64, f64)>,
    pub source: Vec<(f64, f64)>,
}

impl SpotOutline {
    #[must_use]
    pub fn of(spot: &RetouchSpot, view: &ToolView) -> Self {
        let space = view.space();
        let path = |points: Vec<Vec2>| {
            points
                .into_iter()
                .map(|point| view.space_to_display(point))
                .collect()
        };
        Self {
            target: path(target_path(spot, space)),
            source: path(source_path(spot, space)),
        }
    }
}

/// The gesture in progress.
#[derive(Debug, Clone)]
pub(super) enum RetouchDrag {
    Draw(StrokeDraft),
    Move {
        handle: RetouchHandle,
        /// Where the pointer grabbed it, in long-edge space.
        grab: Vec2,
        /// The spot when it was grabbed; every move is computed from it.
        original: RetouchSpot,
    },
}

/// The points of a new spot, in long-edge space.
///
/// Between recordings the last point is tentative (`tip`) and follows the pointer, so the stroke
/// always reaches it.
#[derive(Debug, Clone)]
pub(super) struct StrokeDraft {
    points: Vec<Vec2>,
    /// The last recorded point.
    anchor: Vec2,
    tip: bool,
    space: Space,
}

impl StrokeDraft {
    fn new(at: Vec2, space: Space) -> Self {
        Self {
            points: vec![at],
            anchor: at,
            tip: false,
            space,
        }
    }

    /// Follow the pointer. `slop` is how far it may move in a click, `spacing` the distance
    /// between recorded points.
    fn extend(&mut self, at: Vec2, slop: f64, spacing: f64) {
        let moved = distance(at, self.anchor);
        if self.points.len() == 1 && moved < slop {
            return;
        }
        match self.points.last_mut().filter(|_| self.tip) {
            Some(last) => *last = at,
            None => self.points.push(at),
        }
        self.tip = moved < spacing;
        if !self.tip {
            self.anchor = at;
        }
    }

    fn simplified(&self, tolerance: f64) -> Vec<Vec2> {
        simplify(&self.points, tolerance)
            .into_iter()
            .map(|index| self.points[index])
            .collect()
    }
}

impl RetouchToolSession {
    /// Whether a pointer gesture is in progress.
    pub const fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// The spot being drawn, without a source yet.
    pub fn drawn(&self) -> Option<RetouchSpot> {
        let Some(RetouchDrag::Draw(draft)) = &self.drag else {
            return None;
        };
        Some(self.settings.spot(points_of(&draft.points, draft.space)))
    }

    /// What a press at `position` would grab. The selected spot comes first, then the latest
    /// one, which is on top.
    pub fn hit_test(
        &self,
        recipe: &EditRecipe,
        view: &ToolView,
        position: (f64, f64),
    ) -> Option<RetouchHandle> {
        let space = view.space();
        let at = view.display_to_space(position);
        let spots = &recipe.retouch.spots;
        let reached = |spot: &RetouchSpot, path: &[Vec2]| {
            distance_to_path(at, path)
                <= f64::from(spot.radius).max(view.screen_to_units(GRAB_RADIUS_PX))
        };
        let selected = self
            .selected
            .and_then(|index| Some((index, spots.get(index)?)));
        if let Some((index, spot)) = selected {
            // Only the selected spot shows its source.
            if reached(spot, &source_path(spot, space)) {
                return Some(RetouchHandle::Source(index));
            }
            if reached(spot, &target_path(spot, space)) {
                return Some(RetouchHandle::Target(index));
            }
        }
        let latest_first = spots.iter().enumerate().rev();
        latest_first
            .filter(|(_, spot)| reached(spot, &target_path(spot, space)))
            .map(|(index, _)| RetouchHandle::Target(index))
            .next()
    }

    /// Pointer pressed at a display position on the photo: grab what is there, which selects its
    /// spot, or start a new one.
    pub fn press(&mut self, recipe: &EditRecipe, view: &ToolView, position: (f64, f64)) {
        let at = view.display_to_space(position);
        let grabbed = self
            .hit_test(recipe, view, position)
            .and_then(|handle| Some((handle, recipe.retouch.spots.get(handle.spot())?)));
        self.drag = Some(match grabbed {
            Some((handle, spot)) => {
                self.select(recipe, Some(handle.spot()));
                RetouchDrag::Move {
                    handle,
                    grab: at,
                    original: spot.clone(),
                }
            }
            None => {
                // The settings stay, so the new spot is like the one selected last.
                self.selected = None;
                RetouchDrag::Draw(StrokeDraft::new(at, view.space()))
            }
        });
    }

    /// Pointer moved to a display position during a gesture. Returns the recipe to install when
    /// a spot moved.
    pub fn drag_to(
        &mut self,
        recipe: &EditRecipe,
        view: &ToolView,
        position: (f64, f64),
    ) -> Option<EditRecipe> {
        let at = view.display_to_space(position);
        match self.drag.as_mut()? {
            RetouchDrag::Draw(draft) => {
                let spacing = f64::from(self.settings.radius) * POINT_SPACING_PER_RADIUS;
                draft.extend(at, view.screen_to_units(STROKE_MIN_DRAG_PX), spacing);
                None
            }
            RetouchDrag::Move {
                handle,
                grab,
                original,
            } => {
                let moved = moved(original, *handle, sub(at, *grab), view.space())?;
                let mut next = recipe.clone();
                *next.retouch.spots.get_mut(handle.spot())? = moved;
                Some(next)
            }
        }
    }

    /// Pointer released: ends the gesture. Returns the spot that was drawn, if it was one, which
    /// needs a source before it joins the recipe.
    pub fn release(&mut self) -> Option<RetouchSpot> {
        let RetouchDrag::Draw(draft) = self.drag.take()? else {
            return None;
        };
        let tolerance = f64::from(self.settings.radius) * SIMPLIFY_TOLERANCE_PER_RADIUS;
        let points = points_of(&draft.simplified(tolerance), draft.space);
        Some(self.settings.spot(points))
    }
}

impl RetouchHandle {
    /// The spot it belongs to.
    pub const fn spot(self) -> usize {
        match self {
            Self::Target(spot) | Self::Source(spot) => spot,
        }
    }
}

/// `spot` with its target or source moved by `by`, or `None` where the recipe does not allow it.
/// The other one stays where it is on the photo.
fn moved(spot: &RetouchSpot, handle: RetouchHandle, by: Vec2, space: Space) -> Option<RetouchSpot> {
    let mut next = spot.clone();
    let (x, y) = space.space_to_normalized(by);
    let offset = spot.source_offset;
    let shift = |value: f32, by: f64| (f64::from(value) + by) as f32;
    next.source_offset = match handle {
        RetouchHandle::Source(_) => MaskPoint {
            x: shift(offset.x, x),
            y: shift(offset.y, y),
        },
        RetouchHandle::Target(_) => {
            let path = target_path(spot, space).into_iter();
            let moved: Vec<Vec2> = path.map(|point| add(point, by)).collect();
            if !moved.iter().all(|point| space.in_range(*point)) {
                return None;
            }
            next.points = points_of(&moved, space);
            MaskPoint {
                x: shift(offset.x, -x),
                y: shift(offset.y, -y),
            }
        }
    };
    let allowed = |value| RETOUCH_OFFSET_RANGE.contains(value);
    (allowed(next.source_offset.x) && allowed(next.source_offset.y)).then_some(next)
}

fn points_of(path: &[Vec2], space: Space) -> Vec<MaskPoint> {
    path.iter()
        .map(|point| space.space_to_point(*point))
        .collect()
}

fn target_path(spot: &RetouchSpot, space: Space) -> Vec<Vec2> {
    let points = spot.points.iter();
    points.map(|point| space.point_to_space(*point)).collect()
}

fn source_path(spot: &RetouchSpot, space: Space) -> Vec<Vec2> {
    let offset = space.point_to_space(spot.source_offset);
    let target = target_path(spot, space).into_iter();
    target.map(|point| add(point, offset)).collect()
}

/// Distance from `point` to the nearest part of `path`.
fn distance_to_path(point: Vec2, path: &[Vec2]) -> f64 {
    match path {
        [] => f64::INFINITY,
        [only] => distance(point, *only),
        _ => path
            .windows(2)
            .map(|ends| distance_to_segment(point, ends[0], ends[1]))
            .fold(f64::INFINITY, f64::min),
    }
}
