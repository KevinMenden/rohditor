//! The before/after comparison: which mode the viewport shows, and the before frames the engine
//! renders for it.
//!
//! The mode belongs to the session, not to a photo, so it stays while photos are switched. The
//! engine renders the before; this only starts and stops it and shows its frames.
//!
//! Instead of its before, the open photo can be compared with another one, the candidate. That is
//! always side by side, and ends when either photo is left.

use gpui::Context;
use rohditor_edit::DemosaicMethod;
use rohditor_engine::coordinator::WorkerEvent;
use rohditor_engine::open_document::{BeforeBaseline, ComparisonEvent, OpenDocument};
use rohditor_engine::view::{
    ComparisonMode, ComparisonView, FittedImage, PhotoSide, ViewRect, ViewState,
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
            self.renderer.follow_comparison(document, &mut self.display);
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
        if let Some(frame) = self
            .document
            .as_ref()
            .and_then(OpenDocument::candidate_source_scale)
        {
            self.comparison.show_candidate_actual_size(frame);
        }
        cx.notify();
    }

    fn render_candidate_at_source_scale(&mut self, source_scale: bool) {
        if let Some(document) = self.document.as_mut() {
            document.request_candidate_source_scale(source_scale);
            self.renderer.follow_comparison(document, &mut self.display);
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
        if !replaces {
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

    /// What the edit is compared with, for the label; `None` unless comparing.
    pub fn before_baseline(&self) -> Option<BeforeBaseline> {
        let document = self.document.as_ref()?;
        document
            .is_comparing()
            .then(|| document.before_baseline().clone())
    }

    /// What the edit is compared with, also while not comparing.
    pub const fn compared_with(&self) -> &BeforeBaseline {
        &self.compared_with
    }

    /// Compare with `baseline` from now on. A before that is shown is rendered again; the mode
    /// stays as it is.
    pub fn compare_with(&mut self, baseline: BeforeBaseline, cx: &mut Context<Self>) {
        self.compared_with = baseline.clone();
        if let Some(document) = self
            .document
            .as_mut()
            .filter(|document| document.is_comparing())
        {
            document.set_before_baseline(&self.renderer.coordinator, baseline);
            self.renderer.follow_comparison(document, &mut self.display);
        }
        // The GPU may have rendered it already.
        self.tick(cx);
    }

    /// The methods that the edit can be compared with: those that can develop the open photo but
    /// do not now: the classic ones, the active neural model and each installed one by its name.
    pub fn other_demosaics(&self) -> Vec<DemosaicMethod> {
        let (coordinator, options) = (&self.renderer.coordinator, self.settings().render_options());
        self.document.as_ref().map_or_else(Vec::new, |document| {
            let current = document.demosaic_method(coordinator, options);
            let named = self.demosaic_models().named().into_iter();
            (DemosaicMethod::ALL.into_iter())
                .chain(named.map(DemosaicMethod::NeuralModel))
                .filter(|method| !self.develops_alike(current.as_ref(), method))
                .filter(|method| document.can_compare_demosaic(coordinator, options, method))
                .collect()
        })
    }

    fn develops_alike(&self, current: Option<&DemosaicMethod>, method: &DemosaicMethod) -> bool {
        current.is_some_and(|current| self.demosaic_models().are_alike(current, method))
    }

    /// Why the edit cannot be compared with `method`, to tell the user who chose it.
    pub fn demosaic_comparison_refusal(&self, method: &DemosaicMethod) -> Option<String> {
        if *method == DemosaicMethod::Neural
            && let Some(refusal) = self.neural_refusal()
        {
            return Some(refusal);
        }
        let options = self.settings().render_options();
        let document = self.document.as_ref()?;
        let usable = document.can_compare_demosaic(&self.renderer.coordinator, options, method);
        (!usable && document.frame.is_some()).then(|| match method.neural_model() {
            Some(model) => format!("The neural model “{}” cannot be used.", model.name),
            None => "This photo is already demosaiced, so there is no method to choose.".to_owned(),
        })
    }

    /// The method that is compared with the edit's, unless the edit uses it already.
    pub fn usable_demosaic(&self) -> Option<DemosaicMethod> {
        let document = self.document.as_ref()?;
        let current =
            document.demosaic_method(&self.renderer.coordinator, self.settings().render_options());
        document
            .compared_demosaic()
            .filter(|method| !self.develops_alike(current.as_ref(), method))
    }

    /// Develop the photo with the method it is compared with, as one undo step. The comparison
    /// goes on, so that undo shows both methods again.
    pub fn use_compared_demosaic(&mut self, cx: &mut Context<Self>) {
        if let Some(method) = self.usable_demosaic() {
            self.set_photo_demosaic(Some(method), cx);
        }
    }

    /// The method that develops the edit, and the one shown in its place while its neural pass has
    /// not finished.
    pub fn edit_demosaic(&self) -> Option<(DemosaicMethod, Option<DemosaicMethod>)> {
        let (coordinator, options) = (&self.renderer.coordinator, self.settings().render_options());
        let document = self.document.as_ref()?;
        let method = document.demosaic_method(coordinator, options)?;
        Some((method, document.neural_stand_in(coordinator, options)))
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
        // The GPU may have rendered the before already.
        self.tick(cx);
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
                document.start_comparison(self.compared_with.clone());
            }
            self.renderer.follow_comparison(document, &mut self.display);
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
                    if let Some(frame) = document.candidate_frame(&image) {
                        self.comparison.candidate_frame_ready(frame);
                    }
                    self.display
                        .show_before_image(image.width, image.height, &image.pixels);
                }
                // A candidate that was decoded, or whose look is known now, is rendered.
                self.renderer.follow_comparison(document, &mut self.display);
                None
            }
        }
    }
}
