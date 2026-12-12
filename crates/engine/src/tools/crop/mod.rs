//! The Crop tool: the rectangle being drafted, and how gestures and ratios change it.

mod aspect;
mod handles;
mod resize;

use rohditor_edit::{
    GeometryAdjustments, Keystone, NormalizedCropRect, TransformedCanvas, straighten_angle_for_line,
};
use rohditor_image::Orientation;

pub use aspect::CropAspect;
pub use handles::CropHandle;
use resize::{fit_rect, resize_free, resize_locked, translate};

#[derive(Debug, Clone, Copy)]
struct CropDrag {
    handle: CropHandle,
    start: (f64, f64),
    rect: NormalizedCropRect,
}

/// A line drawn along something that should be level or plumb, from where it was started to
/// the pointer, normalized over the shown canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StraightenLine {
    pub from: (f64, f64),
    pub to: (f64, f64),
}

/// What a drag draws instead of moving the crop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineTool {
    /// One line along something level or plumb: it sets the straighten angle.
    Straighten,
    /// Two guides along lines that should be parallel verticals (or horizontals): they set the
    /// keystone correction and the straighten angle.
    Guides,
}

/// A drawn line shorter than this part of the canvas's long edge does not straighten.
const MINIMUM_LINE: f64 = 0.01;

/// Crop authoring state. The committed recipe is never mutated until the
/// tool is left with a commit (see `ActiveTool::leave`).
#[derive(Debug, Clone)]
pub struct CropToolSession {
    /// The recipe's crop.
    committed: Option<NormalizedCropRect>,
    draft: NormalizedCropRect,
    /// The draft as last drawn by hand. Ratios are fitted into it, so that trying one after the
    /// other does not shrink the draft.
    drawn: NormalizedCropRect,
    aspect: CropAspect,
    /// The ratio locked while the aspect is `Free`, in pixels and before it was flipped.
    locked_ratio: Option<f64>,
    portrait: bool,
    full_width: usize,
    full_height: usize,
    /// The photo's own orientation, and the one it is shown in, which the crop is drawn over.
    source_orientation: Orientation,
    orientation: Orientation,
    /// The recipe's keystone correction and straighten angle: the draft stays inside the photo
    /// transformed by them.
    keystone: Keystone,
    straighten_degrees: f64,
    drag: Option<CropDrag>,
    /// A line tool is chosen: a drag draws a line instead of moving the crop.
    line_tool: Option<LineTool>,
    line: Option<StraightenLine>,
    /// The first of the two guides, once it is drawn.
    guide: Option<StraightenLine>,
}

impl CropToolSession {
    /// `full_width` and `full_height` are the photo's size without the crop.
    pub fn new(
        committed: Option<NormalizedCropRect>,
        full_width: usize,
        full_height: usize,
    ) -> Self {
        Self {
            committed,
            draft: committed.unwrap_or(NormalizedCropRect::FULL_FRAME),
            drawn: committed.unwrap_or(NormalizedCropRect::FULL_FRAME),
            aspect: CropAspect::Free,
            locked_ratio: None,
            portrait: false,
            full_width: full_width.max(1),
            full_height: full_height.max(1),
            source_orientation: Orientation::Normal,
            orientation: Orientation::Normal,
            keystone: Keystone::NEUTRAL,
            straighten_degrees: 0.0,
            drag: None,
            line_tool: None,
            line: None,
            guide: None,
        }
    }

    /// The photo is warped by `keystone` and straightened by `degrees`, as the recipe with
    /// `committed` says. Without this it is untransformed.
    #[must_use]
    pub fn with_transform(mut self, keystone: Keystone, degrees: f64) -> Self {
        self.keystone = keystone;
        self.straighten_degrees = degrees;
        self.load(self.committed);
        self
    }

    pub const fn straighten_degrees(&self) -> f64 {
        self.straighten_degrees
    }

    pub const fn keystone(&self) -> Keystone {
        self.keystone
    }

    /// The corners of the transformed photo over the shown canvas (see
    /// `TransformedCanvas::photo_corners`), or `None` while it is untransformed.
    pub fn transformed_photo_corners(&self) -> Option<[(f64, f64); 4]> {
        self.is_transformed()
            .then(|| self.transformed().photo_corners())
    }

    /// Whether the photo is keystoned or straightened, so that the draft must keep inside it.
    fn is_transformed(&self) -> bool {
        self.straighten_degrees != 0.0 || !self.keystone.is_neutral()
    }

    /// The photo's own orientation and the one it is shown in, for which `full_width` and
    /// `full_height` were given. Without this both are `Normal`.
    #[must_use]
    pub fn with_orientation(mut self, source: Orientation, shown: Orientation) -> Self {
        self.source_orientation = source;
        // `then` maps `Unknown` to `Normal`, as `sync` does.
        self.orientation = shown.then(Orientation::Normal);
        self
    }

