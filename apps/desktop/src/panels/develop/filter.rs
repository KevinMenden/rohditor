//! Which adjustments the panel lists: a search and "Edited only".

use gpui::{App, Context, Focusable as _, IntoElement, SharedString, Window, div, prelude::*, px};
use rohditor_edit::{EditRecipe, GradingTones, Parameter, RecipeSection};

use super::DevelopPanel;
use super::choices::Choice;
use super::mixer::channel_of;
use crate::actions::FocusPhoto;
use crate::assets::Icon;
use crate::panels::adjustments::{Adjustment, Group, Section};
use crate::panels::controls::FocusControls as _;
use crate::theme::{RADIUS, theme};
use crate::ui::button::{icon, icon_button};
use crate::ui::keys::{Cancel, Confirm, SelectNext};
use crate::ui::matching;
use crate::ui::test_id::TestId as _;
use crate::ui::toggle::toggle;

impl DevelopPanel {
    pub(super) fn query(&self, cx: &App) -> SharedString {
        self.search.read(cx).text().to_owned().into()
    }

    pub(super) fn searching(&self, cx: &App) -> bool {
        !self.query(cx).trim().is_empty()
    }

    /// Whether the search finds the control `label`, or a section as such when it is empty.
    pub(super) fn finds(
        &self,
        group: &Group,
        section: &Section,
        label: &str,
        cx: &Context<Self>,
    ) -> bool {
        let text = format!("{} {} {label}", group.id.title(), section.section.label());
        self.finds_text(&text, cx)
    }

    /// Whether the search finds what is described by `text`.
    pub(super) fn finds_text(&self, text: &str, cx: &Context<Self>) -> bool {
        matching::words(text, &self.query(cx))
    }

    /// Whether the panel shows this adjustment.
    pub(super) fn shows(
        &self,
        group: &Group,
        section: &Section,
        adjustment: &Adjustment,
        recipe: &EditRecipe,
        defaults: &EditRecipe,
        cx: &Context<Self>,
    ) -> bool {
        let parameter = adjustment.parameter;
        if !applies(parameter, recipe, self.model.neural, self.model.linear) {
            return false;
        }
        // A slider must not vanish while it is changed.
        let active = [self.controls.dragged(), self.controls.typed()]
            .into_iter()
            .flatten()
            .any(|control| control.parameter() == Some(parameter));
        let passes = !self.edited_only || parameter.is_changed(recipe, defaults);
        // What does nothing yet is only listed where it is looked for, or holds an edit.
        let useful = listed_unasked(parameter, recipe, defaults) || self.searching(cx);
        // Searches and the filter list the sliders of all colors.
        let listed = self.edited_only
            || self.searching(cx)
            || channel_of(parameter).is_none_or(|channel| channel == self.mixer_channel);
        active || (useful && listed && passes && self.finds(group, section, adjustment.label, cx))
    }

    pub(super) fn shows_choice(
        &self,
        choice: Choice,
        group: &Group,
        section: &Section,
        recipe: &EditRecipe,
        defaults: &EditRecipe,
        cx: &Context<Self>,
    ) -> bool {
        // Linear data is already demosaiced, and has no highlight reconstruction to choose.
        let applies =
            !(self.model.linear && matches!(choice, Choice::HighlightMethod | Choice::Demosaic));
        applies
            && choice.section() == section.section
            && (!self.edited_only || choice.is_changed(recipe, defaults))
            && self.finds(group, section, choice.label(), cx)
    }

    pub(super) fn shows_wheels(
        &self,
        group: &Group,
        section: &Section,
        recipe: &EditRecipe,
        defaults: &EditRecipe,
        cx: &Context<Self>,
    ) -> bool {
        let grading = RecipeSection::ColorGrading;
        section.section == grading
            && (!self.edited_only || grading.is_changed(recipe, defaults))
            && GradingTones::ALL
                .iter()
                .any(|tones| self.finds(group, section, tones.label(), cx))
    }

