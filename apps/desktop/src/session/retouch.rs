//! The Retouch tool: what the panel and the pointer on the photo change.

use gpui::Context;
use rohditor_edit::EditRecipe;
use rohditor_engine::tools::{BrushKeySteps, RetouchSettings, RetouchToolSession, ToolView};

use super::{EditPhase, Session};

impl Session {
    /// The Retouch tool, if it is active.
    pub const fn retouch(&self) -> Option<&RetouchToolSession> {
        self.tool.retouch()
    }

    /// The pointer was pressed at `position`, 0 to 1 over the photo, which is shown as `view`:
    /// grab the spot there, or start a new one.
    pub fn press_retouch(&mut self, position: (f64, f64), view: &ToolView, cx: &mut Context<Self>) {
        if let Some(document) = self.document.as_mut()
            && let Some(retouch) = self.tool.retouch_mut()
        {
            retouch.press(document.edits.recipe(), view, position);
            // Moving a spot is one undo step. A new one is not in the recipe while it is drawn.
            if retouch.selected().is_some() {
                document.edits.begin_gesture();
            }
        }
        self.tick(cx);
    }

    /// The pointer moved through `positions` since the last frame.
    pub fn drag_retouch(
        &mut self,
        positions: impl IntoIterator<Item = (f64, f64)>,
        view: &ToolView,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        for position in positions {
            changed |= self.install_retouch(EditPhase::Dragging, |retouch, recipe| {
                retouch.drag_to(recipe, view, position)
            });
        }
        if changed {
            self.queue_preview();
        }
        self.tick(cx);
    }

    /// The pointer was released. A spot that was drawn joins the recipe once it has a source.
    pub fn release_retouch(&mut self, cx: &mut Context<Self>) {
        if let Some(document) = self.document.as_mut()
            && let Some(retouch) = self.tool.retouch_mut()
        {
            match retouch.release() {
                Some(spot) => {
                    let options = self.renderer.preview_options();
                    document.place_spot(&self.renderer.coordinator, spot, options);
                }
                None => document.edits.finish_gesture(),
            }
        }
        self.tick(cx);
    }

    /// Change the selected spot, or else the next one.
    pub fn set_retouch(
        &mut self,
        settings: RetouchSettings,
        phase: EditPhase,
        cx: &mut Context<Self>,
    ) {
        if self.install_retouch(phase, |retouch, recipe| {
            retouch.change_settings(recipe, settings)
        }) {
            self.queue_preview();
        }
        self.tick(cx);
    }

    pub fn delete_spot(&mut self, cx: &mut Context<Self>) {
        if self.install_retouch(EditPhase::Finished, RetouchToolSession::delete_selected) {
            self.queue_preview();
        }
        self.tick(cx);
    }

    /// Change the brush at the pointer.
    pub fn step_retouch_brush(&mut self, steps: BrushKeySteps, cx: &mut Context<Self>) {
        if let Some(retouch) = self.tool.retouch_mut() {
            retouch.step_brush(steps);
            cx.notify();
        }
    }

    /// Select no spot. Returns whether one was selected.
    pub fn deselect_spot(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(document) = self.document.as_ref() else {
            return false;
        };
        let Some(retouch) = self.tool.retouch_mut() else {
            return false;
        };
        let selected = retouch.selected().is_some();
        if selected {
            retouch.select(document.edits.recipe(), None);
            cx.notify();
        }
        selected
    }

    /// Add the new spots that have a source by now. Returns whether the recipe changed.
    pub(super) fn sync_placed_spots(&mut self) -> bool {
        let Some(document) = self.document.as_mut() else {
            return false;
        };
        let Some(index) = document.sync_placed_spots() else {
            return false;
        };
        if let Some(retouch) = self.tool.retouch_mut() {
            retouch.select_placed(document.edits.recipe(), index);
        }
        true
    }

    /// Install what the tool makes of the recipe. Returns whether it changed.
    fn install_retouch(
        &mut self,
        phase: EditPhase,
        change: impl FnOnce(&mut RetouchToolSession, &EditRecipe) -> Option<EditRecipe>,
    ) -> bool {
        let Some(document) = self.document.as_mut() else {
            return false;
        };
        let next = self
            .tool
            .retouch_mut()
            .and_then(|retouch| change(retouch, document.edits.recipe()));
        next.is_some_and(|next| match phase {
            EditPhase::Dragging => document.edits.set_during_gesture(next),
            EditPhase::Finished => document.edits.set_discrete(next),
        })
    }
}
