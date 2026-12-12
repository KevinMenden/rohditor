//! Right dock of the Masks tool: the list of the masks, and the sliders of the selected one. Its
//! shapes are changed on the photo.

mod ai;
mod brush;
mod control;
mod list;
mod model;
mod new;
mod range;
mod rename;
mod sliders;

use gpui::{Context, Entity, IntoElement, Render, Role, Window, div, prelude::*, px};
use rohditor_edit::{AiMaskKind, MAX_MASK_COMPONENTS};
use rohditor_engine::open_document::{AiMaskFailure, ObjectSelectionStatus};
use rohditor_engine::tools::{
    BrushSlider, LayerEdit, LocalSection, LocalSlider, MaskAction, MaskEditMode, RangeSlider,
};

use super::controls::{Controls, FocusControls as _, Gestures as _, drag_tracker};
use crate::actions::{CancelTool, SelectObject};
use crate::session::Session;
use crate::theme::{SMALL_FONT_SIZE, TAB_HEIGHT, theme};
use crate::ui::button::link;
use crate::ui::overlays::Overlays;
use crate::ui::test_id::TestId as _;
use crate::ui::toggle::toggle;
use control::Control;
use model::Model;
use rename::Rename;

pub use new::Shape;

pub struct MasksPanel {
    session: Entity<Session>,
    overlays: Entity<Overlays>,
    model: Model,
    controls: Controls<Control>,
    rename: Option<Rename>,
}

