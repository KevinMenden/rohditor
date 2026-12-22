//! The comparison of two photos chosen in the library: the open photo next to a candidate.

use gpui::Context;

use super::Workspace;
use super::views::MainView;
use crate::ui::overlays::ToastKind;

impl Workspace {
    /// Compare the two selected photos side by side, or leave that comparison for where it was
    /// started.
    pub(super) fn toggle_photo_pair(&mut self, cx: &mut Context<Self>) {
        if self.session.read(cx).candidate().is_some() {
            match self.compared_from {
                MainView::Gallery => self.show_gallery(cx),
                MainView::Editor => self.end_photo_pair(cx),
            }
            return;
        }
        let Ok([first, second]) = <[_; 2]>::try_from(self.library.read(cx).selected_photos())
        else {
            self.overlays.update(cx, |overlays, cx| {
                let text = "Select two photos to compare them.".to_owned();
                overlays.toast(ToastKind::Error, text, cx);
            });
            return;
        };
        // The candidate is shown on the left, so opening the second photo keeps their order. A
        // photo of the two that is open already stays open.
        let session = self.session.read(cx);
        let first_is_open = session.document().is_some_and(|open| open.path == first);
        let (open, candidate) = if first_is_open {
            (first, second)
        } else {
            (second, first)
        };
        self.session.update(cx, |session, cx| {
            session.open_file(open, cx);
            session.compare_photo(candidate, cx);
        });
        self.compared_from = self.view;
        self.enter_editor(cx);
    }

    /// End the comparison of two photos, if there is one. Both are selected again, as opening one
    /// of them made it the whole selection.
    pub(super) fn end_photo_pair(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let Some((open, candidate)) = session.document().zip(session.candidate()) else {
            return;
        };
        let pair = [open.path.clone(), candidate.path.clone()];
        self.session
            .update(cx, |session, cx| session.end_photo_comparison(cx));
        self.library
            .update(cx, |library, cx| library.select_photos(&pair, cx));
    }
}
