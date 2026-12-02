//! A grid of switches, one per recipe section, for the dialogs that pick sections.

use gpui::{App, IntoElement, div, prelude::*, relative};
use rohditor_edit::RecipeSection;

use crate::ui::toggle::toggle;

/// Every section with its switch, two to a row. `on_toggle` gets the index of the one pressed.
pub fn section_toggles<F>(
    sections: &[(RecipeSection, bool)],
    on_toggle: F,
) -> impl IntoElement + use<F>
where
    F: Fn(usize, &mut App) + Clone + 'static,
{
    let toggles = sections.iter().enumerate().map(|(index, (section, on))| {
        let on_toggle = on_toggle.clone();
        let toggle = toggle(section.label(), section.label(), *on, move |_, cx| {
            on_toggle(index, cx);
        });
        div().w(relative(0.5)).child(toggle)
    });
    div()
        .flex()
        .flex_wrap()
        .children(toggles.collect::<Vec<_>>())
}
