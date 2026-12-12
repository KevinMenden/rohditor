//! Right dock of the Crop tool.

use gpui::{
    App, Context, Entity, IntoElement, Render, Role, SharedString, Window, div, prelude::*,
};
use rohditor_edit::{KEYSTONE_RANGE, Keystone, STRAIGHTEN_RANGE};
use rohditor_engine::tools::{CropAspect, CropToolSession, LineTool};

use crate::actions::{
    ApplyTool, CancelTool, FlipCrop, FlipHorizontal, FlipVertical, KeystoneGuides, LockCrop,
    ResetCrop, RotateLeft, RotateRight, SetCropAspect, StraightenLine,
};
use crate::assets::Icon;
use crate::panels::controls::{
    ControlPanel, Controls, RowState, Slider, SliderRows as _, drag_tracker,
};
use crate::session::{EditPhase, Session};
use crate::theme::{TAB_HEIGHT, theme};
use crate::ui::button::{command_button, link};
use crate::ui::dropdown::dropdown;
use crate::ui::menu::MenuEntry;
use crate::ui::overlays::Overlays;
use crate::ui::slider::Format;
use crate::ui::test_id::TestId as _;
use crate::ui::toggle::toggle;

/// What in the panel is a slider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    Straighten,
    /// The keystone amounts.
    Vertical,
    Horizontal,
}

/// What the panel shows. Compared on every session change, so that the panel only redraws for
/// its own content.
#[derive(Clone, Copy, Default, PartialEq)]
struct Model {
    /// The size of the cropped photo.
    size: Option<(usize, usize)>,
    aspect: CropAspect,
    locked: bool,
    /// The ratio is flipped.
    flipped: bool,
    /// The photo is shown without its crop.
    ready: bool,
    straighten_degrees: f32,
    keystone: (f32, f32),
    /// What a drag draws instead of moving the crop.
    line_tool: Option<LineTool>,
}

impl Model {
    fn of(session: &Session) -> Self {
        let crop = session.tool().crop();
        Self {
            size: crop.map(CropToolSession::output_dimensions),
            aspect: crop.map(CropToolSession::aspect).unwrap_or_default(),
            locked: crop.is_some_and(CropToolSession::locked),
            flipped: crop.is_some_and(CropToolSession::portrait),
            ready: session.crop_draft().is_some(),
            straighten_degrees: crop.map_or(0.0, |crop| crop.straighten_degrees() as f32),
            keystone: crop.map_or((0.0, 0.0), |crop| {
                let keystone = crop.keystone();
                (keystone.vertical as f32, keystone.horizontal as f32)
            }),
            line_tool: crop.and_then(CropToolSession::line_tool),
        }
    }

    fn aspect_label(self) -> SharedString {
        match self.aspect {
            CropAspect::Free if self.locked => "Custom".into(),
            aspect => match aspect.label().split_once(':') {
                Some((width, height)) if self.flipped => format!("{height}:{width}").into(),
                _ => aspect.label().into(),
            },
        }
    }
}

pub struct CropPanel {
    model: Model,
    session: Entity<Session>,
    overlays: Entity<Overlays>,
    controls: Controls<Control>,
}

impl CropPanel {
    pub fn new(
        session: Entity<Session>,
        overlays: Entity<Overlays>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&session, |panel, session, cx| {
            let model = Model::of(session.read(cx));
            if panel.model != model {
                panel.model = model;
                cx.notify();
            }
        })
        .detach();
        Self {
            model: Model::of(session.read(cx)),
            session,
            overlays,
            controls: Controls::new(
                [Control::Straighten, Control::Vertical, Control::Horizontal],
                cx,
            ),
        }
    }

    /// The straighten angle, and the line tool that sets it from something level or plumb.
    fn straighten(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let value = self.model.straighten_degrees;
        let state = RowState {
            value,
            origin: STRAIGHTEN_RANGE.neutral,
            edited: value != STRAIGHTEN_RANGE.neutral,
            effective: self.model.ready,
        };
        let slider = self
            .slider(Control::Straighten)
            .expect("straighten is a slider");
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.slider_row(Control::Straighten, "straighten", slider, state, cx))
            .child(toggle(
                "straighten-line",
                "Draw a level line",
                self.model.line_tool == Some(LineTool::Straighten),
                |window, cx| window.dispatch_action(Box::new(StraightenLine), cx),
            ))
    }

    /// The keystone amounts, and the guided tool that sets them from two lines that should be
    /// parallel.
    fn keystone(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (vertical, horizontal) = self.model.keystone;
        let row = |control: Control, id: &'static str, value: f32, cx: &mut Context<Self>| {
            let state = RowState {
                value,
                origin: KEYSTONE_RANGE.neutral,
                edited: value != KEYSTONE_RANGE.neutral,
                effective: self.model.ready,
            };
            let slider = self.slider(control).expect("keystone is a slider");
            self.slider_row(control, id, slider, state, cx)
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row(Control::Vertical, "keystone-vertical", vertical, cx))
            .child(row(
                Control::Horizontal,
                "keystone-horizontal",
                horizontal,
                cx,
            ))
            .child(toggle(
                "keystone-guides",
                "Draw two guides",
                self.model.line_tool == Some(LineTool::Guides),
                |window, cx| window.dispatch_action(Box::new(KeystoneGuides), cx),
            ))
    }

    fn aspect(&self) -> impl IntoElement + use<> {
        let model = self.model;
        let overlays = self.overlays.clone();
        dropdown(
            "crop-aspect",
            "Aspect ratio",
            model.aspect_label(),
            overlays,
            move |_, _| {
                let entries = CropAspect::ALL.into_iter().map(|aspect| {
                    let current = model.aspect == aspect;
                    MenuEntry::new(aspect.label(), move |window, cx| {
                        window.dispatch_action(Box::new(SetCropAspect(aspect)), cx);
                    })
                    .checked(current && (aspect != CropAspect::Free || !model.locked))
                });
                entries.collect()
            },
        )
    }

    fn crop_controls(&self) -> impl IntoElement + use<> {
        let theme = theme();
        let locked = self.model.locked;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_color(theme.muted).child("Aspect"))
                    .child(self.aspect()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(toggle("crop-lock", "Lock ratio", locked, |window, cx| {
                        window.dispatch_action(Box::new(LockCrop), cx);
                    }))
                    .child(link("crop-flip", "Flip", FlipCrop, locked)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_color(theme.muted).child("Orientation"))
                    .child(Self::orientation()),
            )
    }

    /// Turn and mirror the photo. These change the recipe at once, not the draft.
    fn orientation() -> impl IntoElement {
        div()
            .flex()
            .gap_1()
            .child(command_button(
                "rotate-left",
                Icon::RotateLeft,
                RotateLeft,
                true,
            ))
            .child(command_button(
                "rotate-right",
                Icon::RotateRight,
                RotateRight,
                true,
            ))
            .child(command_button(
                "flip-horizontal",
                Icon::FlipHorizontal,
                FlipHorizontal,
                true,
            ))
            .child(command_button(
                "flip-vertical",
                Icon::FlipVertical,
                FlipVertical,
                true,
            ))
    }
}

