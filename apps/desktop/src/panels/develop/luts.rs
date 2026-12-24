//! The LUT section: choosing, importing and removing LUTs, and what is wrong with the photo's.

use gpui::{Context, IntoElement, SharedString, Window, div, prelude::*, px};
use rohditor_edit::{EditRecipe, LUT_AMOUNT_RANGE, RecipeSection};
use rohditor_engine::luts::{InstalledLut, LutWarning};

use super::DevelopPanel;
use super::control::Control;
use crate::actions::{ImportLuts, RemoveLut};
use crate::panels::adjustments::{Group, Section};
use crate::panels::controls::{RowState, Slider, SliderRows as _};
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::button::link;
use crate::ui::confirm::Confirm;
use crate::ui::matching;
use crate::ui::menu::MenuEntry;
use crate::ui::search_list::{SearchEntry, SearchList};
use crate::ui::slider::Format;
use crate::ui::test_id::TestId as _;

const AMOUNT: &str = "Amount";

pub(super) fn lut_amount_slider() -> Slider {
    Slider {
        label: AMOUNT.into(),
        format: Format::Amount,
        range: LUT_AMOUNT_RANGE,
        ramp: None,
    }
}

impl DevelopPanel {
    /// The LUT of `recipe` as the list names it, or as the recipe does when it is not installed.
    pub(super) fn lut_label(&self, recipe: &EditRecipe) -> SharedString {
        let Some(look) = &recipe.lut else {
            return "None".into();
        };
        let store = self.model.luts.as_ref();
        let installed = store.and_then(|store| store.find(&look.content_hash));
        installed.map_or(&look.name, |lut| &lut.name).clone().into()
    }

    /// The entries of the LUT dropdown.
    pub(super) fn lut_entries(
        &self,
        recipe: &EditRecipe,
        cx: &mut Context<Self>,
    ) -> Vec<MenuEntry> {
        let none = self.entry("None", recipe.lut.is_none(), cx, |session, cx| {
            session.set_lut(None, cx);
        });
        let missing = match &self.model.lut_problem {
            // Chosen already.
            Some(LutWarning::Missing { name }) => {
                Some(MenuEntry::new(format!("{name} (not installed)"), |_, _| {}).checked(true))
            }
            Some(LutWarning::Unreadable { .. }) | None => None,
        };
        let mut entries: Vec<_> = std::iter::once(none).chain(missing).collect();
        let installed = self.model.luts.iter().flat_map(|store| store.luts());
        let chosen = recipe.lut.as_ref().map(|look| &look.content_hash);
        entries.extend(installed.map(|lut| {
            let look = lut.look();
            let current = chosen == Some(&lut.content_hash);
            self.entry(lut.name.clone(), current, cx, move |session, cx| {
                session.set_lut(Some(look.clone()), cx);
            })
        }));
        entries.push(MenuEntry::new("Import LUTs…", |window, cx| {
            window.dispatch_action(Box::new(ImportLuts), cx);
        }));
        if self.has_luts() {
            entries.push(MenuEntry::new("Remove LUT…", |window, cx| {
                window.dispatch_action(Box::new(RemoveLut), cx);
            }));
        }
        entries
    }

    fn has_luts(&self) -> bool {
        (self.model.luts.as_ref()).is_some_and(|store| !store.luts().is_empty())
    }

    /// Search the installed LUTs for one to remove, starting at the photo's.
    pub fn choose_lut_to_remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Read here: without an open photo the panel lists none.
        let Some(store) = self.session.read(cx).luts() else {
            return;
        };
        let chosen = (self.model.recipes.as_ref())
            .and_then(|(recipe, _)| recipe.lut.as_ref())
            .and_then(|look| {
                let mut luts = store.luts().iter();
                luts.position(|lut| lut.content_hash == look.content_hash)
            });
        let entries = (store.luts().iter())
            .map(|lut| {
                let (panel, lut) = (cx.entity(), lut.clone());
                SearchEntry::new(lut.name.clone(), None, move |window, cx| {
                    panel.update(cx, |panel, cx| {
                        panel.confirm_lut_removal(lut.clone(), window, cx);
                    });
                })
            })
            .collect();
        let list = cx.new(|cx| {
            SearchList::new("Remove LUT", "Search LUTs…", entries, matching::words, cx)
                .at(chosen.unwrap_or(0))
        });
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_dialog(list, window, cx);
        });
    }

    fn confirm_lut_removal(
        &mut self,
        lut: InstalledLut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.clone();
        let title = format!("Remove the LUT \"{}\"?", lut.name);
        let question = cx.new(|cx| {
            Confirm::new(
                title,
                "Its file is deleted from Rohditor. Photos that use it are shown and exported \
                 without it until you import the same file again.",
                "Remove",
                move |_, cx| session.update(cx, |session, cx| session.remove_lut(lut.clone(), cx)),
                cx,
            )
        });
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_dialog(question, window, cx);
        });
    }

    pub(super) fn shows_lut_amount(
        &self,
        group: &Group,
        section: &Section,
        recipe: &EditRecipe,
        cx: &Context<Self>,
    ) -> bool {
        section.section == RecipeSection::Lut
            && recipe.lut.is_some()
            && self.finds(group, section, AMOUNT, cx)
    }

    /// How much of the photo's LUT is mixed in.
    pub(super) fn lut_amount(
        &self,
        recipe: &EditRecipe,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let state = RowState {
            value: recipe.lut.as_ref()?.amount,
            origin: 0.0,
            edited: true,
            effective: self.model.lut_problem.is_none(),
        };
        Some(self.slider_row(
            Control::LutAmount,
            "lut-amount",
            lut_amount_slider(),
            state,
            cx,
        ))
    }

    /// Why the photo's LUT is not applied, and the files that could not be used.
    pub(super) fn lut_notes(&self) -> impl IntoElement + use<> {
        let theme = theme();
        let problem = self.model.lut_problem.as_ref().map(|problem| {
            let text = match problem {
                LutWarning::Missing { name } => {
                    format!("\"{name}\" is not installed, so it is not applied")
                }
                LutWarning::Unreadable { name, reason } => {
                    format!("\"{name}\" cannot be read, so it is not applied: {reason}")
                }
            };
            div()
                .test_id("lut-problem")
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().min_w_0().text_color(theme.warning).child(text))
                .child(link("import-missing-lut", "Import…", ImportLuts, true).flex_none())
        });
        let skipped = self.model.luts.iter().flat_map(|store| store.warnings());
        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .pl_2()
            .text_size(SMALL_FONT_SIZE)
            .children(problem)
            .children(skipped.map(|text| div().text_color(theme.faint).child(text.clone())))
    }
}