    pub const fn draft(&self) -> NormalizedCropRect {
        self.draft
    }

    pub const fn aspect(&self) -> CropAspect {
        self.aspect
    }

    /// Whether the draft is constrained to a ratio: a preset's, or the one it was locked at.
    pub fn locked(&self) -> bool {
        self.aspect != CropAspect::Free || self.locked_ratio.is_some()
    }

    /// Whether the ratio is flipped.
    pub const fn portrait(&self) -> bool {
        self.portrait
    }

    /// Choose a ratio and lock it. `Free` unlocks and keeps the draft.
    pub fn set_aspect(&mut self, aspect: CropAspect) {
        // Flipped ratios stay flipped from one preset to the next.
        let portrait = self.portrait;
        self.clear_ratio();
        if aspect == CropAspect::Free {
            return;
        }
        self.aspect = aspect;
        self.portrait = portrait;
        self.constrain_draft();
    }

    /// Lock the draft's current ratio, or stop constraining it.
    pub fn set_locked(&mut self, locked: bool) {
        if locked == self.locked() {
            return;
        }
        self.clear_ratio();
        if locked {
            // Both edges have a minimum length, so this is a finite ratio.
            let pixel_ratio = ((self.draft.right - self.draft.left) * self.full_width as f64)
                / ((self.draft.bottom - self.draft.top) * self.full_height as f64);
            self.locked_ratio = Some(pixel_ratio);
        }
    }

    /// Swap the sides of the ratio. Without one there is nothing to flip.
    pub fn flip_ratio(&mut self) {
        if self.locked() {
            self.portrait = !self.portrait;
            self.constrain_draft();
        }
    }

    /// Back to the whole photo, at any ratio: as much of it as the transformed photo allows.
    pub fn reset(&mut self) {
        self.set_rect(self.uncropped());
        self.clear_ratio();
    }

    /// The photo keystoned and turned in its canvas.
    fn transformed(&self) -> TransformedCanvas {
        TransformedCanvas::new(
            (self.full_width, self.full_height),
            self.keystone,
            self.straighten_degrees,
        )
    }

    /// The draft without a crop of the user's own: the whole frame, or the largest crop that
    /// the transformed photo allows.
    fn uncropped(&self) -> NormalizedCropRect {
        if !self.is_transformed() {
            return NormalizedCropRect::FULL_FRAME;
        }
        let transformed = self.transformed();
        transformed.largest_crop(transformed.aspect())
    }

    /// `rect` where it fits inside the transformed photo, else as far along the way from
    /// `from` to it as fits.
    fn clamped(&self, from: NormalizedCropRect, rect: NormalizedCropRect) -> NormalizedCropRect {
        if !self.is_transformed() {
            return rect;
        }
        self.transformed().furthest_fitting(from, rect)
    }

    fn set_rect(&mut self, rect: NormalizedCropRect) {
        self.draft = rect;
        self.drawn = rect;
        self.drag = None;
    }

    fn clear_ratio(&mut self) {
        self.aspect = CropAspect::Free;
        self.locked_ratio = None;
        self.portrait = false;
    }

    /// The recipe value to commit: `None` if the draft keeps every pixel, as it may lie a
    /// rounding error inside the photo after fitting a ratio.
    #[must_use]
    pub fn committed_crop(&self) -> Option<NormalizedCropRect> {
        (self.output_dimensions() != (self.full_width, self.full_height)).then_some(self.draft)
    }

    #[must_use]
    pub fn is_modified(&self) -> bool {
        self.committed_crop() != self.committed
    }

    /// Drop the changes to the draft. Returns whether there were any.
    pub fn discard_changes(&mut self) -> bool {
        let modified = self.is_modified();
        self.load(self.committed);
        modified
    }

    /// Follow a recipe whose geometry was changed by something else than this tool. A turned
    /// or mirrored photo takes the draft along, so it stays on the same content. A straightened
    /// or keystoned one shrinks a draft of the user's own to fit, as the recipe's crop.
    pub fn sync(&mut self, geometry: &GeometryAdjustments) {
        let shown = geometry
            .orientation(self.source_orientation)
            .then(Orientation::Normal);
        if shown != self.orientation {
            self.reorient(self.orientation.inverse().then(shown));
        }
        if geometry.straighten_degrees != self.straighten_degrees
            || geometry.keystone != self.keystone
        {
            self.retransform(geometry);
        } else if geometry.crop != self.committed {
            self.load(geometry.crop);
        }
    }

