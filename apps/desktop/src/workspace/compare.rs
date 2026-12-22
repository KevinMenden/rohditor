//! The comparison of two photos chosen in the library: the open photo next to a candidate, which
//! can be stepped through the other photos.

use gpui::Context;
use rohditor_catalog::PhotoId;

use super::Workspace;
use super::views::MainView;
use crate::ui::overlays::ToastKind;

impl Workspace {
    /// Compare the first two selected photos (or **Virtual copies**) side by side, or leave that
    /// comparison for where it was started.
    pub(super) fn toggle_photo_pair(&mut self, cx: &mut Context<Self>) {
        if self.session.read(cx).candidate().is_some() {
            match self.compared_from {
                MainView::Gallery => self.show_gallery(cx),
                MainView::Editor => self.end_photo_pair(cx),
            }
            return;
        }
        let selected = self.library.read(cx).selected_photos();
        let [first, second, ..] = selected.as_slice() else {
            self.overlays.update(cx, |overlays, cx| {
                let text = "Select two or more photos to compare them.".to_owned();
                overlays.toast(ToastKind::Error, text, cx);
            });
            return;
        };
        // The candidate is shown on the left, so opening the second photo keeps their order. A
        // selected photo that is open already stays open.
        let already_open = self.session.read(cx).document().map(|open| open.photo_id());
        let open = already_open
            .filter(|open| selected.contains(open))
            .unwrap_or_else(|| second.clone());
        let candidate = if open == *first { second } else { first }.clone();
        self.session.update(cx, |session, cx| {
            session.open_photo(open, cx);
            session.compare_photo(candidate, cx);
        });
        self.compared_from = self.view;
        self.compared = selected;
        self.enter_editor(cx);
    }

    /// Whether the candidate steps through the photos that were selected, rather than through all
    /// that are shown: with only the two compared there would be nothing to step to.
    fn steps_in_selection(&self) -> bool {
        self.compared.len() > 2
    }

    /// The photo to show in place of the candidate: the one after or before it, passing over the
    /// open one. `None` at either end.
    pub(super) fn adjacent_candidate(&self, forward: bool, cx: &Context<Self>) -> Option<PhotoId> {
        let session = self.session.read(cx);
        let (open, candidate) = session.document().zip(session.candidate())?;
        let step = |from: &PhotoId| {
            if !self.steps_in_selection() {
                return self.library.read(cx).adjacent(Some(from), forward);
            }
            let position = self.compared.iter().position(|photo| photo == from)?;
            let next = if forward {
                position + 1
            } else {
                position.checked_sub(1)?
            };
            self.compared.get(next).cloned()
        };
        let next = step(&candidate.photo_id())?;
        if next == open.photo_id() {
            step(&next)
        } else {
            Some(next)
        }
    }

    /// Compare the open photo with the one after or before the candidate.
    pub(super) fn step_candidate(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(next) = self.adjacent_candidate(forward, cx) {
            self.session
                .update(cx, |session, cx| session.compare_photo(next, cx));
        }
    }

    /// Make the other one of the two photos compared the active one.
    pub(super) fn switch_active_side(&mut self, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            if let Some(active) = session.active_side() {
                session.activate_side(active.other(), cx);
            }
        });
    }

    /// End the comparison of two photos, if there is one. The photos stepped through are selected
    /// again, or else the two last compared: opening one of them made it the whole selection.
    pub(super) fn end_photo_pair(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let Some((open, candidate)) = session.document().zip(session.candidate()) else {
            return;
        };
        let photos = if self.steps_in_selection() {
            self.compared.clone()
        } else {
            vec![open.photo_id(), candidate.photo_id()]
        };
        self.session
            .update(cx, |session, cx| session.end_photo_comparison(cx));
        self.library
            .update(cx, |library, cx| library.select_photos(&photos, cx));
    }
}
