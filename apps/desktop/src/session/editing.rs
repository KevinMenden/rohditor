//! Changes to the open photo's recipe.

use gpui::Context;
use rohditor_core::auto_tone;
use rohditor_edit::{
    CurveChannel, DemosaicMethod, EditRecipe, GradingTint, GradingTones, HighlightMethod,
    Parameter, RecipeSection, RenderingProfileSelection, ToneCurve, WhiteBalancePreset,
};
use rohditor_engine::document::EditSession;
use rohditor_engine::open_document::OpenDocument;
use rohditor_engine::tools::ActiveTool;
use rohditor_image::Orientation;
use rohditor_sidecar::PhotoId;

use super::Session;

/// Whether an edit comes from a drag still in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditPhase {
    Dragging,
    Finished,
}

impl Session {
    pub fn begin_gesture(&mut self) {
        if let Some(document) = self.document.as_mut() {
            document.edits.begin_gesture();
        }
    }

    /// Change a parameter as part of a gesture, or as one step of its own. The white balance is
    /// drafted on the resident GPU frame while dragging and rendered exactly at the end.
    pub fn set_parameter(
        &mut self,
        parameter: Parameter,
        value: f32,
        phase: EditPhase,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.document.as_mut() else {
            return;
        };
        let defaults = document.default_recipe();
        let next = parameter.with_value(document.edits.recipe(), &defaults, value);
        self.edit(next, phase, is_drafted(parameter), cx);
    }

    /// Move a color grading wheel, as [`Self::set_parameter`].
    pub fn set_grading(
        &mut self,
        tones: GradingTones,
        tint: GradingTint,
        phase: EditPhase,
        cx: &mut Context<Self>,
    ) {
        if let Some(document) = self.document.as_ref() {
            let mut next = document.edits.recipe().clone();
            next.color.grading = tones.with(next.color.grading, tint);
            self.edit(next, phase, false, cx);
        }
    }

    /// Replace the tone curve, as [`Self::set_parameter`].
    pub fn set_tone_curve(&mut self, curve: ToneCurve, phase: EditPhase, cx: &mut Context<Self>) {
        if let Some(document) = self.document.as_ref() {
            let mut next = document.edits.recipe().clone();
            next.light.tone_curve = curve;
            self.edit(next, phase, false, cx);
        }
    }

    /// Replace one of the red, green or blue curves, as [`Self::set_parameter`].
    pub fn set_channel_curve(
        &mut self,
        channel: CurveChannel,
        curve: ToneCurve,
        phase: EditPhase,
        cx: &mut Context<Self>,
    ) {
        if let Some(document) = self.document.as_ref() {
            let mut next = document.edits.recipe().clone();
            next.light.channel_curves = next.light.channel_curves.with_curve(channel, curve);
            self.edit(next, phase, false, cx);
        }
    }

    pub(super) fn edit(
        &mut self,
        next: EditRecipe,
        phase: EditPhase,
        draft: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.document.as_mut() else {
            return;
        };
        let changed = match phase {
            EditPhase::Dragging => document.edits.set_during_gesture(next),
            EditPhase::Finished => document.edits.set_discrete(next),
        };
        if !changed {
            return;
        }
        let drafted = draft
            && phase == EditPhase::Dragging
            && self.renderer.run(
                document,
                &mut self.display,
                |runtime, coordinator, preview, request| {
                    runtime.render_white_balance_draft(coordinator, preview, request)
                },
            );
        if !drafted {
            self.queue_preview();
        }
        self.tick(cx);
    }

    /// End a gesture. `parameter` is what it changed, if it was one.
    pub fn finish_gesture(&mut self, parameter: Option<Parameter>, cx: &mut Context<Self>) {
        if let Some(document) = self.document.as_mut() {
            document.edits.finish_gesture();
            if parameter.is_some_and(is_drafted) {
                self.queue_preview();
            }
        }
        self.tick(cx);
    }

    /// Restore the photo's defaults in one section.
    pub fn reset_section(&mut self, section: RecipeSection, cx: &mut Context<Self>) {
        if self
            .document
            .as_mut()
            .is_some_and(|document| document.reset_section(section))
        {
            self.queue_preview();
            self.tick(cx);
        }
    }

    pub fn set_white_balance(&mut self, preset: WhiteBalancePreset, cx: &mut Context<Self>) {
        self.change_recipe(|recipe, defaults| preset.apply(recipe, defaults), cx);
    }