    /// The recipe is keystoned and straightened as `geometry` says now. An unchanged draft
    /// follows the recipe; a changed one is fitted the way the recipe's crop was.
    fn retransform(&mut self, geometry: &GeometryAdjustments) {
        let (keystone, degrees) = (geometry.keystone, geometry.straighten_degrees);
        if !self.is_modified() {
            self.keystone = keystone;
            self.straighten_degrees = degrees;
            self.load(geometry.crop);
            return;
        }
        let drafted = GeometryAdjustments {
            keystone: self.keystone,
            straighten_degrees: self.straighten_degrees,
            crop: self.draft.canonicalized(),
            ..GeometryAdjustments::default()
        };
        let fitted = drafted.transformed((self.full_width, self.full_height), keystone, degrees);
        self.keystone = keystone;
        self.straighten_degrees = degrees;
        self.committed = geometry.crop;
        self.draft = fitted.crop.unwrap_or(NormalizedCropRect::FULL_FRAME);
        self.drawn = self.draft;
        self.drag = None;
    }

    /// Turn or mirror everything by `change`, like `GeometryAdjustments::reoriented` does the
    /// recipe, so that the committed crop still matches the recipe's afterwards.
    fn reorient(&mut self, change: Orientation) {
        self.orientation = self.orientation.then(change);
        if change.mirrors() {
            self.straighten_degrees = rohditor_edit::canonical_degrees(-self.straighten_degrees);
        }
        self.keystone = self.keystone.reoriented(change);
        self.committed = self.committed.map(|crop| crop.reoriented(change));
        self.draft = self.draft.reoriented(change);
        self.drawn = self.drawn.reoriented(change);
        self.drag = None;
        if change.swaps_axes() {
            std::mem::swap(&mut self.full_width, &mut self.full_height);
            // A locked ratio turns with the crop. The photo's own ratio turned with the photo.
            if self.locked() && self.aspect != CropAspect::Original {
                self.portrait = !self.portrait;
            }
        }
    }

    fn load(&mut self, committed: Option<NormalizedCropRect>) {
        self.committed = committed;
        self.set_rect(committed.unwrap_or_else(|| self.uncropped()));
        // A ratio that the loaded crop may not have.
        self.clear_ratio();
    }

    /// The size of the cropped photo: its edges fall on the same pixels as when it is rendered.
    pub fn output_dimensions(&self) -> (usize, usize) {
        let length = |from: f64, to: f64, full: usize| {
            let full = full as f64;
            ((to * full).round() - (from * full).round()).max(1.0) as usize
        };
        (
            length(self.draft.left, self.draft.right, self.full_width),
            length(self.draft.top, self.draft.bottom, self.full_height),
        )
    }

    pub fn begin_drag(&mut self, handle: CropHandle, point: (f64, f64)) {
        self.drag = Some(CropDrag {
            handle,
            start: point,
            rect: self.draft,
        });
    }

    /// `point` may lie outside the photo. What was grabbed keeps its distance to the pointer, so
    /// that grabbing a handle beside its center does not move it.
    pub fn drag_to(&mut self, point: (f64, f64)) {
        let Some(drag) = self.drag else {
            return;
        };
        let dx = point.0 - drag.start.0;
        let dy = point.1 - drag.start.1;
        let Some((x, y)) = drag.handle.position(drag.rect) else {
            let moved = translate(drag.rect, dx, dy);
            // Stopped by the edge of a transformed photo, it slides along it: first across,
            // then up or down.
            self.draft = if moved == self.clamped(drag.rect, moved) {
                moved
            } else {
                let across = self.clamped(drag.rect, translate(drag.rect, dx, 0.0));
                self.clamped(across, translate(across, 0.0, dy))
            };
            self.drawn = self.draft;
            return;
        };
        let point = (x + dx, y + dy);
        let resized = match self.normalized_ratio() {
            Some(ratio) => resize_locked(drag.rect, drag.handle, point, ratio),
            None => resize_free(drag.rect, drag.handle, point),
        };
        self.draft = self.clamped(drag.rect, resized);
        self.drawn = self.draft;
    }

    pub fn finish_drag(&mut self) {
        self.drag = None;
    }

    fn normalized_ratio(&self) -> Option<f64> {
        // Pixel-space ratio first, exactly like the preset path: presets are
        // flipped in pixel space inside `CropAspect::ratio`, a Free-locked
        // session flips its captured base form here, and both then share the
        // single normalized conversion.
        let pixel_ratio = match self.aspect {
            CropAspect::Free => self
                .locked_ratio
                .map(|ratio| if self.portrait { 1.0 / ratio } else { ratio }),
            _ => self.aspect.ratio(
                self.full_width as f64 / self.full_height as f64,
                self.portrait,
            ),
        };
        pixel_ratio
            .map(|pixel_ratio| pixel_ratio * self.full_height as f64 / self.full_width as f64)
    }

