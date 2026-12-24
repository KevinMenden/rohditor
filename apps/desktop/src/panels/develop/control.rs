//! What the controls of the panel change.

use gpui::{App, Context, Entity};
use rohditor_edit::{
    GradingTint, GradingTones, LUT_AMOUNT_RANGE, LensCorrection, Parameter, ParameterRange,
    RecipeSection,
};

use super::DevelopPanel;
use super::choices::Choice;
use super::luts::lut_amount_slider;
use super::plugins::PluginKey;
use super::tone_curve::curve_point_slider;
use crate::panels::adjustments::{GroupId, adjustment, group_of, sections};
use crate::panels::controls::{ControlPanel, Controls, Gestures as _, Slider};
use crate::session::{EditPhase, Session};
use crate::ui::overlays::Overlays;
use crate::ui::slider::Format;

/// What in the panel can be changed or have the focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    /// The title of a group.
    Group(GroupId),
    /// The header of a section.
    Section(RecipeSection),
    Parameter(Parameter),
    /// The graph of the tone curve.
    Curve,
    /// A point of the tone curve, while it is dragged.
    CurvePoint(usize),
    /// The rows of the selected point of the tone curve.
    CurveInput,
    CurveOutput,
    Choice(Choice),
    MixerChannels,
    Wheel(GradingTones),
    Correction(LensCorrection),
    /// The headers in the photo group.
    Presets,
    Snapshots,
    Metadata,
    Info,
    PresetAmount,
    LutAmount,
    /// The header of a plugin edit.
    PluginSection(PluginKey),
    /// A declared control of a plugin edit, by its place in the manifest.
    PluginParam(PluginKey, usize),
    AddPlugin,
}

const PRESET_AMOUNT_RANGE: ParameterRange = ParameterRange {
    minimum: 0.0,
    maximum: 1.0,
    neutral: 1.0,
};

impl Control {
    /// Those that can have the focus. The plugin edits of a photo add theirs when it is shown.
    pub fn focusable() -> impl Iterator<Item = Self> {
        let rows = sections().flat_map(|section| {
            let rows = section.adjustments.iter();
            let rows = rows.map(|row| Self::Parameter(row.parameter));
            std::iter::once(Self::Section(section.section)).chain(rows)
        });
        rows.chain(Choice::ALL.map(Self::Choice))
            .chain([
                Self::Curve,
                Self::CurveInput,
                Self::CurveOutput,
                Self::MixerChannels,
                Self::Presets,
                Self::Snapshots,
                Self::Metadata,
                Self::Info,
                Self::PresetAmount,
                Self::LutAmount,
                Self::AddPlugin,
            ])
            .chain(GroupId::ALL.map(Self::Group))
            .chain(GradingTones::ALL.map(Self::Wheel))
            .chain(LensCorrection::ALL.map(Self::Correction))
    }

    /// The group whose title collapses this header.
    pub fn group(self) -> Option<GroupId> {
        match self {
            Self::Section(section) => group_of(section),
            Self::Presets | Self::Snapshots | Self::Metadata | Self::Info => Some(GroupId::Photo),
            Self::PluginSection(_) => Some(GroupId::Plugins),
            _ => None,
        }
    }

    /// Whether it edits the tone curve.
    pub const fn is_curve(self) -> bool {
        matches!(
            self,
            Self::Curve | Self::CurvePoint(_) | Self::CurveInput | Self::CurveOutput
        )
    }

    /// The section of the recipe it changes.
    pub fn section(self) -> Option<RecipeSection> {
        if self.is_curve() {
            return Some(RecipeSection::ToneCurve);
        }
        if self == Self::LutAmount {
            return Some(RecipeSection::Lut);
        }
        self.parameter().map(Parameter::section)
    }

    /// What it changes, or the first of them.
    pub fn parameter(self) -> Option<Parameter> {
        match self {
            Self::Parameter(parameter) => Some(parameter),
            Self::Wheel(tones) => Some(tones.parameter()),
            _ => None,
        }
    }
}

