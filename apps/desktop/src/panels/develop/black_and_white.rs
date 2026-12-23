//! The choice between color and black and white, above the sections of the Color group. Its
//! mixer is a section like the others.

use gpui::{Context, IntoElement, div, prelude::*};
use rohditor_edit::EditRecipe;

use super::DevelopPanel;
use crate::panels::adjustments::{Group, GroupId};
use crate::ui::choice::choice;
use crate::ui::matching;

/// Whether black and white mode is on, and what the choice calls that.
const MODES: [(bool, &str); 2] = [(false, "Color"), (true, "Black & white")];

/// What a search finds the choice by.
const SEARCH_TEXT: &str = "Color mode Black & white black and white";

impl DevelopPanel {
    pub(super) fn shows_color_mode(
        &self,
        group: &Group,
        recipe: &EditRecipe,
        defaults: &EditRecipe,
        cx: &Context<Self>,
    ) -> bool {
        let enabled = |recipe: &EditRecipe| recipe.color.black_and_white.enabled;
        group.id == GroupId::Color
            && (!self.edited_only || enabled(recipe) != enabled(defaults))
            && matching::words(SEARCH_TEXT, &self.query(cx))
    }

    pub(super) fn color_mode(
        &self,
        recipe: &EditRecipe,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let panel = cx.entity();
        let modes = choice(
            "color-mode",
            "Color mode",
            &MODES,
            recipe.color.black_and_white.enabled,
            move |enabled, _, cx| {
                panel.update(cx, |panel, cx| {
                    panel.choose(|session, cx| session.set_black_and_white(enabled, cx), cx);
                });
            },
        );
        div().px_2().py_1().child(modes)
    }
}