    fn constrain_draft(&mut self) {
        let Some(ratio) = self.normalized_ratio() else {
            return;
        };
        let center_x = (self.drawn.left + self.drawn.right) * 0.5;
        let center_y = (self.drawn.top + self.drawn.bottom) * 0.5;
        let mut width = self.drawn.right - self.drawn.left;
        let mut height = self.drawn.bottom - self.drawn.top;
        if width / height > ratio {
            width = height * ratio;
        } else {
            height = width / ratio;
        }
        let fitted = fit_rect(center_x, center_y, width, height);
        self.draft = if self.is_transformed() {
            self.transformed().fit(fitted)
        } else {
            fitted
        };
    }

    /// What a drag draws, if not the crop.
    pub const fn line_tool(&self) -> Option<LineTool> {
        self.line_tool
    }

    /// Choose a line tool, or go back to moving the crop with `None`.
    pub fn set_line_tool(&mut self, tool: Option<LineTool>) {
        self.line_tool = tool;
        self.line = None;
        self.guide = None;
    }

    /// The line being drawn.
    pub const fn line(&self) -> Option<StraightenLine> {
        self.line
    }

    /// The first of two guides, once it is drawn and while the second is not.
    pub const fn guide(&self) -> Option<StraightenLine> {
        self.guide
    }

    /// Start a line at `point`, normalized over the shown canvas.
    pub fn begin_line(&mut self, point: (f64, f64)) {
        self.line = Some(StraightenLine {
            from: point,
            to: point,
        });
    }

    pub fn line_to(&mut self, point: (f64, f64)) {
        if let Some(line) = self.line.as_mut() {
            line.to = point;
        }
    }

