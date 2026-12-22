//! The active tool: changing it, and applying or discarding what it drafted.

use gpui::Context;
use rohditor_core::OutputGeometry;
use rohditor_edit::Keystone;
use rohditor_engine::open_document::OpenDocument;
use rohditor_engine::tools::{ActiveTool, CropToolSession, LineTool, ToolKind};

use super::{EditPhase, Session};

impl Session {
    pub fn tool(&self) -> &ActiveTool {
        &self.tool
    }

    /// Change tools, applying what the current one drafted.
    pub fn select_tool(&mut self, target: ToolKind, cx: &mut Context<Self>) {
        let policy = self.renderer.settings.render_options().raw_crop_policy;
        self.change_tool(
            |tool, document| tool.switch_to(target, document, policy),
            cx,
        );
    }

    /// Return to Edit, applying what the tool drafted.
    pub fn apply_tool(&mut self, cx: &mut Context<Self>) {
        self.change_tool(|tool, document| tool.apply(document), cx);
    }

    /// Return to Edit, discarding what the tool drafted.
    pub fn cancel_tool(&mut self, cx: &mut Context<Self>) {
        self.change_tool(|tool, document| tool.cancel(document), cx);
    }

    /// How the photo is shown to the tools that work on it, Masks and Retouch; `None` in the
    /// others, and while it is not shown that way.
    pub fn tool_geometry(&self) -> Option<OutputGeometry> {
        let document = self.document.as_ref()?;
        // Coming from the Crop tool, the photo is shown without its crop for a moment.
        if !matches!(self.tool.kind(), ToolKind::Masks | ToolKind::Retouch)
            || document.preview.full_frame_shown()
        {
            return None;
        }
        let policy = self.renderer.settings.render_options().raw_crop_policy;
        let info = &document.frame.as_ref()?.info;
        OutputGeometry::of_photo(info, policy, &document.edits.recipe().geometry).ok()
    }

    /// Whether the active tool drafts something to apply or cancel.
    pub fn drafting(&self) -> bool {
        self.tool.kind() == ToolKind::Crop
    }

    /// The crop being drafted, once the photo is shown without its crop.
    pub fn crop_draft(&self) -> Option<&CropToolSession> {
        let document = self.document.as_ref()?;
        self.tool
            .crop()
            .filter(|_| document.preview.full_frame_shown())
    }

    /// Change the crop being drafted, if the Crop tool is active.
    pub fn edit_crop(&mut self, change: impl FnOnce(&mut CropToolSession), cx: &mut Context<Self>) {
        if let Some(crop) = self.tool.crop_mut() {
            change(crop);
            cx.notify();
        }
    }

    /// Straighten the photo by `degrees`, as a step of a drag or as one of its own. The crop
    /// shrinks to stay inside the photo.
    pub fn straighten(&mut self, degrees: f64, phase: EditPhase, cx: &mut Context<Self>) {
        let Some(keystone) = self.current_keystone() else {
            return;
        };
        self.transform(keystone, degrees, phase, cx);
    }

    /// Correct the perspective by `keystone`, keeping the straighten angle, as `straighten`.
    pub fn correct_keystone(
        &mut self,
        keystone: Keystone,
        phase: EditPhase,
        cx: &mut Context<Self>,
    ) {
        let Some(degrees) = self
            .document
            .as_ref()
            .map(|document| document.edits.recipe().geometry.straighten_degrees)
        else {
            return;
        };
        self.transform(keystone, degrees, phase, cx);
    }

    /// The keystone correction of the open photo.
    pub fn current_keystone(&self) -> Option<Keystone> {
        let document = self.document.as_ref()?;
        Some(document.edits.recipe().geometry.keystone)
    }

    /// Correct the perspective and straighten the photo, as a step of a drag or as one change
    /// of its own. The crop shrinks to stay inside the photo.
    fn transform(
        &mut self,
        keystone: Keystone,
        degrees: f64,
        phase: EditPhase,
        cx: &mut Context<Self>,
    ) {
        let policy = self.renderer.settings.render_options().raw_crop_policy;
        let dragging = phase == EditPhase::Dragging;
        if self
            .document
            .as_mut()
            .is_some_and(|document| document.transform(keystone, degrees, policy, dragging))
        {
            self.queue_preview();
        }
        self.tick(cx);
    }

    /// Choose the line tool `tool`, or go back to moving the crop if it is chosen already.
    pub fn toggle_line_tool(&mut self, tool: LineTool, cx: &mut Context<Self>) {
        self.edit_crop(
            |crop| {
                let next = (crop.line_tool() != Some(tool)).then_some(tool);
                crop.set_line_tool(next);
            },
            cx,
        );
    }

    /// Whether the straighten angle is being dragged, while the photo is shown for cropping.
    pub fn straightening(&self) -> bool {
        self.crop_draft().is_some()
            && self
                .document
                .as_ref()
                .is_some_and(|document| document.edits.gesture_active())
    }

    /// End the line being drawn: straighten the photo along it, or correct its perspective
    /// along two guides once the second is drawn.
    pub fn finish_line(&mut self, cx: &mut Context<Self>) {
        match self.tool.crop_mut().and_then(CropToolSession::finish_line) {
            Some((keystone, degrees)) => self.transform(keystone, degrees, EditPhase::Finished, cx),
            None => cx.notify(),
        }
    }

    fn change_tool(
        &mut self,
        change: impl FnOnce(&mut ActiveTool, &mut OpenDocument) -> bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(document) = self.document.as_mut()
            && change(&mut self.tool, document)
        {
            self.queue_preview();
        }
        self.tick(cx);
    }
}
