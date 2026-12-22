//! The candidate of a comparison of two photos. It follows the edit's zoom and pan, but is placed
//! by its own size, as the two photos may differ in it.

use gpui::{App, Window};
use rohditor_engine::view::{FittedImage, ImagePlacement, Pane};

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

    /// How far the edit moves for each pixel the photo under `position` moves. It is 1 but for a
    /// candidate shown at another size: with it, what is under the pointer stays there.
    pub(super) fn edit_per_pixel(&self, position: [f32; 2], window: &Window, cx: &App) -> [f32; 2] {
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
