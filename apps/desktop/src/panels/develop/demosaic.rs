//! The demosaic of the open photo: its own method or the app's default.

use gpui::{Context, IntoElement, SharedString, div, prelude::*};
use rohditor_core::demosaic_method;
use rohditor_edit::{DemosaicMethod, EditRecipe};

use super::DevelopPanel;
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::menu::MenuEntry;
use crate::ui::overlays::ToastKind;
use crate::ui::test_id::TestId as _;

/// A method in a menu that lists the installed neural models by name next to it.
pub fn demosaic_label(method: &DemosaicMethod) -> SharedString {
    match method {
        DemosaicMethod::Neural => "Neural (model from Settings)".into(),
        _ => method.label().to_owned().into(),
    }
}

/// Whether both name the same method or model; a model may have been renamed.
fn is_same(one: &DemosaicMethod, other: &DemosaicMethod) -> bool {
    match (one.neural_model(), other.neural_model()) {
        (Some(one), Some(other)) => one.content_hash == other.content_hash,
        _ => one == other,
    }
}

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
        let session = self.session.read(cx);
        let refusal = session.neural_refusal();
        let installed = session.demosaic_models().named();
        let chosen = recipe.demosaic.as_ref();
        // A model the edit names stays in the list while it is not installed.
        let missing = (chosen.and_then(DemosaicMethod::neural_model))
            .filter(|model| !(installed.iter()).any(|one| one.content_hash == model.content_hash))
            .map(|model| {
                MenuEntry::new(format!("{} (not installed)", model.name), |_, _| {}).checked(true)
            });
        let models = installed.into_iter().map(DemosaicMethod::NeuralModel);
        let methods = (DemosaicMethod::ALL.into_iter().chain(models)).map(|method| {
            let current = chosen.is_some_and(|chosen| is_same(chosen, &method));
            let label = demosaic_label(&method);
            match &refusal {
                // Like the setting, it can only be chosen when there is a model.
                Some(text) if method == DemosaicMethod::Neural => {
                    let (overlays, text) = (self.overlays.clone(), text.clone());
                    MenuEntry::new(label, move |_, cx| {
                        overlays.update(cx, |overlays, cx| {
                            overlays.toast(ToastKind::Error, text.clone(), cx);
                        });
                    })
                    .checked(current)
                }
                _ => self.entry(label, current, cx, move |s, cx| {
                    s.set_photo_demosaic(Some(method.clone()), cx);
                }),
            }
        });
        let default = self.entry(
            self.default_demosaic_label(),
            recipe.demosaic.is_none(),
            cx,
            |s, cx| s.set_photo_demosaic(None, cx),
        );
        (std::iter::once(default).chain(methods))
            .chain(missing)
            .collect()
    }

    /// Why the photo is not developed with the demosaic it asks for.
    pub(super) fn demosaic_note(&self) -> Option<impl IntoElement + use<>> {
        let warning = self.model.demosaic_warning.as_ref()?;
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