    /// End the line: the keystone correction and straighten angle it asks for, if any.
    /// - A straighten line keeps the keystone and gives the angle that makes it level or plumb.
    /// - The first guide waits for the second, which gives both (see
    ///   `TransformedCanvas::guided`).
    ///
    /// A line too short to tell is dropped, and the tool stays. Otherwise the tool goes back to
    /// moving the crop once it has an answer, or once the guides could not give one.
    pub fn finish_line(&mut self) -> Option<(Keystone, f64)> {
        let line = self.line.take()?;
        let (width, height) = (self.full_width as f64, self.full_height as f64);
        let length = ((line.to.0 - line.from.0) * width).hypot((line.to.1 - line.from.1) * height);
        if length < MINIMUM_LINE * width.max(height) {
            return None;
        }
        match self.line_tool? {
            LineTool::Straighten => {
                self.set_line_tool(None);
                let degrees = straighten_angle_for_line(
                    (self.full_width, self.full_height),
                    self.straighten_degrees,
                    line.from,
                    line.to,
                )?;
                Some((self.keystone, degrees))
            }
            LineTool::Guides => {
                let Some(first) = self.guide.take() else {
                    self.guide = Some(line);
                    return None;
                };
                self.set_line_tool(None);
                self.transformed()
                    .guided([(first.from, first.to), (line.from, line.to)])
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rohditor_edit::GeometryAdjustments;
    use rohditor_image::Orientation;

    use rohditor_edit::Keystone;

    use super::{CropAspect, CropHandle, CropToolSession, LineTool};

    /// The draft's ratio in pixel coordinates: `(Δx·W)/(Δy·H)`.
    fn pixel_ratio(session: &CropToolSession, full_width: usize, full_height: usize) -> f64 {
        let rect = session.draft();
        ((rect.right - rect.left) * full_width as f64)
            / ((rect.bottom - rect.top) * full_height as f64)
    }

    /// 6000×4000 session, free-resized on SouthEast to a 3000×1600 draft
    /// (pixel ratio 1.875), the fixture shared by the capture tests.
    fn session_resized_to_1875() -> CropToolSession {
        let mut session = CropToolSession::new(None, 6000, 4000);
        session.begin_drag(CropHandle::SouthEast, (1.0, 1.0));
        session.drag_to((0.5, 0.4));
        session.finish_drag();
        session
    }

    #[test]
    fn moving_and_free_resizing_stay_in_bounds_without_inversion() {
        let mut session = CropToolSession::new(None, 6000, 4000);
        session.begin_drag(CropHandle::NorthWest, (0.0, 0.0));
        session.drag_to((0.9, 0.9));
        session.finish_drag();
        let crop = session.draft();
        assert!(crop.left < crop.right && crop.top < crop.bottom);
        session.begin_drag(CropHandle::Move, (crop.left, crop.top));
        session.drag_to((-2.0, 3.0));
        session.finish_drag();
        let crop = session.draft();
        assert!(crop.left >= 0.0 && crop.top >= 0.0 && crop.right <= 1.0 && crop.bottom <= 1.0);
    }

    #[test]
    fn locked_ratio_is_preserved_in_pixel_coordinates() {
        let mut session = CropToolSession::new(None, 6000, 4000);
        session.set_aspect(CropAspect::ThreeTwo);
        session.begin_drag(CropHandle::NorthWest, (0.0, 0.0));
        session.drag_to((0.35, 0.25));
        session.finish_drag();
        let crop = session.draft();
        let ratio = (crop.right - crop.left) * 6000.0 / ((crop.bottom - crop.top) * 4000.0);
        assert!((ratio - 1.5).abs() < 1.0e-9);
    }

    #[test]
    fn reset_canonicalizes_to_a_neutral_recipe_crop() {
        let mut session = CropToolSession::new(None, 20, 10);
        session.set_aspect(CropAspect::Square);
        assert!(session.committed_crop().is_some());
        session.reset();
        assert_eq!(session.committed_crop(), None);
    }

    #[test]
    fn the_draft_follows_the_recipe_only_when_its_crop_changed() {
        let mut session = session_resized_to_1875();
        let draft = session.draft();
        session.sync(&GeometryAdjustments::default());
        assert_eq!(session.draft(), draft, "an edit elsewhere keeps the draft");
        session.sync(&GeometryAdjustments {
            crop: Some(draft),
            ..GeometryAdjustments::default()
        });
        assert!(!session.is_modified());
        session.set_aspect(CropAspect::Square);
        assert!(session.discard_changes());
        assert_eq!((session.draft(), session.locked()), (draft, false));
        assert!(!session.discard_changes());
    }

    #[test]
    fn the_size_is_that_of_the_rendered_crop() {
        let crop = rohditor_edit::NormalizedCropRect {
            left: 0.25,
            top: 0.1,
            right: 0.75,
            bottom: 0.9,
        };
        // 2.5 to 7.5 and 0.7 to 6.3 pixels.
        let session = CropToolSession::new(Some(crop), 10, 7);
        let rendered = rohditor_core::OutputGeometry::new(
            10,
            7,
            rohditor_image::Orientation::Normal,
            Some(crop),
        )
        .expect("valid crop");
        assert_eq!(session.output_dimensions(), rendered.output_dimensions());
        assert_eq!(session.output_dimensions(), (5, 5));
    }

    #[test]
    fn lock_on_free_preserves_draft_pixel_ratio_corner() {
        let mut session = session_resized_to_1875();
        let before = session.draft();
        session.set_locked(true);
        session.begin_drag(CropHandle::NorthWest, (before.left, before.top));
        session.drag_to((0.1, 0.2));
        session.finish_drag();
        assert!((pixel_ratio(&session, 6000, 4000) - 1.875).abs() < 1.0e-9);
        assert_ne!(session.draft(), before);
    }

    #[test]
    fn lock_on_free_preserves_ratio_for_edge_handles() {
        // Width-driven edge: East.
        let mut session = session_resized_to_1875();
        session.set_locked(true);
        session.begin_drag(CropHandle::East, (0.5, 0.2));
        session.drag_to((0.8, 0.5));
        session.finish_drag();
        assert!((pixel_ratio(&session, 6000, 4000) - 1.875).abs() < 1.0e-9);
        // Height-driven edge: South, on a fresh session.
        let mut session = session_resized_to_1875();
        session.set_locked(true);
        session.begin_drag(CropHandle::South, (0.25, 0.4));
        session.drag_to((0.25, 0.7));
        session.finish_drag();
        assert!((pixel_ratio(&session, 6000, 4000) - 1.875).abs() < 1.0e-9);
    }

    #[test]
    fn lock_on_free_works_on_portrait_image() {
        // The capture is not landscape-biased: a physically portrait image.
        let mut session = CropToolSession::new(None, 4000, 6000);
        session.begin_drag(CropHandle::SouthEast, (1.0, 1.0));
        session.drag_to((0.4, 0.5));
        session.finish_drag();
        session.set_locked(true);
        session.begin_drag(CropHandle::NorthWest, (0.0, 0.0));
        session.drag_to((0.1, 0.1));
        session.finish_drag();
        assert!((pixel_ratio(&session, 4000, 6000) - 8.0 / 15.0).abs() < 1.0e-9);
    }

    #[test]
    fn captured_ratio_flips() {
        // Orientation flips happen in pixel space, as with presets. Storing
        // the capture in normalized units would yield 1.2 here, not 0.5333.
        let mut session = session_resized_to_1875();
        session.set_locked(true);
        session.flip_ratio();
        let flipped = 1.0 / 1.875;
        assert!((pixel_ratio(&session, 6000, 4000) - flipped).abs() < 1.0e-9);
        session.begin_drag(CropHandle::NorthWest, (session.draft().left, 0.0));
        session.drag_to((0.05, 0.05));
        session.finish_drag();
        assert!((pixel_ratio(&session, 6000, 4000) - flipped).abs() < 1.0e-9);
        session.flip_ratio();
        assert!((pixel_ratio(&session, 6000, 4000) - 1.875).abs() < 1.0e-9);
    }

    #[test]
    fn selecting_free_unlocks_and_keeps_draft() {
        let mut session = CropToolSession::new(None, 6000, 4000);
        session.set_aspect(CropAspect::ThreeTwo);
        session.begin_drag(CropHandle::NorthWest, (0.0, 0.0));
        session.drag_to((0.2, 0.2));
        session.finish_drag();
        let before = session.draft();
        session.set_aspect(CropAspect::Free);
        assert!(!session.locked());
        assert_eq!(session.draft(), before);
        session.begin_drag(CropHandle::SouthEast, (1.0, 1.0));
        session.drag_to((0.6, 0.4));
        session.finish_drag();
        let ratio = pixel_ratio(&session, 6000, 4000);
        assert!((ratio - 1.5).abs() > 1.0e-9);
    }

    #[test]
    fn preset_after_free_capture_wins() {
        let mut session = session_resized_to_1875();
        session.set_locked(true);
        session.set_aspect(CropAspect::Square);
        assert!(session.locked());
        let draft = session.draft();
        session.begin_drag(CropHandle::NorthWest, (draft.left, draft.top));
        session.drag_to((0.05, 0.05));
        session.finish_drag();
        assert!((pixel_ratio(&session, 6000, 4000) - 1.0).abs() < 1.0e-9);
    }

    #[test]
    fn reticking_lock_recaptures_current_draft() {
        let mut session = session_resized_to_1875();
        session.set_locked(true);
        session.set_locked(false);
        session.begin_drag(CropHandle::NorthWest, (0.0, 0.0));
        session.drag_to((0.2, 0.05));
        session.finish_drag();
        // Untouched the ratio drifted off 1.875; reticking pins the new one.
        session.set_locked(true);
        let draft = session.draft();
        session.begin_drag(CropHandle::NorthWest, (draft.left, draft.top));
        session.drag_to((0.1, 0.02));
        session.finish_drag();
        let ratio = pixel_ratio(&session, 6000, 4000);
        // 1800x1400 px = (0.5-0.2)*6000 x (0.4-0.05)*4000 captured at retick -> 1800/1400 = 9/7
        assert!((ratio - 9.0 / 7.0).abs() < 1.0e-9);
        assert!((ratio - 1.875).abs() > 1.0e-9);
    }

    #[test]
    fn reselecting_free_unlocks_captured_lock() {
        // `set_aspect` runs unconditionally: re-clicking the selected Free
        // preset also unlocks a captured lock.
        let mut session = session_resized_to_1875();
        session.set_locked(true);
        let before = session.draft();
        session.set_aspect(CropAspect::Free);
        assert!(!session.locked());
        assert_eq!(session.draft(), before);
    }

    #[test]
    fn lock_on_full_frame_locks_image_aspect() {
        let mut session = CropToolSession::new(None, 6000, 4000);
        session.set_locked(true);
        session.begin_drag(CropHandle::NorthWest, (0.0, 0.0));
        session.drag_to((0.25, 0.15));
        session.finish_drag();
        assert!((pixel_ratio(&session, 6000, 4000) - 1.5).abs() < 1.0e-9);
    }

    #[test]
    fn locked_preset_edge_and_orientation_paths() {
        let mut session = CropToolSession::new(None, 6000, 4000);
        session.set_aspect(CropAspect::ThreeTwo);
        session.begin_drag(CropHandle::East, (1.0, 0.5));
        session.drag_to((0.7, 0.5));
        session.finish_drag();
        assert!((pixel_ratio(&session, 6000, 4000) - 1.5).abs() < 1.0e-9);

        let mut session = CropToolSession::new(None, 6000, 4000);
        session.set_aspect(CropAspect::Square);
        session.begin_drag(CropHandle::South, (0.5, 1.0));
        session.drag_to((0.5, 0.6));
        session.finish_drag();
        assert!((pixel_ratio(&session, 6000, 4000) - 1.0).abs() < 1.0e-9);

        let mut session = CropToolSession::new(None, 6000, 4000);
        session.set_aspect(CropAspect::Original);
        session.flip_ratio();
        assert!((pixel_ratio(&session, 6000, 4000) - 2.0 / 3.0).abs() < 1.0e-9);
    }

    #[test]
    fn trying_ratios_does_not_shrink_the_crop() {
        let mut session = session_resized_to_1875();
        session.set_aspect(CropAspect::Square);
        let square = session.draft();
        session.set_aspect(CropAspect::SixteenNine);
        session.flip_ratio();
        session.flip_ratio();
        session.set_aspect(CropAspect::Square);
        assert_eq!(session.draft(), square);
        assert_eq!(session.output_dimensions(), (1600, 1600));
        // A crop drawn at a ratio is what the next one is fitted into.
        session.begin_drag(CropHandle::SouthEast, (square.right, square.bottom));
        session.drag_to((square.right - 0.1, square.bottom - 0.15));
        session.finish_drag();
        session.set_aspect(CropAspect::Original);
        assert_eq!(session.output_dimensions(), (1000, 666));
    }

    #[test]
    fn unlocking_keeps_the_crop_and_resetting_clears_the_ratio() {
        let mut session = CropToolSession::new(None, 6000, 4000);
        session.set_aspect(CropAspect::FourFive);
        session.flip_ratio();
        let draft = session.draft();
        session.set_locked(false);
        assert_eq!(
            (session.draft(), session.aspect()),
            (draft, CropAspect::Free)
        );
        session.flip_ratio();
        assert_eq!(session.draft(), draft, "there is no ratio to flip");
        session.set_locked(true);
        assert_eq!(session.draft(), draft);
        session.reset();
        assert!(!session.locked() && !session.portrait() && !session.is_modified());
        assert_eq!(session.output_dimensions(), (6000, 4000));
    }

    #[test]
    fn fitting_the_photos_own_ratio_is_no_crop() {
        for (width, height) in [(6000, 4000), (6048, 4024), (4672, 7008), (6001, 3999)] {
            let mut session = CropToolSession::new(None, width, height);
            session.set_aspect(CropAspect::Original);
            assert_eq!(session.committed_crop(), None, "{width} × {height}");
        }
    }

    #[test]
    fn the_draft_turns_with_the_photo_and_keeps_its_ratio_locked() {
        let committed = rohditor_edit::NormalizedCropRect {
            left: 0.25,
            top: 0.125,
            right: 0.625,
            bottom: 0.75,
        };
        let mut session = CropToolSession::new(Some(committed), 6000, 4000)
            .with_orientation(Orientation::Rotate90, Orientation::Rotate90);
        session.set_aspect(CropAspect::ThreeTwo);
        let landscape = session.output_dimensions();
        assert!(session.is_modified());
        // The recipe is turned a quarter clockwise, the camera's orientation being Rotate90.
        let mut geometry = GeometryAdjustments {
            crop: Some(committed),
            ..GeometryAdjustments::default()
        }
        .reoriented(Orientation::Rotate90, Orientation::Rotate90);
        session.sync(&geometry);
        assert_eq!(
            session.output_dimensions(),
            (landscape.1, landscape.0),
            "the drafted crop turned along"
        );
        assert!(session.is_modified(), "the draft is still not applied");
        assert!((pixel_ratio(&session, 4000, 6000) - 2.0 / 3.0).abs() < 1.0e-9);
        // Dragging keeps the turned ratio.
        let draft = session.draft();
        session.begin_drag(CropHandle::NorthWest, (draft.left, draft.top));
        session.drag_to((draft.left + 0.05, draft.top + 0.02));
        session.finish_drag();
        assert!((pixel_ratio(&session, 4000, 6000) - 2.0 / 3.0).abs() < 1.0e-9);
        // Discarding goes back to the turned committed crop: the recipe's.
        assert!(session.discard_changes());
        assert_eq!(session.committed_crop(), geometry.crop);
        // Turning back, as undo does, restores the photo's size.
        geometry = geometry.reoriented(Orientation::Rotate90, Orientation::Rotate270);
        session.sync(&geometry);
        assert_eq!(session.committed_crop(), geometry.crop);
        assert!(!session.is_modified());
        assert_eq!(session.output_dimensions(), (2250, 2500));
    }

    /// A 600×400 photo straightened by 8°, with the crop that straightening chose.
    fn straightened_session() -> (CropToolSession, GeometryAdjustments) {
        let geometry = GeometryAdjustments::default().straightened((600, 400), 8.0);
        let session =
            CropToolSession::new(geometry.crop, 600, 400).with_transform(Keystone::NEUTRAL, 8.0);
        (session, geometry)
    }

    fn fits(session: &CropToolSession) -> bool {
        rohditor_edit::TransformedCanvas::new(
            (600, 400),
            session.keystone(),
            session.straighten_degrees(),
        )
        .contains(session.draft(), 1e-9)
    }

    #[test]
    fn drags_and_resizes_stop_at_the_edge_of_the_straightened_photo() {
        let (mut session, geometry) = straightened_session();
        assert!(!session.is_modified());
        assert_eq!(session.committed_crop(), geometry.crop);
        // Pulling a corner outwards cannot grow the largest crop.
        let corner = (session.draft().right, session.draft().bottom);
        session.begin_drag(CropHandle::SouthEast, corner);
        session.drag_to((1.0, 1.0));
        session.finish_drag();
        assert!(fits(&session));
        // Shrink it, then move it far to the right: it stops inside the photo.
        session.begin_drag(
            CropHandle::SouthEast,
            (session.draft().right, session.draft().bottom),
        );
        session.drag_to((0.6, 0.6));
        session.finish_drag();
        let shrunk = session.draft();
        assert!(fits(&session));
        session.begin_drag(CropHandle::Move, (0.4, 0.4));
        session.drag_to((1.4, 0.45));
        session.finish_drag();
        assert!(fits(&session));
        assert!(
            session.draft().left > shrunk.left,
            "it moved as far as it could"
        );
        // A ratio is fitted inside too.
        session.set_aspect(CropAspect::Square);
        assert!(fits(&session));
        session.reset();
        assert!(fits(&session));
        assert_eq!(session.committed_crop(), geometry.crop);
    }

    #[test]
    fn a_straightened_recipe_shrinks_a_drafted_crop_and_replaces_an_untouched_one() {
        let (mut session, geometry) = straightened_session();
        let more = geometry.straightened((600, 400), 12.0);
        session.sync(&more);
        assert_eq!(session.draft(), more.crop.expect("crop"));
        assert!(!session.is_modified());
        // A drafted crop of the user's own shrinks to fit the new angle.
        session.begin_drag(
            CropHandle::NorthWest,
            (session.draft().left, session.draft().top),
        );
        session.drag_to((0.3, 0.3));
        session.finish_drag();
        let drafted = session.draft();
        let most = more.straightened((600, 400), 20.0);
        session.sync(&most);
        assert!(fits(&session));
        assert!(session.is_modified());
        assert!(session.draft().right - session.draft().left <= drafted.right - drafted.left);
    }

    #[test]
    fn a_drawn_line_gives_the_angle_that_levels_it() {
        let (mut session, _) = straightened_session();
        session.set_line_tool(Some(LineTool::Straighten));
        assert_eq!(session.line_tool(), Some(LineTool::Straighten));
        // Falling by 4 pixels over 60 to the right: tilted 3.81° clockwise.
        session.begin_line((0.2, 0.5));
        session.line_to((0.3, 0.51));
        let (keystone, angle) = session.finish_line().expect("long enough");
        let tilt = (4.0_f64 / 60.0).atan().to_degrees();
        assert!((angle - (8.0 - tilt)).abs() < 1e-9, "{angle}");
        assert_eq!(keystone, Keystone::NEUTRAL);
        assert_eq!(session.line_tool(), None, "back to cropping");
        session.set_line_tool(Some(LineTool::Straighten));
        session.begin_line((0.2, 0.5));
        session.line_to((0.201, 0.5));
        assert_eq!(session.finish_line(), None, "too short");
        assert_eq!(
            session.line_tool(),
            Some(LineTool::Straighten),
            "still drawing"
        );
    }

    #[test]
    fn two_guides_give_a_keystone_correction() {
        let mut session = CropToolSession::new(None, 600, 400);
        session.set_line_tool(Some(LineTool::Guides));
        // Two sides of a building, leaning towards each other at the top.
        session.begin_line((0.2, 0.9));
        session.line_to((0.27, 0.1));
        assert_eq!(session.finish_line(), None, "waits for the second guide");
        assert!(session.guide().is_some());
        assert_eq!(session.line_tool(), Some(LineTool::Guides));
        session.begin_line((0.8, 0.9));
        session.line_to((0.75, 0.1));
        let (keystone, degrees) = session.finish_line().expect("two verticals");
        assert!(keystone.vertical > 0.0, "{keystone:?}");
        assert_eq!(keystone.horizontal, 0.0);
        // They lean unevenly, so a small turn makes them plumb.
        assert!(degrees != 0.0 && degrees.abs() < 5.0, "{degrees}");
        assert_eq!(session.line_tool(), None);
        assert_eq!(session.guide(), None);
    }

    #[test]
    fn a_keystoned_recipe_keeps_the_draft_inside_and_turns_with_the_photo() {
        let keystone = Keystone {
            vertical: 0.7,
            horizontal: 0.0,
        };
        let geometry = GeometryAdjustments::default().keystoned((600, 400), keystone);
        let mut session = CropToolSession::new(None, 600, 400);
        session.sync(&geometry);
        assert_eq!(session.keystone(), keystone);
        assert_eq!(session.committed_crop(), geometry.crop);
        assert!(fits(&session));
        assert!(session.transformed_photo_corners().is_some());
        session.reset();
        assert!(fits(&session));
        // A quarter turn makes it a horizontal correction, and the draft still fits.
        let turned = geometry.reoriented(Orientation::Normal, Orientation::Rotate90);
        session.sync(&turned);
        assert_eq!(session.keystone(), turned.keystone);
        assert!(session.keystone().horizontal > 0.0);
        assert!(
            rohditor_edit::TransformedCanvas::new((400, 600), session.keystone(), 0.0)
                .contains(session.draft(), 1e-9)
        );
    }
}