    pub fn set_highlight_method(&mut self, method: HighlightMethod, cx: &mut Context<Self>) {
        self.change_recipe(
            |recipe, _| {
                let mut next = recipe.clone();
                next.raw.highlights.method = method;
                next
            },
            cx,
        );
    }

    /// Develop the photo with `method`, or with the app's default for `None`.
    pub fn set_photo_demosaic(&mut self, method: Option<DemosaicMethod>, cx: &mut Context<Self>) {
        self.change_recipe(
            |recipe, _| {
                let mut next = recipe.clone();
                next.demosaic = method;
                next
            },
            cx,
        );
    }

    /// Switch black and white mode. Both modes keep their amounts.
    pub fn set_black_and_white(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.change_recipe(
            |recipe, _| {
                let mut next = recipe.clone();
                next.color.black_and_white.enabled = enabled;
                next
            },
            cx,
        );
    }

    pub fn toggle_black_and_white(&mut self, cx: &mut Context<Self>) {
        if let Some(document) = self.document.as_ref() {
            let enabled = document.edits.recipe().color.black_and_white.enabled;
            self.set_black_and_white(!enabled, cx);
        }
    }

    pub fn set_rendering(&mut self, rendering: RenderingProfileSelection, cx: &mut Context<Self>) {
        self.change_recipe(
            |recipe, _| {
                let mut next = recipe.clone();
                next.rendering.profile = rendering;
                next
            },
            cx,
        );
    }

    /// One undo step, made from the recipe and its defaults.
    pub(super) fn change_recipe(
        &mut self,
        change: impl FnOnce(&EditRecipe, &EditRecipe) -> EditRecipe,
        cx: &mut Context<Self>,
    ) {
        if let Some(document) = self.document.as_ref() {
            let next = change(document.edits.recipe(), &document.default_recipe());
            self.change_history(|_, edits| edits.set_discrete(next), cx);
        }
    }

