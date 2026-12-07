//! AI masks (subject, sky) of the open photo: the session routes what the engine reports.
//!
//! The engine's `OpenDocument` owns the request's state machine; this only starts and stops it
//! and hands it the answers of the render worker and of the mask service. The panel shows
//! [`Session::ai_mask_status`].

use std::sync::Arc;

use gpui::Context;
use rohditor_core::MaskProxy;
use rohditor_edit::AiMaskKind;
use rohditor_engine::document::PreviewTicket;
use rohditor_engine::open_document::{AiMaskStatus, AiMaskTarget};

use super::Session;

impl Session {
    /// What to show about the AI mask in progress or just failed, if anything.
    pub fn ai_mask_status(&self) -> Option<AiMaskStatus> {
        self.document.as_ref()?.ai_mask_status()
    }

    /// Start a new mask layer of `kind`, replacing a request in progress. The layer appears
    /// when the model is done; nothing changes in the recipe before.
    pub fn request_ai_mask(&mut self, kind: AiMaskKind, cx: &mut Context<Self>) {
        if let Some(document) = self.document.as_mut() {
            let options = self.renderer.preview_options();
            document.request_ai_mask(
                &self.renderer.coordinator,
                kind,
                AiMaskTarget::NewLayer,
                options,
            );
        }
        self.tick(cx);
    }

    /// Stop the request in progress. The model only stops between its passes.
    pub fn cancel_ai_mask(&mut self, cx: &mut Context<Self>) {
        if let Some(document) = self.document.as_mut() {
            document.cancel_ai_mask(&self.masks);
        }
        cx.notify();
    }

    /// Close the message about a failed request or an empty result.
    pub fn dismiss_ai_mask_status(&mut self, cx: &mut Context<Self>) {
        if let Some(document) = self.document.as_mut() {
            document.dismiss_ai_mask_status();
        }
        cx.notify();
    }

    /// The render worker made the image the model looks at.
    pub(super) fn ai_mask_proxy_ready(&mut self, ticket: PreviewTicket, proxy: Arc<MaskProxy>) {
        if let Some(document) = self.document.as_mut()
            && document.id == ticket.document_id
        {
            document.ai_mask_proxy_ready(ticket, proxy, &self.masks);
        }
    }

    pub(super) fn ai_mask_proxy_failed(&mut self, ticket: PreviewTicket, message: String) {
        if let Some(document) = self.document.as_mut()
            && document.id == ticket.document_id
        {
            document.ai_mask_proxy_failed(ticket, message);
        }
    }

    /// Hand what the mask service reported to the document, which ignores what it does not
    /// wait for. A finished mask changes the recipe, so a preview is queued.
    pub(super) fn process_mask_events(&mut self) {
        let events: Vec<_> = self.masks.try_events().collect();
        let Some(document) = self.document.as_mut() else {
            return;
        };
        let mut changed = false;
        for event in events {
            changed |= document.ai_mask_event(event, self.tool.masks_mut());
        }
        if changed {
            self.queue_preview();
        }
    }
}
