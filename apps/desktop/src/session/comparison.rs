//! The before/after comparison: which mode the viewport shows, and the before frames the engine
//! renders for it.
//!
//! The mode belongs to the session, not to a photo, so it stays while photos are switched. The
//! engine renders the before; this only starts and stops it and shows its frames.
//!
//! Instead of its before, the open photo can be compared with another one, the candidate. That is
//! always side by side, and ends when either photo is left.

use gpui::Context;
use rohditor_engine::coordinator::WorkerEvent;
use rohditor_engine::open_document::{BeforeBaseline, ComparisonEvent, OpenDocument};
use rohditor_engine::preview::PreviewSource;
use rohditor_engine::view::{
    CandidateFrame, ComparisonMode, ComparisonView, FittedImage, PhotoSide, ViewRect, ViewState,
};

use super::Session;
use super::display::Display;

impl Session {
    pub const fn comparison(&self) -> ComparisonView {
        self.comparison
    }

    /// The other photo, while two photos are compared.
    pub fn candidate(&self) -> Option<&OpenDocument> {
        self.document.as_ref()?.candidate()
    }

    /// Which of the two photos compared is active; `None` unless two are.
    pub fn active_side(&self) -> Option<PhotoSide> {
        self.candidate().map(|_| self.comparison.active_side())
    }

    /// The photo that ratings and other marks go to: the active one of two that are compared, or
    /// else the open one.
    pub fn active_photo(&self) -> Option<&OpenDocument> {
        match self.active_side() {
            Some(PhotoSide::Candidate) => self.candidate(),
            Some(PhotoSide::Open) | None => self.document(),
        }
    }

    /// Make one of the two photos compared the active one.
    pub fn activate_side(&mut self, side: PhotoSide, cx: &mut Context<Self>) {
        if self.active_side().is_some_and(|active| active != side) {
            self.comparison.activate(side);
            cx.notify();
        }
    }

    /// Let the candidate zoom and pan on its own, or show it with the edit's zoom and pan again.
    pub fn toggle_linked_zoom(
        &mut self,
        edit_image: FittedImage,
        candidate_image: FittedImage,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.document.as_ref() else {
            return;
        };
        if self.comparison.is_linked() {
            let view = &document.preview.view;
            self.comparison.unlink(view, edit_image, candidate_image);
        } else {
            self.comparison.link();
        }
        self.follow_link();
        cx.notify();
    }

    /// Render the candidate at the resolution of the edit while linked, or at its own.
    fn follow_link(&mut self) {
        if let Some(document) = self.document.as_mut() {
            document.link_candidate(self.comparison.is_linked());
            self.renderer.follow_comparison(document);
        }
    }

    /// Show the whole candidate while it is unlinked, rendered at the fitted preview size.
    pub fn show_candidate_fit(&mut self, cx: &mut Context<Self>) {
        self.render_candidate_at_source_scale(false);
        self.comparison.fit_candidate();
        cx.notify();
    }

    /// Show one pixel of the unlinked candidate per device pixel, once it is rendered at source
    /// resolution. When it cannot be, its view stays as it is.
    pub fn show_candidate_actual_size(&mut self, cx: &mut Context<Self>) {
        self.render_candidate_at_source_scale(true);
        let Some(document) = self.document.as_ref() else {
            return;
        };
        let refused = document
            .comparison()
            .is_some_and(|comparison| comparison.source_scale_refused());
        if !refused {
            self.comparison
                .show_candidate_actual_size(document.candidate_awaits_source_scale());
        }
        cx.notify();
    }

    fn render_candidate_at_source_scale(&mut self, source_scale: bool) {
        if let Some(document) = self.document.as_mut() {
            document.request_candidate_source_scale(source_scale);
            self.renderer.follow_comparison(document);
        }
    }

    /// Change the view of an unlinked candidate.
    pub fn change_candidate_view(
        &mut self,
        change: impl FnOnce(&mut ViewState),
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.comparison.unlinked_view_mut() {
            change(view);
            cx.notify();
        }
    }

