//! The before/after comparison: which mode the viewport shows, and the before frames the engine
//! renders for it.
//!
//! The mode belongs to the session, not to a photo, so it stays while photos are switched. The
//! engine renders the before; this only starts and stops it and shows its frames.

use gpui::Context;
use rohditor_engine::coordinator::WorkerEvent;
use rohditor_engine::open_document::{BeforeBaseline, ComparisonEvent};
use rohditor_engine::view::{ComparisonMode, ComparisonView, ViewRect};

use super::Session;
use super::display::Display;

impl Session {
    pub const fn comparison(&self) -> ComparisonView {
        self.comparison
    }

    /// The before frame, once one is shown.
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
    pub fn toggle_comparison(&mut self, mode: ComparisonMode, cx: &mut Context<Self>) {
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
                    self.display
                        .show_before_image(image.width, image.height, &image.pixels);
                }
                None
            }
        }
    }
}
