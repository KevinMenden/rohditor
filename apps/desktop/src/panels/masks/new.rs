//! Starting new masks and adding shapes to the selected one.

use gpui::{IntoElement, div, prelude::*};
use rohditor_edit::MaskMode;
use rohditor_engine::tools::{MaskAction, MaskEditMode, RangeKind};

use super::MasksPanel;
use crate::actions::{AddToMask, NewMask};
use crate::assets::Icon;
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::button::command_button;
use crate::ui::dropdown::dropdown;
use crate::ui::menu::MenuEntry;

/// What a mask can be made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Linear,
    Radial,
    Brush,
    Range(RangeKind),
}

impl Shape {
    pub const ALL: [Self; 5] = [
        Self::Linear,
        Self::Radial,
        Self::Brush,
        Self::Range(RangeKind::Luminance),
        Self::Range(RangeKind::Color),
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Linear => "linear gradient",
            Self::Radial => "radial gradient",
            Self::Brush => "brush",
            Self::Range(RangeKind::Luminance) => "luminance range",
            Self::Range(RangeKind::Color) => "color range",
        }
    }

    pub const fn icon(self) -> Icon {
        match self {
            Self::Linear => Icon::Linear,
            Self::Radial => Icon::Radial,
            Self::Brush => Icon::Brush,
            Self::Range(RangeKind::Luminance) => Icon::Luminance,
            Self::Range(RangeKind::Color) => Icon::ColorRange,
        }
    }

    /// The id of its button in the panel header (`button:<id>` in tests).
    pub const fn button_id(self) -> &'static str {
        match self {
            Self::Linear => "new-mask-linear",
            Self::Radial => "new-mask-radial",
            Self::Brush => "new-mask-brush",
            Self::Range(RangeKind::Luminance) => "new-mask-luminance",
            Self::Range(RangeKind::Color) => "new-mask-color",
        }
    }

    /// Whether `mode` is making a shape of this kind, so that its button looks pressed. A
    /// luminance range is made at once and has no such mode.
    pub const fn is_made_in(self, mode: MaskEditMode) -> bool {
        matches!(
            (self, mode),
            (Self::Linear, MaskEditMode::CreateLinear)
                | (Self::Radial, MaskEditMode::CreateRadial)
                | (Self::Brush, MaskEditMode::Paint { .. })
                | (Self::Range(RangeKind::Color), MaskEditMode::PickColor)
        )
    }

    /// How it can join a mask. The mode can be changed afterwards.
    pub const fn modes(self) -> &'static [MaskMode] {
        match self {
            Self::Linear | Self::Radial | Self::Brush => &[MaskMode::Add, MaskMode::Subtract],
            // Refines what is selected already.
            Self::Range(_) => &[MaskMode::Intersect],
        }
    }

    pub const fn new_mask(self) -> MaskAction {
        match self {
            Self::Range(kind) => MaskAction::NewRange {
                kind,
                new_layer: true,
            },
            Self::Linear => MaskAction::NewLayer(MaskEditMode::CreateLinear),
            Self::Radial => MaskAction::NewLayer(MaskEditMode::CreateRadial),
            Self::Brush => MaskAction::NewLayer(MaskEditMode::Paint { erase: false }),
        }
    }

    /// Add it to the selected mask, by one of its [`Self::modes`].
    pub const fn add(self, mode: MaskMode) -> MaskAction {
        match self {
            Self::Range(kind) => MaskAction::NewRange {
                kind,
                new_layer: false,
            },
            Self::Linear => MaskAction::NewComponent(MaskEditMode::CreateLinear, mode),
            Self::Radial => MaskAction::NewComponent(MaskEditMode::CreateRadial, mode),
            Self::Brush => MaskAction::NewComponent(MaskEditMode::Paint { erase: false }, mode),
        }
    }
}

impl MasksPanel {
    /// One button per shape, each starting a new mask of it. The shape being made looks pressed,
    /// like the active tool in the tool strip.
    pub(super) fn new_mask_buttons(&self) -> impl IntoElement + use<> {
        let ready = self.model.ready;
        let mode = self.model.mode;
        let selected = theme().selected;
        div().flex().gap_1().children(Shape::ALL.map(|shape| {
            command_button(shape.button_id(), shape.icon(), NewMask(shape), ready)
                .when(shape.is_made_in(mode), |button| button.bg(selected))
        }))
    }

    /// Adds to the selected mask.
    pub(super) fn new_component(&self) -> impl IntoElement + use<> {
        dropdown(
            "new-component",
            "Change the shape of the mask",
            "Add, subtract or intersect",
            self.overlays.clone(),
            |_, _| {
                [MaskMode::Add, MaskMode::Subtract, MaskMode::Intersect]
                    .into_iter()
                    .flat_map(|mode| {
                        let joining = Shape::ALL
                            .into_iter()
                            .filter(move |shape| shape.modes().contains(&mode));
                        joining.map(move |shape| MenuEntry::command(AddToMask { shape, mode }))
                    })
                    .collect()
            },
        )
        .text_size(SMALL_FONT_SIZE)
        .text_color(theme().muted)
    }
}
