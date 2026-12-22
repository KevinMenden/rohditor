//! The commands of the Retouch tool, and of the brush it shares with the Masks tool.

use gpui::{Context, Div, Stateful, prelude::*};
use rohditor_engine::tools::{Bracket, BrushKeySteps, MaskAction, ToolKind};

use super::Workspace;
use crate::actions::{DeleteSpot, GrowBrush, HardenBrush, RetouchTool, ShrinkBrush, SoftenBrush};
use crate::session::Session;

impl Workspace {
    pub(super) fn with_retouch_actions(
        &self,
        root: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        root.on_action(cx.listener(|this, _: &RetouchTool, _, cx| {
            this.toggle_tool(ToolKind::Retouch, cx);
        }))
        .on_action(cx.listener(|this, _: &DeleteSpot, _, cx| {
            this.session.update(cx, Session::delete_spot);
        }))
        .on_action(cx.listener(|this, _: &GrowBrush, _, cx| {
            this.step_brush(Bracket::Close, false, cx);
        }))
        .on_action(cx.listener(|this, _: &ShrinkBrush, _, cx| {
            this.step_brush(Bracket::Open, false, cx);
        }))
        .on_action(cx.listener(|this, _: &SoftenBrush, _, cx| {
            this.step_brush(Bracket::Close, true, cx);
        }))
        .on_action(cx.listener(|this, _: &HardenBrush, _, cx| {
            this.step_brush(Bracket::Open, true, cx);
        }))
    }

    fn step_brush(&mut self, bracket: Bracket, shifted: bool, cx: &mut Context<Self>) {
        let mut steps = BrushKeySteps::default();
        steps.press(bracket, shifted);
        if self.session.read(cx).retouch().is_some() {
            self.session
                .update(cx, |session, cx| session.step_retouch_brush(steps, cx));
        } else {
            self.act_on_masks(MaskAction::BrushKeys(steps), cx);
        }
    }
}