    /// Show the photo (or **Virtual copy**) `photo` next to the open one. When it takes the place
    /// of another candidate, the active side and an unlinked view stay.
    pub fn compare_photo(&mut self, photo: rohditor_sidecar::PhotoId, cx: &mut Context<Self>) {
        let candidate = self.new_document(photo);
        let Some(document) = self.document.as_mut() else {
            return;
        };
        let replaces = document.candidate().is_some();
        document.set_candidate(&self.renderer.coordinator, candidate);
        self.display.clear_before();
        if replaces {
            self.comparison.candidate_replaced();
        } else {
            self.comparison.stop();
            self.comparison.toggle(ComparisonMode::SideBySide);
        }
        self.remove_retired_images(cx);
        cx.notify();
    }

    /// Show only the open photo again. Does nothing unless two photos are compared.
    pub fn end_photo_comparison(&mut self, cx: &mut Context<Self>) {
        if self.candidate().is_none() {
            return;
        }
        self.comparison.stop();
        self.stop_comparison();
        self.remove_retired_images(cx);
        cx.notify();
    }

    /// The before frame, or the candidate's, once one is shown.
    pub const fn before_display(&self) -> Option<&Display> {
        self.display.before()
    }

    /// What the before shows, for its label; `None` unless comparing.
    pub fn before_baseline(&self) -> Option<BeforeBaseline> {
        let document = self.document.as_ref()?;
        document.is_comparing().then(|| document.before_baseline())
    }

    /// What the before shows when comparing, also while not comparing.
    pub const fn compared_with(&self) -> BeforeBaseline {
        self.compared_with
    }

    /// Compare with `baseline` from now on. A before that is shown is rendered again; the mode
    /// stays as it is.
    pub fn compare_with(&mut self, baseline: BeforeBaseline, cx: &mut Context<Self>) {
        self.compared_with = baseline;
        if let Some(document) = self
            .document
            .as_mut()
            .filter(|document| document.is_comparing())
        {
            document.set_before_baseline(baseline);
            self.renderer.follow_comparison(document);
        }
        cx.notify();
    }

    /// Show `mode`, or stop comparing when it is shown already. The zoom stays as it is: the
    /// before is the fitted frame, scaled into the edit's place (see the engine's comparison).
    /// The before takes the place of a candidate.
    pub fn toggle_comparison(&mut self, mode: ComparisonMode, cx: &mut Context<Self>) {
        self.end_photo_comparison(cx);
        self.comparison.toggle(mode);
        if self.comparison.mode().is_some() {
            self.start_comparison();
        } else {
            self.stop_comparison();
            self.remove_retired_images(cx);
        }
        cx.notify();
    }

    /// Put the split divider through `point` in `viewport`. Nothing is rendered again for it.
    pub fn move_divider(&mut self, viewport: ViewRect, point: [f32; 2], cx: &mut Context<Self>) {
        self.comparison.move_divider(viewport, point);
        cx.notify();
    }

    /// Render the before of the open photo, when comparing.
    pub(super) fn start_comparison(&mut self) {
        if self.comparison.mode().is_none() {
            return;
        }
        if let Some(document) = self.document.as_mut() {
            if !document.is_comparing() {
                document.start_comparison(self.compared_with);
            }
            self.renderer.follow_comparison(document);
        }
    }

    fn stop_comparison(&mut self) {
        if let Some(document) = self.document.as_mut() {
            document.stop_comparison(&self.renderer.coordinator);
        }
        self.display.clear_before();
    }

    /// Handle a worker result of the comparison. Any other event is handed back.
    pub(super) fn process_comparison_event(&mut self, event: WorkerEvent) -> Option<WorkerEvent> {
        let Some(document) = self.document.as_mut() else {
            return Some(event);
        };
        match document.comparison_worker_event(event) {
            ComparisonEvent::Other(event) => Some(*event),
            ComparisonEvent::Handled { image } => {
                if let Some(image) = image {
                    if document.candidate().is_some() {
                        let source_scale = document
                            .comparison()
                            .and_then(|comparison| comparison.preview().source)
                            .is_some_and(PreviewSource::is_source_scale);
                        self.comparison.candidate_frame_ready(CandidateFrame {
                            size: [image.width as f32, image.height as f32],
                            source_scale,
                        });
                    }
                    self.display
                        .show_before_image(image.width, image.height, &image.pixels);
                }
                // A candidate that was decoded, or whose look is known now, is rendered.
                self.renderer.follow_comparison(document);
                None
            }
        }
    }
}