impl MasksPanel {
    pub fn new(
        session: Entity<Session>,
        overlays: Entity<Overlays>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&session, |panel, session, cx| {
            let model = Model::of(session.read(cx));
            if panel.model != model {
                panel.follow(model, cx);
            }
        })
        .detach();
        let sections = LocalSection::ALL.map(Control::Section);
        let sliders = LocalSlider::ALL.map(Control::Slider);
        let components = (0..MAX_MASK_COMPONENTS).map(Control::Component);
        let brush = BrushSlider::ALL.map(Control::Brush);
        let ranges = RangeSlider::ALL.map(Control::Range);
        let focusable = sections
            .into_iter()
            .chain(sliders)
            .chain(components)
            .chain(brush)
            .chain(ranges);
        let mut controls = Controls::new(focusable, cx);
        controls
            .collapsed
            .insert(Control::Section(LocalSection::Detail));
        Self {
            session,
            overlays,
            model: Model::default(),
            controls,
            rename: None,
        }
    }

    fn follow(&mut self, model: Model, cx: &mut Context<Self>) {
        if self.model.selection() != model.selection() {
            // What was being changed belongs to what was selected.
            self.abandon_gestures(cx);
        }
        let listed = model.masks.iter().map(|mask| mask.id);
        self.controls.focus.add(listed.map(Control::Mask), cx);
        if let Some(rename) = &self.rename
            && !model.masks.iter().any(|mask| mask.id == rename.mask)
        {
            self.rename = None;
        }
        self.model = model;
        cx.notify();
    }

    /// Carry out a request, after what was being typed.
    pub fn act(&mut self, action: MaskAction, cx: &mut Context<Self>) {
        self.finish_nudge(cx);
        self.commit_typing(cx);
        self.commit_rename(cx);
        self.session
            .update(cx, |session, cx| session.edit_masks(action, cx));
    }

    /// Ask for a mask of what a model finds on the photo, after what was being typed.
    pub fn request_ai_mask(&mut self, kind: AiMaskKind, cx: &mut Context<Self>) {
        self.finish_nudge(cx);
        self.commit_typing(cx);
        self.commit_rename(cx);
        self.session
            .update(cx, |session, cx| session.request_ai_mask(kind, cx));
    }

    /// As [`Self::act`], for a request that depends on the selected mask.
    pub fn act_on_selected(
        &mut self,
        action: impl FnOnce(u32) -> MaskAction,
        cx: &mut Context<Self>,
    ) {
        if let Some(mask) = self.model.selected_mask() {
            self.act(action(mask), cx);
        }
    }

    /// Enable or disable the selected mask.
    pub fn toggle_selected(&mut self, cx: &mut Context<Self>) {
        let selected = self
            .model
            .selected_mask()
            .and_then(|id| self.model.mask(id));
        if let Some(mask) = selected {
            let edit = LayerEdit::Enabled(!mask.enabled);
            self.act(MaskAction::Edit(mask.id, edit), cx);
        }
    }

    fn header(&self) -> impl IntoElement + use<> {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(TAB_HEIGHT)
            .px_3()
            .border_b_1()
            .border_color(theme().border)
            .child("Masks")
            .child(self.new_mask_buttons())
    }

    /// What the pointer does on the photo, while it makes a shape or selects an object.
    fn creation(&self) -> Option<impl IntoElement + use<>> {
        let object = self.model.object.as_ref();
        let (hint, end) = match self.model.mode {
            MaskEditMode::CreateLinear => ("Drag on the photo from full to no effect.", "Cancel"),
            MaskEditMode::CreateRadial => ("Drag on the photo from the center outwards.", "Cancel"),
            MaskEditMode::Paint { .. } => ("Paint on the photo.", "Done"),
            MaskEditMode::PickColor => (
                "Click a color on the photo. Shift adds it, Alt removes the nearest.",
                "Done",
            ),
            MaskEditMode::PickObject => {
                return Some(self.creation_row(ai::object_hint(object), "Done"));
            }
            MaskEditMode::Select => return None,
        };
        Some(self.creation_row(hint.to_owned(), end))
    }

    /// The row of [`Self::creation`]: what to do, and how to stop. While an object is selected,
    /// a failure is shown as a warning and "Try again" when that can help.
    fn creation_row(&self, hint: String, end: &'static str) -> impl IntoElement + use<> {
        let object = self.model.object.as_ref();
        let failed = matches!(object, Some(ObjectSelectionStatus::Failed(_)));
        // A missing model can be installed meanwhile; a full recipe stays full.
        let retry = matches!(
            object,
            Some(ObjectSelectionStatus::Failed(
                AiMaskFailure::ModelMissing { .. } | AiMaskFailure::Other(_)
            ))
        )
        .then(|| link("object-retry", "Try again", SelectObject, true));
        let theme = theme();
        div()
            .test_id("mask-creation")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_1()
            .bg(theme.element)
            .text_size(SMALL_FONT_SIZE)
            .text_color(if failed { theme.warning } else { theme.accent })
            .child(div().min_w_0().child(hint))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .children(retry)
                    .child(link("cancel-mask", end, CancelTool, true)),
            )
    }

    fn body(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = theme();
        let note = |text: String| {
            div()
                .px_1()
                .py_1()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.faint)
                .child(text)
        };
        let masks = self.mask_list(cx);
        let empty = masks.is_empty().then(|| {
            note(if self.model.ready {
                "No masks yet. A mask limits adjustments to a part of the photo.".to_owned()
            } else {
                "Open a photo to mask it.".to_owned()
            })
        });
        let limit = self
            .model
            .limit
            .map(|limit| note(limit.to_string()).text_color(theme.warning));
        let brush = self.model.brush.map(|brush| self.brush(brush, cx));
        let range = self.model.range().and_then(|shape| self.range(shape, cx));
        let overlay = (!self.model.masks.is_empty()).then(|| self.overlay_toggle(cx));
        let sliders = self
            .model
            .selected
            .as_ref()
            .map(|selected| self.sliders(selected, cx));
        div()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .p_2()
            .children(empty)
            .children(masks)
            .children(limit)
            .children(overlay)
            .children(brush)
            .children(range)
            .children(sliders)
    }

    fn overlay_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let panel = cx.entity();
        // Painting is never blind.
        let fixed = matches!(self.model.mode, MaskEditMode::Paint { .. });
        toggle(
            "mask-overlay",
            "Show the mask (O)",
            self.model.overlay,
            move |_, cx| {
                if !fixed {
                    panel.update(cx, |panel, cx| panel.act(MaskAction::ToggleOverlay, cx));
                }
            },
        )
        .when(fixed, |toggle| toggle.opacity(0.5))
    }
}

impl Render for MasksPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.controls.focus.forget_lost(window);
        let theme = theme();
        let body = self.body(cx);
        div()
            .id("masks-panel")
            .role(Role::Group)
            .aria_label("Masks")
            .test_id("masks-panel")
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.panel)
            .border_l_1()
            .border_color(theme.border)
            .child(drag_tracker(cx.entity()))
            .child(self.header())
            .children(self.creation())
            .children(self.ai_status())
            .child(
                self.control_list("mask-controls", "Masks and their adjustments", cx)
                    .child(body),
            )
    }
}
