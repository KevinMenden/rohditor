//! Object selection on the open photo: the Masks tool's mode in which clicks select an object.
//!
//! The engine's `OpenDocument` owns the selection; this starts it with the model chosen in the
//! settings, hands it the clicks, and ends it when the tool leaves the mode. The worker's and the
//! mask service's answers reach it the same way as those of the Subject and Sky masks (see
//! `ai_masks`).

use gpui::Context;
use rohditor_engine::models::ModelRole;
use rohditor_engine::open_document::{ObjectClick, ObjectSelectionStatus};
use rohditor_engine::tools::MaskEditMode;
use rohditor_neural::PromptLabel;

use super::Session;

impl Session {
    /// What to show about object selection, while the Masks tool selects an object.
    pub fn object_selection_status(&self) -> Option<ObjectSelectionStatus> {
        self.document.as_ref()?.object_selection_status()
    }

    /// The clicks of the object being selected, to draw them on the photo.
    pub fn object_clicks(&self) -> &[ObjectClick] {
        self.document
            .as_ref()
            .map_or(&[], |document| document.object_clicks())
    }

    /// Start (or start again) selecting an object, which prepares the photo for the model.
    pub(super) fn start_object_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(document) = self.document.as_mut() {
            let model = self
                .renderer
                .settings
                .active_model(ModelRole::InteractiveMask);
            let options = self.renderer.preview_options();
            document.start_object_selection(
                &self.renderer.coordinator,
                &self.masks,
                model.map(str::to_owned),
                options,
            );
        }
        self.tick(cx);
    }

    /// A click on the photo at `position`, 0 to 1 over the photo as shown. `exclude` leaves what
    /// is there out of the selection instead of adding it.
    pub fn click_object(&mut self, position: (f64, f64), exclude: bool, cx: &mut Context<Self>) {
        let Some(geometry) = self.mask_geometry() else {
            return;
        };
        if let Some(document) = self.document.as_mut() {
            let label = if exclude {
                PromptLabel::Background
            } else {
                PromptLabel::Foreground
            };
            document.click_object(&self.masks, &geometry, position, label);
        }
        self.tick(cx);
    }

    /// Ends the selection once the Masks tool left object selection, and installs an answer that
    /// waited for a slider gesture. Returns whether the recipe changed.
    pub(super) fn sync_object_selection(&mut self) -> bool {
        let selecting = self
            .tool
            .masks()
            .is_some_and(|masks| masks.mode == MaskEditMode::PickObject);
        let Some(document) = self.document.as_mut() else {
            return false;
        };
        if !selecting {
            document.end_object_selection(&self.masks);
            return false;
        }
        document.sync_object_selection(self.tool.masks_mut())
    }
}
