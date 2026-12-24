//! The **Export presets** part of the export dialog: choose a saved preset to fill the dialog,
//! save what the dialog shows under a name, rename or delete the chosen one.
//!
//! It is inline because [`crate::ui::overlays`] shows one dialog at a time: a name form on top
//! of the export dialog would close it.

use gpui::{Context, Entity, IntoElement, div, prelude::*, px};
use rohditor_engine::export_choices::ExportChoices;

use super::{ExportDialog, row};
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::choice::choice;
use crate::ui::keys::Confirm;
use crate::ui::test_id::TestId as _;
use crate::ui::text_input::{Changed, TextInput};

/// The typed preset name and which saved preset the dialog follows.
pub struct PresetPane {
    name: Entity<TextInput>,
    /// The preset the dialog was last filled from or saved to, by name.
    selected: Option<String>,
    /// Deleting asks once more: the first press only changes the button.
    confirm_delete: bool,
}

impl PresetPane {
    /// `on_change` runs after every edit of the name.
    pub(super) fn new<V: 'static>(
        on_change: fn(&mut V, &mut Context<V>),
        cx: &mut Context<V>,
    ) -> Self {
        let name = cx.new(|cx| TextInput::new("Preset name", "Preset name…", String::new(), cx));
        cx.subscribe(&name, move |this, _, _: &Changed, cx| on_change(this, cx))
            .detach();
        Self {
            name,
            selected: None,
            confirm_delete: false,
        }
    }

    /// Typing a name takes back a pending delete.
    pub(super) fn name_edited(&mut self) {
        self.confirm_delete = false;
    }
}

impl ExportDialog {
    /// What the dialog would export with: its options (the typed numbers read) and, for a
    /// batch, the file naming; otherwise the naming of the last batch.
    fn choices(&self, cx: &Context<Self>) -> Result<ExportChoices, String> {
        let mut options = self.options.clone();
        self.read_numbers(&mut options, cx)?;
        let naming = match &self.batch {
            Some(batch) => batch.read(cx)?,
            None => self.session.read(cx).batch_naming().clone(),
        };
        Ok(ExportChoices { options, naming })
    }

    /// Fill the dialog with `choices`, as when it opens with them. Fails, with a JPEG chosen
    /// instead, when they are for a plugin's format that is not available.
    fn show_choices(
        &mut self,
        choices: &ExportChoices,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let mut options = choices.options.clone();
        let available = options
            .replace_unavailable_format(&self.session.read(cx).plugin_set())
            .map_err(|error| format!("{error}."));
        Self::without_unsupported_upscale(&self.session, &mut options, cx);
        self.fields.show(&options, cx);
        if let Some(batch) = self.batch.as_mut() {
            batch.show(&choices.naming, cx);
        }
        self.options = options;
        self.show_plugin_numbers(cx);
        available
    }

    fn select_preset(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(preset) = self.session.read(cx).export_presets().get(index).cloned() else {
            return;
        };
        let shown = self.show_choices(preset.choices(), cx);
        self.presets.name.update(cx, |input, cx| {
            input.set_text(preset.name().to_owned(), cx);
        });
        self.presets.selected = Some(preset.name().to_owned());
        self.presets.confirm_delete = false;
        self.error = shown.err();
        cx.notify();
    }

    /// Save what the dialog shows under the typed name, replacing a preset of that name.
    pub(super) fn save_preset(&mut self, cx: &mut Context<Self>) {
        let name = self.presets.name.read(cx).text().trim().to_owned();
        let result = self.choices(cx).and_then(|choices| {
            self.session.update(cx, |session, cx| {
                session.save_export_preset(&name, choices, cx)
            })
        });
        self.finish_preset_change(result.map(|()| Some(name)), cx);
    }

    fn rename_preset(&mut self, cx: &mut Context<Self>) {
        let Some(selected) = self.presets.selected.clone() else {
            return;
        };
        let name = self.presets.name.read(cx).text().trim().to_owned();
        let result = self.session.update(cx, |session, cx| {
            session.rename_export_preset(&selected, &name, cx)
        });
        self.finish_preset_change(result.map(|()| Some(name)), cx);
    }

    fn delete_preset(&mut self, cx: &mut Context<Self>) {
        let Some(selected) = self.presets.selected.clone() else {
            return;
        };
        if !self.presets.confirm_delete {
            self.presets.confirm_delete = true;
            cx.notify();
            return;
        }
        let result = self.session.update(cx, |session, cx| {
            session.delete_export_preset(&selected, cx)
        });
        self.finish_preset_change(result.map(|()| None), cx);
        if self.error.is_none() {
            self.presets
                .name
                .update(cx, |input, cx| input.set_text(String::new(), cx));
        }
    }

    /// Follow `result`: the preset the dialog now follows, or what went wrong.
    fn finish_preset_change(
        &mut self,
        result: Result<Option<String>, String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(selected) => {
                self.presets.selected = selected;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
        self.presets.confirm_delete = false;
        cx.notify();
    }

    /// The saved presets to choose from, and the name field with its buttons.
    pub(super) fn preset_section(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = theme();
        let session = self.session.read(cx);
        let names: Vec<_> = session
            .export_presets()
            .iter()
            .enumerate()
            .map(|(index, preset)| (Some(index), preset.name().to_owned()))
            .collect();
        let current = self.presets.selected.as_deref().and_then(|selected| {
            session
                .export_presets()
                .iter()
                .position(|preset| preset.name() == selected)
        });
        let skipped = session.export_preset_warnings().len();
        let listed = if names.is_empty() {
            div()
                .test_id("export-presets-none")
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.faint)
                .child("None saved yet.")
                .into_any_element()
        } else {
            let dialog = cx.entity();
            choice(
                "export-preset",
                "Export preset",
                &names,
                current,
                move |index, _, cx| {
                    if let Some(index) = index {
                        dialog.update(cx, |dialog, cx| dialog.select_preset(index, cx));
                    }
                },
            )
            .into_any_element()
        };
        let selected = self.presets.selected.is_some();
        let delete_label = if self.presets.confirm_delete {
            "Delete?"
        } else {
            "Delete"
        };
        let name = div()
            .test_id("export-preset-name")
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.save_preset(cx)))
            .flex()
            .items_center()
            .flex_1()
            .min_w(px(0.0))
            .h(px(26.0))
            .px_2()
            .rounded(RADIUS)
            .bg(theme.editor)
            .child(self.presets.name.clone());
        let save = div()
            .flex()
            .items_center()
            .gap_2()
            .child(name)
            .child(button(
                "preset-save",
                "Save",
                cx.listener(|this, _, _, cx| this.save_preset(cx)),
            ));
        // What the chosen preset can be done with: the typed name renames it.
        let manage = selected.then(|| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(button(
                    "preset-rename",
                    "Rename",
                    cx.listener(|this, _, _, cx| this.rename_preset(cx)),
                ))
                .child(button(
                    if self.presets.confirm_delete {
                        "preset-delete-confirm"
                    } else {
                        "preset-delete"
                    },
                    delete_label,
                    cx.listener(|this, _, _, cx| this.delete_preset(cx)),
                ))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row("Preset", listed))
            .children((skipped > 0).then(|| {
                row(
                    "",
                    div()
                        .text_size(SMALL_FONT_SIZE)
                        .text_color(theme.error)
                        .child(format!("{skipped} preset file(s) could not be read.")),
                )
            }))
            .child(row("", save))
            .children(manage.map(|manage| row("", manage)))
    }
}