    fn change_history(
        &mut self,
        change: impl FnOnce(&mut ActiveTool, &mut EditSession) -> bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(document) = self.document.as_mut()
            && change(&mut self.tool, &mut document.edits)
        {
            self.queue_preview();
        }
        self.tick(cx);
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        // A retouch spot that still waits for its source is the latest change.
        if self
            .document
            .as_mut()
            .is_some_and(OpenDocument::cancel_placed_spot)
        {
            return self.tick(cx);
        }
        self.change_history(ActiveTool::undo, cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.change_history(ActiveTool::redo, cx);
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        let Some(defaults) = self.document.as_ref().map(OpenDocument::default_recipe) else {
            return;
        };
        self.change_history(|tool, edits| tool.reset(edits, defaults), cx);
    }

    /// Auto Tone needs the histogram of exactly the recipe it starts from.
    pub fn auto_tone(&mut self, cx: &mut Context<Self>) {
        let next = self.document.as_ref().and_then(|document| {
            let preview = &document.preview;
            if preview.histogram_revision != Some(document.edits.revision()) {
                return None;
            }
            let recipe = document.edits.recipe();
            // Read already for the preview the histogram is from.
            let (luts, _) = self.renderer.coordinator.luts().load_for(recipe);
            auto_tone(recipe, preview.histogram.as_ref()?, &luts)
        });
        if let Some(next) = next {
            self.change_history(|_, edits| edits.set_discrete(next), cx);
        }
    }

    /// Turn or mirror the photo as shown, the crop following it (see `OpenDocument::reorient`).
    pub fn reorient(&mut self, change: Orientation, cx: &mut Context<Self>) {
        if self
            .document
            .as_mut()
            .is_some_and(|document| document.reorient(change))
        {
            self.queue_preview();
        }
        self.tick(cx);
    }

    /// Auto noise reduction estimates the photo's noise first when needed.
    pub fn auto_noise_reduction(&mut self, cx: &mut Context<Self>) {
        let options = self.renderer.settings.render_options();
        let changed = self.document.as_mut().is_some_and(|document| {
            document.apply_noise_suggestion(&self.renderer.coordinator, options)
        });
        if changed {
            self.queue_preview();
        }
        self.tick(cx);
    }

    /// Apply a recipe change from an external MCP agent as a single labelled undo step.
    pub fn apply_agent_recipe(
        &mut self,
        photo: &PhotoId,
        expected_revision: u64,
        recipe: EditRecipe,
        label: &str,
        cx: &mut Context<Self>,
    ) -> rohditor_mcp::LiveApplyOutcome {
        let Some(document) = self.document.as_mut() else {
            return rohditor_mcp::LiveApplyOutcome::NotOpen;
        };
        if !rohditor_mcp::same_photo(&document.photo_id(), photo) {
            return rohditor_mcp::LiveApplyOutcome::NotOpen;
        }
        if document.read_only {
            // The change would never be saved. The host then tries the sidecar and reports why
            // that is refused.
            return rohditor_mcp::LiveApplyOutcome::NotOpen;
        }
        if document.edits.revision() != expected_revision {
            return rohditor_mcp::LiveApplyOutcome::RevisionConflict;
        }
        let changed = document.edits.set_discrete_labelled(recipe, label);
        let defaults = document.default_recipe();
        let has_edits = document.is_dirty() || document.edits.recipe() != &defaults;
        let edits = Box::new(rohditor_mcp::PhotoEdits {
            id: document.photo_id(),
            saved: has_edits.then(|| document.edits.recipe().clone()),
            defaults,
        });
        if changed {
            self.queue_preview();
            self.tick(cx);
        }
        rohditor_mcp::LiveApplyOutcome::Applied { changed, edits }
    }

    /// Undo the latest agent edit on the active photo, leaving the user's own steps untouched.
    pub fn agent_undo(
        &mut self,
        photo: Option<&PhotoId>,
        cx: &mut Context<Self>,
    ) -> Result<rohditor_mcp::HistoryOutcome, rohditor_mcp::HostError> {
        self.agent_history_step(photo, true, cx)
    }

    /// Redo the latest undone agent edit on the active photo, like [`Self::agent_undo`].
    pub fn agent_redo(
        &mut self,
        photo: Option<&PhotoId>,
        cx: &mut Context<Self>,
    ) -> Result<rohditor_mcp::HistoryOutcome, rohditor_mcp::HostError> {
        self.agent_history_step(photo, false, cx)
    }

    fn agent_history_step(
        &mut self,
        photo: Option<&PhotoId>,
        is_undo: bool,
        cx: &mut Context<Self>,
    ) -> Result<rohditor_mcp::HistoryOutcome, rohditor_mcp::HostError> {
        let Some(document) = self.document.as_ref() else {
            return Err(rohditor_mcp::HostError::Unsupported(
                "no photo is open in the desktop app",
            ));
        };
        if let Some(requested) = photo
            && !rohditor_mcp::same_photo(&document.photo_id(), requested)
        {
            return Err(rohditor_mcp::HostError::Unsupported(
                "undo and redo are only available for the active photo",
            ));
        }
        if self.tool.is_modified() {
            return Err(rohditor_mcp::HostError::Unsupported(
                "finish or cancel the tool modification in Rohditor first",
            ));
        }
        let label = if is_undo {
            document.edits.undo_label().map(str::to_owned)
        } else {
            document.edits.redo_label().map(str::to_owned)
        };
        if !rohditor_mcp::is_agent_step(label.as_deref()) {
            return Ok(rohditor_mcp::HistoryOutcome {
                path: rohditor_mcp::photo_path(&document.photo_id())
                    .display()
                    .to_string(),
                changed: false,
                label: None,
                can_undo: document.edits.can_undo() || self.tool.is_modified(),
                can_redo: document.edits.can_redo() && !self.tool.is_modified(),
            });
        }
        let previous_revision = document.edits.revision();
        if is_undo {
            self.undo(cx);
        } else {
            self.redo(cx);
        }
        let document = self
            .document
            .as_ref()
            .ok_or(rohditor_mcp::HostError::Unsupported(
                "no photo is open in the desktop app",
            ))?;
        let recipe_step_moved = document.edits.revision() != previous_revision;
        Ok(rohditor_mcp::HistoryOutcome {
            path: rohditor_mcp::photo_path(&document.photo_id())
                .display()
                .to_string(),
            changed: recipe_step_moved,
            label: recipe_step_moved.then_some(label).flatten(),
            can_undo: document.edits.can_undo() || self.tool.is_modified(),
            can_redo: document.edits.can_redo() && !self.tool.is_modified(),
        })
    }
}

/// Whether the parameter has a fast draft while it is dragged.
fn is_drafted(parameter: Parameter) -> bool {
    parameter.section() == RecipeSection::WhiteBalance
}