    pub(super) fn shows_curve(
        &self,
        group: &Group,
        section: &Section,
        recipe: &EditRecipe,
        defaults: &EditRecipe,
        cx: &Context<Self>,
    ) -> bool {
        let curve = RecipeSection::ToneCurve;
        section.section == curve
            && (!self.edited_only || curve.is_changed(recipe, defaults))
            && self.finds(group, section, "points", cx)
    }

    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn filter(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = theme();
        let search = div()
            .test_id("search")
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .px_1p5()
            .h(px(26.0))
            .rounded(RADIUS)
            .bg(theme.editor)
            .child(icon(Icon::Search, theme.faint))
            .child(div().flex_1().min_w_0().child(self.search.clone()))
            .when(self.searching(cx), |search| {
                search.child(icon_button(
                    "clear-search",
                    Icon::Close,
                    "Clear Search",
                    true,
                    cx.listener(|this, _, _, cx| {
                        this.search.update(cx, |search, cx| search.clear(cx));
                    }),
                ))
            })
            .on_action(cx.listener(|this, _: &Cancel, window, cx| {
                if this.search.read(cx).text().is_empty() {
                    window.dispatch_action(Box::new(FocusPhoto), cx);
                } else {
                    this.search.update(cx, |search, cx| search.clear(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                this.focus_first(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectNext, window, cx| {
                this.focus_first(window, cx);
            }));
        let panel = cx.entity();
        let edited_only = toggle(
            "edited-only",
            "Edited only",
            self.edited_only,
            move |_, cx| {
                panel.update(cx, |panel, cx| {
                    panel.edited_only = !panel.edited_only;
                    cx.notify();
                });
            },
        );
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_2()
            .child(search)
            .child(edited_only)
    }
}

/// Whether the parameter is listed without a search: it has an effect or holds an edit, and the
/// photo's color mode uses its section.
fn listed_unasked(parameter: Parameter, recipe: &EditRecipe, defaults: &EditRecipe) -> bool {
    parameter.section().has_effect(recipe)
        && (parameter.has_effect(recipe, defaults) || parameter.is_changed(recipe, defaults))
}

/// Whether the parameter does something with the choices made in `recipe`,
/// whether the `neural` demosaic develops the photo (which also depends on a setting
/// and the loaded model), and whether the photo is `linear` data, which skips highlight
/// handling.
fn applies(parameter: Parameter, recipe: &EditRecipe, neural: bool, linear: bool) -> bool {
    if !parameter.applies(recipe) {
        return false;
    }
    match parameter {
        Parameter::HighlightClipThreshold | Parameter::HighlightDetectionThreshold => !linear,
        Parameter::NeuralDenoise => neural,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use rohditor_edit::HighlightMethod;

    use super::*;

    #[test]
    fn each_color_mode_lists_its_own_sliders() {
        let defaults = EditRecipe::default();
        let mut recipe = defaults.clone();
        // Edited, which lists other sliders without an effect.
        recipe.color.vibrance = 0.2;
        recipe.color.black_and_white.mixer[3] = 0.4;
        let (color, mix) = (Parameter::Vibrance, Parameter::BlackAndWhiteMix(3));
        assert!(listed_unasked(color, &recipe, &defaults));
        assert!(!listed_unasked(mix, &recipe, &defaults));
        recipe.color.black_and_white.enabled = true;
        assert!(!listed_unasked(color, &recipe, &defaults));
        assert!(listed_unasked(mix, &recipe, &defaults));
        // Without an amount, what depends on it is left out unless it is edited.
        assert!(!listed_unasked(Parameter::GrainSize, &recipe, &defaults));
        recipe.effects.grain.size = 0.9;
        assert!(listed_unasked(Parameter::GrainSize, &recipe, &defaults));
    }

    #[test]
    fn the_neural_denoise_strength_needs_the_neural_demosaic() {
        let recipe = EditRecipe::default();
        assert!(!applies(Parameter::NeuralDenoise, &recipe, false, false));
        assert!(applies(Parameter::NeuralDenoise, &recipe, true, false));
        assert!(applies(
            Parameter::LuminanceNoiseReduction,
            &recipe,
            false,
            false
        ));
    }

    #[test]
    fn linear_photos_have_no_highlight_thresholds() {
        let mut recipe = EditRecipe::default();
        for method in [HighlightMethod::Clip, HighlightMethod::Opposed] {
            recipe.raw.highlights.method = method;
            for threshold in [
                Parameter::HighlightClipThreshold,
                Parameter::HighlightDetectionThreshold,
            ] {
                assert!(!applies(threshold, &recipe, false, true));
            }
        }
        assert!(applies(Parameter::CaptureAmount, &recipe, false, true));
    }
}