impl ControlPanel for DevelopPanel {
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
            Control::CurveInput | Control::CurveOutput => curve_point_slider(control),
            Control::Parameter(parameter) => Some(adjustment(parameter).slider()),
            Control::LutAmount => Some(lut_amount_slider()),
            Control::PluginParam(key, index) => self.plugin_slider(key, index),
            Control::PresetAmount => {
                let (name, _) = self.model.applied_preset.as_ref()?;
                Some(Slider {
                    label: format!("Amount of {name}").into(),
                    format: Format::Amount,
                    range: PRESET_AMOUNT_RANGE,
                    ramp: None,
                })
            }
            _ => None,
        }
    }

    fn value(&self, control: Control, cx: &App) -> Option<f32> {
        if control == Control::PresetAmount {
            return self.model.applied_preset.as_ref().map(|applied| applied.1);
        }
        if control.is_curve() {
            return self.curve_point_value(control, cx);
        }
        if let Control::PluginParam(key, index) = control {
            return self.plugin_slider_value(key, index, cx);
        }
        let session = self.session.read(cx);
        let document = session.document().filter(|open| open.frame.is_some())?;
        if control == Control::LutAmount {
            return document.edits.recipe().lut.as_ref().map(|lut| lut.amount);
        }
        let defaults = document.default_recipe();
        Some(control.parameter()?.get(document.edits.recipe(), &defaults))
    }

    fn default_value(&self, control: Control, cx: &App) -> Option<f32> {
        if control == Control::PresetAmount {
            return Some(PRESET_AMOUNT_RANGE.neutral);
        }
        if control == Control::LutAmount {
            return Some(LUT_AMOUNT_RANGE.neutral);
        }
        if let Control::PluginParam(key, index) = control {
            let slider = self.plugin_slider(key, index)?;
            return Some(slider.range.neutral);
        }
        // Back on the diagonal, where the point changes nothing.
        if control == Control::CurveOutput {
            return self.value(Control::CurveInput, cx);
        }
        let defaults = self.session.read(cx).document()?.default_recipe();
        Some(control.parameter()?.get(&defaults, &defaults))
    }

    fn set_value(
        &mut self,
        control: Control,
        value: f32,
        phase: EditPhase,
        cx: &mut Context<Self>,
    ) {
        if control.is_curve() {
            return self.set_curve_point_value(control, value, phase, cx);
        }
        if let Control::PluginParam(key, index) = control {
            return self.set_plugin_slider(key, index, value, phase, cx);
        }
        self.session.update(cx, |session, cx| match control {
            Control::LutAmount => session.set_lut_amount(value, phase, cx),
            Control::PresetAmount => {
                session.set_preset_amount(value, cx);
                if phase == EditPhase::Finished {
                    session.finish_gesture(None, cx);
                }
            }
            _ => {
                if let Some(parameter) = control.parameter() {
                    session.set_parameter(parameter, value, phase, cx);
                }
            }
        });
    }

    fn move_by(&mut self, control: Control, right: f32, up: f32, cx: &mut Context<Self>) {
        match control {
            // The radius is half the size.
            Control::Wheel(tones) => self.move_wheel(tones, right * 2.0, up * 2.0, cx),
            Control::CurvePoint(index) => {
                self.move_curve_point(index, right, up, EditPhase::Dragging, cx);
            }
            _ => {}
        }
    }

    fn finish_gesture(&mut self, control: Control, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            session.finish_gesture(control.parameter(), cx);
        });
    }

    fn reset(&mut self, control: Control, cx: &mut Context<Self>) {
        self.finish_nudge(cx);
        if let Control::Wheel(tones) = control {
            self.set_wheel(tones, GradingTint::default(), EditPhase::Finished, cx);
        } else if let Control::CurvePoint(index) = control {
            self.remove_curve_point(index, cx);
        } else if control == Control::Curve {
            if let Some(index) = self.selected_point_now(cx) {
                self.remove_curve_point(index, cx);
            }
        } else if let Some(value) = self.default_value(control, cx) {
            self.set_value(control, value, EditPhase::Finished, cx);
        }
    }

    fn is_open(&self, header: Control, cx: &App) -> bool {
        self.searching(cx) || !self.controls.collapsed.contains(&header)
    }
}
