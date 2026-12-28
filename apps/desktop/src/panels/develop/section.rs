//! A section of the panel: its header and its rows.

use gpui::{Context, Div, IntoElement, Role, SharedString, Stateful, Window, div, prelude::*, px};
use rohditor_edit::{EditRecipe, LensCorrection, RecipeSection};
use rohditor_engine::open_document::NoiseSuggestion;
use rohditor_engine::tools::{Picker, ToneTarget};

use super::DevelopPanel;
use super::choices::Choice;
use super::control::Control;
use crate::actions::{
    AutoNoiseReduction, AutoTone, AutoWhiteBalance, ImportLuts, PickMixerColor, PickWhiteBalance,
    TargetTone, TargetToneSliders,
};
use crate::assets::Icon;
use crate::panels::adjustments::{Adjustment, Group, Section, section_hint};
use crate::panels::controls::{
    ControlPanel as _, Gestures as _, Header, ResetValue, RowState, SectionHeaders as _,
    SliderRows as _,
};
use crate::theme::theme;
use crate::ui::button::{command_button, link};
use crate::ui::tooltip::tooltip;

/// Holds a section. Collapsed ones are listed closer together.
pub(super) fn section_box(open: bool) -> Div {
    div()
        .flex()
        .flex_col()
        .px_2()
        .when(open, |section| section.pb_2())
}

/// Whether the section has something to reset. That a photo is black and white is shown by the
/// choice above the sections, so only its mixer counts.
fn section_is_changed(section: &Section, recipe: &EditRecipe, defaults: &EditRecipe) -> bool {
    match section.section {
        RecipeSection::BlackAndWhite => section
            .adjustments
            .iter()
            .any(|adjustment| adjustment.parameter.is_changed(recipe, defaults)),
        section => section.is_changed(recipe, defaults),
    }
}

/// Installs more of what the section offers.
fn import_button(section: RecipeSection) -> Option<Stateful<Div>> {
    (section == RecipeSection::Lut).then(|| link("import-luts", "Import", ImportLuts, true))
}

impl DevelopPanel {
    /// Restore the photo's defaults in this section.
    pub fn reset_section(
        &mut self,
        section: RecipeSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_nudge(cx);
        // What is being typed must not be applied afterwards.
        let typed = self.controls.typed().and_then(Control::section);
        if typed == Some(section) {
            self.stop_typing(false, window, cx);
        }
        self.session
            .update(cx, |session, cx| session.reset_section(section, cx));
    }

    /// The visible rows, below a header unless the section has its group for itself, or `None`
    /// when the filter hides all of them.
    pub(super) fn section(
        &self,
        group: &Group,
        section: &Section,
        recipe: &EditRecipe,
        defaults: &EditRecipe,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let changed = section_is_changed(section, recipe, defaults);
        let shown: Vec<_> = section
            .adjustments
            .iter()
            .filter(|adjustment| self.shows(group, section, adjustment, recipe, defaults, cx))
            .collect();
        let choices: Vec<_> = Choice::ALL
            .into_iter()
            .filter(|choice| self.shows_choice(*choice, group, section, recipe, defaults, cx))
            .collect();
        let wheels = self.shows_wheels(group, section, recipe, defaults, cx);
        let curve = self.shows_curve(group, section, recipe, defaults, cx);
        let corrections: Vec<_> = LensCorrection::ALL
            .into_iter()
            .filter(|one| self.shows_correction(*one, group, section, recipe, defaults, cx))
            .collect();
        // Also without a row for what is changed.
        let found =
            changed && section.section.has_effect(recipe) && self.finds(group, section, "", cx);
        let lut_amount = self.shows_lut_amount(group, section, recipe, cx);
        let nothing = shown.is_empty() && choices.is_empty() && corrections.is_empty();
        if nothing && !wheels && !curve && !lut_amount && !found {
            return None;
        }
        let alone = group.only_section().is_some();
        let open = alone || self.is_open(Control::Section(section.section), cx);
        let curve = open && curve;
        let curve_rows = if curve {
            self.tone_curve_rows(self.curve_of(recipe), cx)
        } else {
            Vec::new()
        };
        let histogram = self.model.histogram.as_ref();
        let curve = curve.then(|| self.tone_curve(recipe, histogram, cx));
        let mixer = open
            && section.section == RecipeSection::ColorMixer
            && !self.edited_only
            && !self.searching(cx);
        let mixer = mixer.then(|| self.mixer_channels(recipe, defaults, cx));
        let wheels = (open && wheels).then(|| self.wheels(recipe, cx));
        let choices: Vec<_> = choices
            .into_iter()
            .filter(|_| open)
            .map(|choice| self.choice(choice, recipe, defaults, cx))
            .collect();
        let rows: Vec<_> = if !open {
            Vec::new()
        } else {
            shown
                .into_iter()
                .map(|adjustment| self.row(*adjustment, recipe, defaults, cx))
                .collect()
        };
        let notes =
            (open && section.section == RecipeSection::Optics).then(|| self.lens_notes(recipe));
        let lut_notes = (open && section.section == RecipeSection::Lut).then(|| self.lut_notes());
        let demosaic_note = (open && section.section == RecipeSection::Demosaic)
            .then(|| self.demosaic_note())
            .flatten();
        let lut_amount = (open && lut_amount)
            .then(|| self.lut_amount(recipe, cx))
            .flatten();
        let corrections: Vec<_> = corrections
            .into_iter()
            .filter(|_| open)
            .map(|correction| self.correction(correction, recipe, cx))
            .collect();
        let header = (!alone).then(|| self.section_header(section.section, changed, cx));
        Some(
            section_box(open)
                .id(SharedString::from(format!("{:?}", section.section)))
                .role(Role::Group)
                .aria_label(section.section.label())
                .gap(px(3.0))
                .children(header)
                .children(curve)
                .children(curve_rows)
                .children(choices)
                .children(notes)
                .children(demosaic_note)
                .children(lut_notes)
                .children(lut_amount)
                .children(corrections)
                .children(mixer)
                .children(wheels)
                .children(rows),
        )
    }

