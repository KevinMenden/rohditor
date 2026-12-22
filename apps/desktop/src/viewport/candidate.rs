//! The candidate of a comparison of two photos. It follows the edit's zoom and pan, but is placed
//! by its own size, as the two photos may differ in it. Unlinked, it has a zoom and pan of its own.

use gpui::{App, Context, Window};
use rohditor_engine::view::{FittedImage, ImagePlacement, Pane, PhotoSide, ViewState};

use super::{Geometry, Viewport, geometry};

impl Geometry {
    fn fitted(self) -> FittedImage {
        FittedImage {
            size: self.image,
            fit_scale: self.fit(),
        }
    }
}

impl Viewport {
    /// The candidate's geometry in `pane`, once it is shown.
    fn candidate_geometry(&self, pane: Pane, window: &Window, cx: &App) -> Option<Geometry> {
        let session = self.session.read(cx);
        session.candidate()?;
        Some(geometry(session.before_display()?, pane, window))
    }

    /// Where the candidate is in `pane`, once it is shown.
    pub(super) fn candidate_placement(
        &self,
        pane: Pane,
        window: &Window,
        cx: &App,
    ) -> Option<ImagePlacement> {
        let candidate = self.candidate_geometry(pane, window, cx)?;
        // Until the edit has a frame, its view is the fitted one, which needs no size.
        let edit = self
            .primary(window, cx)
            .map_or(candidate, |(_, geometry)| geometry);
        let session = self.session.read(cx);
        let view = session.comparison().candidate_view(
            &session.document()?.preview.view,
            edit.fitted(),
            candidate.fitted(),
        );
        Some(view.placement(candidate.fit(), pane.area.center(), candidate.image))
    }

    /// The photo under `position` when two are compared; the open one otherwise.
    pub(super) fn side_at(&self, position: [f32; 2], cx: &App) -> PhotoSide {
        let candidate = self.session.read(cx).candidate().is_some()
            && self
                .layout(cx)
                .before
                .is_some_and(|pane| pane.visible.contains(position));
        if candidate {
            PhotoSide::Candidate
        } else {
            PhotoSide::Open
        }
    }

    /// The photo whose view the zoom commands change: the open one, unless the candidate is
    /// active and has a view of its own.
    pub(super) fn zoomed_side(&self, cx: &App) -> PhotoSide {
        let session = self.session.read(cx);
        match session.active_side() {
            Some(PhotoSide::Candidate) if !session.comparison().is_linked() => PhotoSide::Candidate,
            _ => PhotoSide::Open,
        }
    }

    /// The unlinked candidate's own view and its geometry, once it is shown.
    pub(super) fn unlinked_candidate(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<(ViewState, Geometry)> {
        let view = self.session.read(cx).comparison().unlinked_view()?;
        let pane = self.layout(cx).before?;
        Some((view, self.candidate_geometry(pane, window, cx)?))
    }

    /// Unlink the zoom and pan of the two photos compared, or link them again. Does nothing until
    /// both are shown.
    pub fn toggle_linked_zoom(&mut self, window: &Window, cx: &mut Context<Self>) {
        let layout = self.layout(cx);
        let candidate = layout
            .before
            .and_then(|pane| self.candidate_geometry(pane, window, cx));
        if let Some((candidate, (_, edit))) = candidate.zip(self.primary(window, cx)) {
            self.session.update(cx, |session, cx| {
                session.toggle_linked_zoom(edit.fitted(), candidate.fitted(), cx);
            });
        }
    }

    /// How far the edit moves for each pixel the photo under `position` moves. It is 1 but for a
    /// linked candidate shown at another size: with it, what is under the pointer stays there.
    pub(super) fn edit_per_pixel(&self, position: [f32; 2], window: &Window, cx: &App) -> [f32; 2] {
        if !self.session.read(cx).comparison().is_linked() {
            return [1.0, 1.0];
        }
        let layout = self.layout(cx);
        let candidate = layout
            .before
            .filter(|pane| pane.visible.contains(position))
            .and_then(|pane| self.candidate_geometry(pane, window, cx));
        let Some((candidate, (_, edit))) = candidate.zip(self.primary(window, cx)) else {
            return [1.0, 1.0];
        };
        [0, 1]
            .map(|axis| (edit.image[axis] * edit.fit()) / (candidate.image[axis] * candidate.fit()))
    }
}
