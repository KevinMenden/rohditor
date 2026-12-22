//! The Masks tool: what the panel and the pointer on the photo change.

use gpui::Context;
use rohditor_edit::ColorSample;
use rohditor_engine::document::{EditSession, PreviewTicket};
use rohditor_engine::tools::{ColorPick, MaskAction, MaskPointerEvents, MaskToolSession, ToolView};

use super::Session;

impl Session {
    /// The Masks tool, if it is active.
    pub const fn masks(&self) -> Option<&MaskToolSession> {
        self.tool.masks()
    }

    /// Carry out a request of the panel or a command.
    pub fn edit_masks(&mut self, action: MaskAction, cx: &mut Context<Self>) {
        let selects_object = matches!(action, MaskAction::SelectObject);
        self.change_masks(|masks, edits| masks.apply_action(edits, action), cx);
        if selects_object {
            self.start_object_selection(cx);
        }
    }

    /// Forward what the pointer did on the photo, which is shown as `view`.
    pub fn drive_masks(
        &mut self,
        events: &MaskPointerEvents,
        view: &ToolView,
        cx: &mut Context<Self>,
    ) {
        self.change_masks(|masks, edits| masks.drive_pointer(edits, events, view), cx);
    }

    /// The pointer was released, as a click on the pin of `clicked` if there is one.
    pub fn release_masks(&mut self, clicked: Option<u32>, cx: &mut Context<Self>) {
        self.change_masks(
            |masks, edits| {
                let changed = masks.finish_pointer(edits);
                if let Some(mask) = clicked {
                    masks.select_layer(edits.recipe(), mask);
                }
                changed
            },
            cx,
        );
    }

    /// The key that erases instead of painting, and the other way round, is held or not.
    pub fn hold_erase(&mut self, held: bool, cx: &mut Context<Self>) {
        if let Some(masks) = self.tool.masks_mut()
            && masks.erase_held != held
        {
            masks.erase_held = held;
            cx.notify();
        }
    }

    /// Pick the color at `position`, 0 to 1 over the photo, for the color range.
    pub fn pick_mask_color(
        &mut self,
        pick: ColorPick,
        position: (f64, f64),
        cx: &mut Context<Self>,
    ) {
        if let Some(document) = self.document.as_mut() {
            let options = self.renderer.preview_options();
            document.pick_color_range(&self.renderer.coordinator, pick, position, options);
        }
        self.tick(cx);
    }

    pub(super) fn mask_color_picked(
        &mut self,
        ticket: PreviewTicket,
        pick: ColorPick,
        sample: Result<ColorSample, String>,
    ) {
        let changed = self
            .document
            .as_mut()
            .filter(|document| document.id == ticket.document_id)
            .is_some_and(|document| {
                document.color_range_picked(self.tool.masks_mut(), ticket, pick, sample)
            });
        if changed {
            self.queue_preview();
        }
    }

    /// Stop drawing a new shape. Returns whether one was being drawn.
    pub fn cancel_mask_creation(&mut self, cx: &mut Context<Self>) -> bool {
        let cancelled = self
            .tool
            .masks_mut()
            .is_some_and(MaskToolSession::cancel_create);
        if cancelled {
            cx.notify();
        }
        cancelled
    }

    fn change_masks(
        &mut self,
        change: impl FnOnce(&mut MaskToolSession, &mut EditSession) -> bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(document) = self.document.as_mut()
            && let Some(masks) = self.tool.masks_mut()
            && change(masks, &mut document.edits)
        {
            document.notice = None;
            self.queue_preview();
        }
        self.tick(cx);
    }
}
