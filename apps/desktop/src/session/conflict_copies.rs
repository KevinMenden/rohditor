//! The open photo's **Conflict copies**: the other versions of an edit that two devices changed.

use gpui::Context;
use rohditor_engine::catalog::describing::write_keywords_to_xmp;
use rohditor_engine::mask_inference::MaskService;
use rohditor_engine::open_document::OpenDocument;
use rohditor_engine::tools::ActiveTool;

use super::{Session, SidecarSaved};

/// Names the conflict copies that this app makes when versions trade places.
const DEVICE: &str = "desktop";

impl Session {
    /// Show the other version of the open photo's edit in place of this one, or say why not.
    pub fn use_other_version(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let automatic = self.renderer.settings.auto_noise_reduction();
        self.change_versions(
            |document, tool, masks| {
                document.use_other_version(tool, DEVICE, automatic)?;
                // Their answers are meant for the version shown so far.
                document.cancel_ai_mask(masks);
                document.cancel_command();
                Ok(())
            },
            cx,
        )?;
        // The keywords belong to the version.
        let photo = self.document.as_ref().map(OpenDocument::photo_id);
        match photo.filter(|_| self.renderer.settings.write_xmp_sidecars()) {
            Some(photo) => write_keywords_to_xmp(&photo).map_err(|error| error.to_string()),
            None => Ok(()),
        }
    }

    /// Delete the other versions of the open photo's edit, or say why not.
    pub fn keep_this_version(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        self.change_versions(|document, tool, _| document.keep_this_version(tool), cx)
    }

    fn change_versions(
        &mut self,
        change: impl FnOnce(&mut OpenDocument, &mut ActiveTool, &MaskService) -> Result<(), String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(document) = self.document.as_mut() else {
            return Ok(());
        };
        let photo = document.photo_id();
        // A save that is under way, or is tried again later, would end up in the wrong version.
        self.saves.check_idle(&photo)?;
        self.saves.check_saved([&photo].into_iter())?;
        let result = change(document, &mut self.tool, &self.masks);
        // Also after a failure: unsaved edits may be saved now, and a tool's draft applied.
        self.queue_preview();
        let options = self.renderer.settings.render_options();
        // For a version without edits. It does nothing if there is an estimate already.
        if let Some(document) = self.document.as_mut()
            && document.start_default_noise_estimate(&self.renderer.coordinator, options)
        {
            self.queue_preview();
        }
        self.refresh_smart_preview(photo.path());
        cx.emit(SidecarSaved(photo));
        self.tick(cx);
        result
    }
}