impl ControlPanel for CropPanel {
    type Control = Control;

    fn session(&self) -> &Entity<Session> {
        &self.session
    }

    fn overlays(&self) -> &Entity<Overlays> {
        &self.overlays
    }

    fn controls(&self) -> &Controls<Control> {
        &self.controls
    }

    fn controls_mut(&mut self) -> &mut Controls<Control> {
        &mut self.controls
    }

    fn slider(&self, control: Control) -> Option<Slider> {
        match control {
            Control::Straighten => Some(Slider {
                label: "Straighten".into(),
                format: Format::Angle,
                range: STRAIGHTEN_RANGE,
                ramp: None,
            }),
            Control::Vertical => Some(Slider {
                label: "Vertical".into(),
                format: Format::Percent,
                range: KEYSTONE_RANGE,
                ramp: None,
            }),
            Control::Horizontal => Some(Slider {
                label: "Horizontal".into(),
                format: Format::Percent,
                range: KEYSTONE_RANGE,
                ramp: None,
            }),
        }
    }

    fn value(&self, control: Control, cx: &App) -> Option<f32> {
        match control {
            Control::Straighten => {
                let crop = self.session.read(cx).crop_draft()?;
                Some(crop.straighten_degrees() as f32)
            }
            Control::Vertical => {
                let crop = self.session.read(cx).crop_draft()?;
                Some(crop.keystone().vertical as f32)
            }
            Control::Horizontal => {
                let crop = self.session.read(cx).crop_draft()?;
                Some(crop.keystone().horizontal as f32)
            }
        }
    }

    fn default_value(&self, control: Control, _: &App) -> Option<f32> {
        match control {
            Control::Straighten => Some(STRAIGHTEN_RANGE.neutral),
            Control::Vertical | Control::Horizontal => Some(KEYSTONE_RANGE.neutral),
        }
    }

    fn set_value(
        &mut self,
        control: Control,
        value: f32,
        phase: EditPhase,
        cx: &mut Context<Self>,
    ) {
        match control {
            Control::Straighten => self.session.update(cx, |session, cx| {
                session.straighten(f64::from(value), phase, cx);
            }),
            Control::Vertical | Control::Horizontal => self.session.update(cx, |session, cx| {
                let Some(current) = session.current_keystone() else {
                    return;
                };
                let value = f64::from(value);
                let keystone = if control == Control::Vertical {
                    Keystone {
                        vertical: value,
                        ..current
                    }
                } else {
                    Keystone {
                        horizontal: value,
                        ..current
                    }
                };
                session.correct_keystone(keystone, phase, cx);
            }),
        }
    }
}

impl Render for CropPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let size = self
            .model
            .size
            .map(|(width, height)| format!("{width} × {height} px"));
        div()
            .id("crop-panel")
            .role(Role::Group)
            .aria_label("Crop")
            .test_id("crop-panel")
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.panel)
            .border_l_1()
            .border_color(theme.border)
            .child(drag_tracker(cx.entity()))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .h(TAB_HEIGHT)
                    .px_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child("Crop")
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(link("crop-reset", "Reset", ResetCrop, true))
                            .child(link("cancel-tool", "Cancel", CancelTool, true))
                            .child(link("apply-tool", "Apply", ApplyTool, true)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_3()
                    .child(self.straighten(cx))
                    .child(self.keystone(cx))
                    .child(self.crop_controls())
                    .child(div().text_color(theme.muted).children(size).when(
                        !self.model.ready,
                        |body| {
                            body.child(div().text_color(theme.faint).child("Preparing the photo…"))
                        },
                    )),
            )
    }
}
