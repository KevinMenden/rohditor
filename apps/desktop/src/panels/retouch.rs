//! Right dock of the Retouch tool: how the selected spot, or else the next one, looks. Spots are
//! placed and moved on the photo.

use gpui::{App, Context, Entity, IntoElement, Render, Role, Window, div, prelude::*, px};
use rohditor_edit::RetouchMode;
use rohditor_engine::tools::{RetouchSettings, RetouchSlider};

use super::controls::{
    ControlPanel, Controls, FocusControls as _, Gestures as _, RowState, Slider, SliderRows as _,
    drag_tracker,
};
use crate::actions::DeleteSpot;
use crate::session::{EditPhase, Session};
use crate::theme::{SMALL_FONT_SIZE, TAB_HEIGHT, theme};
use crate::ui::button::link;
use crate::ui::choice::choice;
use crate::ui::overlays::Overlays;
use crate::ui::slider::Format;
use crate::ui::test_id::TestId as _;

/// What the panel shows. Compared on every session change, so that the panel only redraws for
/// its own content.
#[derive(Clone, Copy, Default, PartialEq)]
struct Model {
    /// A photo is open and can be retouched.
    ready: bool,
    settings: RetouchSettings,
    /// How many spots the photo has.
    spots: usize,
    selected: Option<usize>,
}

impl Model {
    fn of(session: &Session) -> Self {
        let document = session.document().filter(|open| open.frame.is_some());
        let (Some(retouch), Some(document)) = (session.retouch(), document) else {
            return Self::default();
        };
        Self {
            ready: true,
            settings: retouch.settings(),
            spots: document.edits.recipe().retouch.spots.len(),
            selected: retouch.selected(),
        }
    }

    fn summary(self) -> String {
        match (self.selected, self.spots) {
            (Some(index), count) => format!("Spot {} of {count}", index + 1),
            (None, 0) => "No spots yet".to_owned(),
            (None, 1) => "1 spot".to_owned(),
            (None, count) => format!("{count} spots"),
        }
    }
}

pub struct RetouchPanel {
    session: Entity<Session>,
    overlays: Entity<Overlays>,
    model: Model,
    controls: Controls<RetouchSlider>,
}

impl RetouchPanel {
    pub fn new(
        session: Entity<Session>,
        overlays: Entity<Overlays>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&session, |panel, session, cx| {
            let model = Model::of(session.read(cx));
            if panel.model != model {
                if panel.model.selected != model.selected {
                    // What was being changed belongs to what was selected.
                    panel.abandon_gestures(cx);
                }
                panel.model = model;
                cx.notify();
            }
        })
        .detach();
        Self {
            session,
            overlays,
            model: Model::default(),
            controls: Controls::new(RetouchSlider::ALL, cx),
        }
    }

    fn set(&self, settings: RetouchSettings, phase: EditPhase, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            session.set_retouch(settings, phase, cx);
        });
    }

    fn mode(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let panel = cx.entity();
        choice(
            "retouch-mode",
            "Mode",
            &RetouchMode::ALL.map(|mode| (mode, mode.label())),
            self.model.settings.mode,
            move |mode, _, cx| {
                panel.update(cx, |panel, cx| {
                    panel.finish_nudge(cx);
                    panel.commit_typing(cx);
                    let settings = RetouchSettings {
                        mode,
                        ..panel.model.settings
                    };
                    panel.set(settings, EditPhase::Finished, cx);
                });
            },
        )
    }

    fn sliders(&self, cx: &mut Context<Self>) -> Vec<impl IntoElement + use<>> {
        let rows = RetouchSlider::ALL.into_iter().map(|slider| {
            let range = slider.range();
            let value = slider.get(self.model.settings);
            let state = RowState {
                value,
                origin: range.minimum,
                edited: value != range.neutral,
                effective: self.model.ready,
            };
            let id = format!("retouch-{slider:?}");
            self.slider_row(slider, &id, listed(slider), state, cx)
        });
        rows.collect()
    }

    /// The spots of the photo, and what can be done with the selected one.
    fn summary(&self) -> impl IntoElement + use<> {
        let delete = self
            .model
            .selected
            .map(|_| link("delete-spot", "Delete", DeleteSpot, true));
        div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(24.0))
            .px_1()
            .text_color(theme().muted)
            .child(self.model.summary())
            .children(delete)
    }

    fn hint(&self) -> &'static str {
        if !self.model.ready {
            "Open a photo to retouch it."
        } else if self.model.selected.is_some() {
            "Drag the spot or its source to move it. Click elsewhere for a new spot."
        } else {
            "Click a blemish on the photo, or paint over it. [ and ] change the size."
        }
    }
}

fn listed(slider: RetouchSlider) -> Slider {
    Slider {
        label: slider.label().into(),
        format: match slider {
            RetouchSlider::Size => Format::Size,
            RetouchSlider::Feather | RetouchSlider::Opacity => Format::Amount,
        },
        range: slider.range(),
        ramp: None,
    }
}

impl ControlPanel for RetouchPanel {
    type Control = RetouchSlider;

    fn session(&self) -> &Entity<Session> {
        &self.session
    }

    fn overlays(&self) -> &Entity<Overlays> {
        &self.overlays
    }

    fn controls(&self) -> &Controls<RetouchSlider> {
        &self.controls
    }

    fn controls_mut(&mut self) -> &mut Controls<RetouchSlider> {
        &mut self.controls
    }

    fn slider(&self, control: RetouchSlider) -> Option<Slider> {
        Some(listed(control))
    }

    fn value(&self, control: RetouchSlider, cx: &App) -> Option<f32> {
        let retouch = self.session.read(cx).retouch()?;
        Some(control.get(retouch.settings()))
    }

    fn default_value(&self, control: RetouchSlider, _: &App) -> Option<f32> {
        Some(control.range().neutral)
    }

    fn set_value(
        &mut self,
        control: RetouchSlider,
        value: f32,
        phase: EditPhase,
        cx: &mut Context<Self>,
    ) {
        let settings = self.session.read(cx).retouch().map(|one| one.settings());
        if let Some(settings) = settings {
            self.set(control.with(settings, value), phase, cx);
        }
    }
}

impl Render for RetouchPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.controls.focus.forget_lost(window);
        let theme = theme();
        let body = div()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .p_2()
            .child(self.summary())
            .child(self.mode(cx))
            .children(self.sliders(cx))
            .child(
                div()
                    .px_1()
                    .pt_1()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.faint)
                    .child(self.hint()),
            );
        div()
            .id("retouch-panel")
            .role(Role::Group)
            .aria_label("Retouch")
            .test_id("retouch-panel")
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
                    .h(TAB_HEIGHT)
                    .px_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child("Retouch"),
            )
            .child(
                self.control_list("retouch-controls", "Retouch spot", cx)
                    .child(body),
            )
    }
}
