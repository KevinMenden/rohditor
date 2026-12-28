//! The demosaic of the open photo: its own method or the app's default.

use gpui::{Context, IntoElement, SharedString, div, prelude::*};
use rohditor_core::demosaic_method;
use rohditor_edit::{DemosaicMethod, EditRecipe};

use super::DevelopPanel;
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::menu::MenuEntry;
use crate::ui::overlays::ToastKind;
use crate::ui::test_id::TestId as _;

impl DevelopPanel {
    /// The choice that follows the app's setting, with what is set there now.
    pub(super) fn default_demosaic_label(&self) -> SharedString {
        match demosaic_method(self.model.default_demosaic) {
            Some(method) => format!("App default ({})", method.label()).into(),
            None => "App default".into(),
        }
    }

    pub(super) fn demosaic_entries(
        &self,
        recipe: &EditRecipe,
        cx: &Context<Self>,
    ) -> Vec<MenuEntry> {
        let refusal = self.session.read(cx).neural_refusal();
        let methods = DemosaicMethod::ALL.into_iter().map(|method| {
            let current = recipe.demosaic == Some(method);
            match &refusal {
                // Like the setting, it can only be chosen once its model is loaded.
                Some(text) if method == DemosaicMethod::Neural => {
                    let (overlays, text) = (self.overlays.clone(), text.clone());
                    MenuEntry::new(method.label(), move |_, cx| {
                        overlays.update(cx, |overlays, cx| {
                            overlays.toast(ToastKind::Error, text.clone(), cx);
                        });
                    })
                    .checked(current)
                }
                _ => self.entry(method.label(), current, cx, move |s, cx| {
                    s.set_photo_demosaic(Some(method), cx);
                }),
            }
        });
        let default = self.entry(
            self.default_demosaic_label(),
            recipe.demosaic.is_none(),
            cx,
            |s, cx| s.set_photo_demosaic(None, cx),
        );
        std::iter::once(default).chain(methods).collect()
    }

    /// Why the photo is not developed with the demosaic it asks for.
    pub(super) fn demosaic_note(&self) -> Option<impl IntoElement + use<>> {
        let warning = self.model.demosaic_warning?;
        Some(
            div()
                .test_id("demosaic-problem")
                .pl_2()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme().warning)
                .child(format!("{warning}.")),
        )
    }
}