    fn section_header(&self, section: RecipeSection, changed: bool, cx: &mut Context<Self>) -> Div {
        let header = Header {
            control: Control::Section(section),
            title: section.label().into(),
            id: format!("{section:?}").into(),
            changed,
        };
        let title = self.title(header.clone(), cx);
        self.header_row(section, &header, title, cx)
    }

    /// The title together with what acts on the section as a whole.
    pub(super) fn header_row(
        &self,
        section: RecipeSection,
        header: &Header<Control>,
        title: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Div {
        let reset = self.reset_button(
            header,
            move |this, window, cx| this.reset_section(section, window, cx),
            cx,
        );
        let title = title
            .when_some(section_hint(section), |title, hint| {
                title.tooltip(tooltip(hint, None))
            })
            .on_action(cx.listener(move |this, _: &ResetValue, window, cx| {
                this.reset_section(section, window, cx);
            }));
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(title)
            .children(self.picker_button(section))
            .children(self.auto_button(section))
            .children(import_button(section))
            .children(reset)
    }

    fn row(
        &self,
        adjustment: Adjustment,
        recipe: &EditRecipe,
        defaults: &EditRecipe,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let parameter = adjustment.parameter;
        let state = RowState {
            value: parameter.get(recipe, defaults),
            origin: parameter.get(defaults, defaults),
            edited: parameter.is_changed(recipe, defaults),
            effective: parameter.has_effect(recipe, defaults),
        };
        let control = Control::Parameter(parameter);
        let id = format!("{parameter:?}");
        self.slider_row(control, &id, adjustment.slider(), state, cx)
    }

    /// Starts the section's picker, if it has one.
    fn picker_button(&self, section: RecipeSection) -> Option<impl IntoElement + use<>> {
        let (picker, button) = match section {
            RecipeSection::WhiteBalance => (
                Picker::WhiteBalance,
                command_button("pick-white-balance", Icon::Pipette, PickWhiteBalance, true),
            ),
            RecipeSection::ColorMixer | RecipeSection::BlackAndWhite => (
                Picker::ColorMixer,
                command_button("pick-mixer-color", Icon::Pipette, PickMixerColor, true),
            ),
            RecipeSection::Tone => (
                Picker::ToneTarget(ToneTarget::Sliders),
                command_button(
                    "target-tone-sliders",
                    Icon::TargetedAdjustment,
                    TargetToneSliders,
                    true,
                ),
            ),
            RecipeSection::ToneCurve => (
                Picker::ToneTarget(ToneTarget::Curve),
                command_button("target-tone", Icon::TargetedAdjustment, TargetTone, true),
            ),
            _ => return None,
        };
        let active = self.model.picker == Some(picker);
        Some(button.when(active, |button| button.bg(theme().selected)))
    }

    /// Sets the section's values from the photo itself, if it has an **Auto** link: the tone
    /// from the histogram, the white balance from the scene's neutral, the color noise reduction from the photo's noise.
    fn auto_button(&self, section: RecipeSection) -> Option<Stateful<Div>> {
        match section {
            RecipeSection::Tone => Some(link("auto-tone", "Auto", AutoTone, true)),
            RecipeSection::WhiteBalance => {
                Some(link("auto-white-balance", "Auto", AutoWhiteBalance, true))
            }
            RecipeSection::NoiseReduction => self.auto_noise_button(),
            _ => None,
        }
    }

    fn auto_noise_button(&self) -> Option<Stateful<Div>> {
        let suggestion = self.model.noise?;
        let label = match suggestion {
            NoiseSuggestion::Estimating => "Estimating…",
            _ => "Auto",
        };
        let enabled = !matches!(
            suggestion,
            NoiseSuggestion::Estimating | NoiseSuggestion::Unavailable
        );
        Some(link("auto-noise", label, AutoNoiseReduction, enabled))
    }
}
