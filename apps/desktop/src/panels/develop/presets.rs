//! The presets, saved ones and those of preset packs: click one to apply it, then set how much
//! of it. A pack's presets are read-only, so they have no rename or delete.

use std::rc::Rc;

use gpui::{
    App, ClickEvent, Context, Entity, IntoElement, KeyBinding, MouseButton, MouseDownEvent, Role,
    SharedString, Window, actions, div, prelude::*, px,
};

use super::DevelopPanel;
use super::control::Control;
use super::preset_form::PresetForm;
use super::section::section_box;
use crate::actions::{ImportLightroomPresets, SavePreset};
use crate::assets::Icon;
use crate::panels::controls::{
    ControlPanel as _, FocusControls as _, Header, RowState, SectionHeaders as _, SliderRows as _,
};
use crate::session::PresetEntry;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::{command_button, link};
use crate::ui::confirm::Confirm;
use crate::ui::matching;
use crate::ui::menu::MenuEntry;
use crate::ui::overlays::ToastKind;
use crate::ui::search_list::{SearchEntry, SearchList};
use crate::ui::test_id::TestId as _;
use crate::ui::tooltip::tooltip;

actions!(presets, [RenamePreset, DeletePreset]);

const CONTEXT: &str = "Preset";

pub(super) fn bind_keys(cx: &mut App) {
    let preset = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("f2", RenamePreset, preset),
        KeyBinding::new("delete", DeletePreset, preset),
        KeyBinding::new("backspace", DeletePreset, preset),
    ]);
}

/// A list to choose one of `presets` from, whose key `choose` gets, and `last` after them.
pub fn preset_list(
    title: &'static str,
    presets: &[PresetEntry],
    last: Option<SearchEntry>,
    cx: &mut App,
    choose: impl Fn(&str, &mut App) + 'static,
) -> Entity<SearchList> {
    let choose = Rc::new(choose);
    let entries = presets.iter().map(|preset| {
        let (choose, key) = (Rc::clone(&choose), preset.key.clone());
        SearchEntry::new(preset.name.clone(), Some(note(preset)), move |_, cx| {
            choose(&key, cx);
        })
    });
    let entries = entries.chain(last).collect();
    cx.new(|cx| SearchList::new(title, "Search presets…", entries, matching::words, cx))
}

/// What the preset does and where it is from, beside its name in a list.
fn note(preset: &PresetEntry) -> SharedString {
    let sections = match preset.sections.as_slice() {
        [section] => section.label().to_owned(),
        sections => format!("{} sections", sections.len()),
    };
    let auto_tone = preset.auto_tone.then(|| "Auto tone first".to_owned());
    let pack = preset.pack.as_ref().map(ToString::to_string);
    let parts: Vec<_> = (auto_tone.into_iter())
        .chain([sections])
        .chain(pack)
        .collect();
    parts.join(" · ").into()
}

impl DevelopPanel {
    /// Every listed preset has a focus, which it keeps.
    pub(super) fn list_preset_focus(&mut self, cx: &mut Context<Self>) {
        let presets = &self.model.presets;
        self.preset_focus
            .retain(|key, _| presets.iter().any(|preset| preset.key == *key));
        for preset in presets.iter() {
            self.preset_focus
                .entry(preset.key.clone())
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
    }

    /// Apply the preset listed under `key` (see [`PresetEntry::key`]).
    fn apply_preset(&mut self, key: &str, cx: &mut Context<Self>) {
        self.choose(|session, cx| session.apply_preset(key, cx), cx);
        // Its amount is there.
        self.expand(Control::Presets);
        cx.notify();
    }

    /// Search the presets for one to apply.
    pub fn choose_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Nothing to apply one to.
        if self.model.recipes.is_none() {
            return;
        }
        let panel = cx.entity();
        let save = SearchEntry::new("Save as Preset…", None, |window, cx| {
            window.dispatch_action(Box::new(SavePreset), cx);
        });
        let presets = &self.model.presets;
        let list = preset_list("Apply preset", presets, Some(save), cx, move |key, cx| {
            panel.update(cx, |panel, cx| panel.apply_preset(key, cx));
        });
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_dialog(list, window, cx);
        });
    }

    pub fn save_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let Some(document) = session.document().filter(|open| open.frame.is_some()) else {
            return;
        };
        let suggested = document.suggested_preset_sections();
        let session = self.session.clone();
        let form = cx.new(|cx| PresetForm::save(session, &suggested, cx));
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_dialog(form, window, cx);
        });
    }

    fn rename_preset(&mut self, name: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let form = cx.new(|cx| PresetForm::rename(session, name.clone(), cx));
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_dialog(form, window, cx);
        });
    }

    fn delete_preset(&mut self, name: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let (session, toasts) = (self.session.clone(), self.overlays.clone());
        let name = name.clone();
        let title = format!("Delete the preset \"{name}\"?");
        let question = cx.new(|cx| {
            Confirm::new(
                title,
                "Photos it was applied to keep their edits.",
                "Delete",
                move |_, cx| {
                    let result = session.update(cx, |session, cx| session.delete_preset(&name, cx));
                    if let Err(error) = result {
                        toasts.update(cx, |toasts, cx| toasts.toast(ToastKind::Error, error, cx));
                    }
                },
                cx,
            )
        });
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_dialog(question, window, cx);
        });
    }

    fn preset_menu(
        &self,
        name: &SharedString,
        read_only: bool,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entry =
            |label,
             key: &'static str,
             run: fn(&mut Self, &SharedString, &mut Window, &mut Context<Self>)| {
                let (panel, name) = (cx.entity(), name.clone());
                MenuEntry::new(label, move |window, cx| {
                    panel.update(cx, |panel, cx| run(panel, &name, window, cx));
                })
                .key(Some(key.into()))
            };
        let mut entries = vec![entry("Apply", "Enter", |panel, name, _, cx| {
            panel.apply_preset(name, cx)
        })];
        if !read_only {
            entries.push(entry("Rename…", "F2", Self::rename_preset));
            entries.push(entry("Delete…", "Delete", Self::delete_preset));
        }
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_menu(event.position, entries, window, cx);
        });
    }

    pub(super) fn presets(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let query = self.query(cx);
        let found = |name: &str| matching::words(&format!("Presets {name}"), &query);
        let listed: Vec<_> = self
            .model
            .presets
            .iter()
            .filter(|preset| {
                found(&format!(
                    "{} {}",
                    preset.name,
                    preset.pack.as_deref().unwrap_or("")
                ))
            })
            .collect();
        if self.edited_only || (listed.is_empty() && !found("")) {
            return None;
        }
        let theme = theme();
        let open = self.is_open(Control::Presets, cx);
        let note = |text: String| {
            div()
                .pl_2()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.faint)
                .child(text)
        };
        let mut notes = Vec::new();
        if open && listed.is_empty() {
            notes.push(note("No presets yet".to_owned()));
        }
        if open {
            let warnings = self.session.read(cx).preset_warnings();
            notes.extend(warnings.iter().cloned().map(note));
        }
        let amount = self.preset_amount(cx).filter(|_| open);
        let rows: Vec<_> = listed
            .into_iter()
            .filter(|_| open)
            .map(|preset| self.preset(preset, cx))
            .collect();
        let import = link("import-presets", "Import", ImportLightroomPresets, true);
        let save = command_button("save-preset", Icon::Plus, SavePreset, true);
        Some(
            section_box(open)
                .gap(px(3.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(self.title(Header::plain(Control::Presets, "Presets"), cx))
                        .child(import)
                        .child(save),
                )
                .children(notes)
                .children(rows)
                .children(amount),
        )
    }

    fn preset(&self, preset: &PresetEntry, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = theme();
        let (key, name) = (preset.key.clone(), preset.name.clone());
        let read_only = preset.pack.is_some();
        let sections = preset.sections.iter().map(|section| section.label());
        let mut sections = sections.collect::<Vec<_>>().join(", ");
        if preset.auto_tone {
            sections = format!("Auto tone first, then {sections}");
        }
        if let Some(pack) = &preset.pack {
            sections = format!("{sections} · from {pack}");
        }
        let applied = self.model.applied_preset.as_ref().map(|applied| &applied.0) == Some(&name);
        // Listed together with its focus.
        let focus = self.preset_focus.get(&key).cloned();
        let revealer = focus
            .clone()
            .map(|focus| self.focus_revealer(focus, false, cx));
        let [clicked, opened, renamed, deleted] = std::array::from_fn(|_| key.clone());
        div()
            .id(SharedString::from(format!("preset-{key}")))
            .role(Role::Button)
            .aria_label(format!("Apply preset {name}"))
            .key_context(CONTEXT)
            .when_some(focus, |row, focus| row.track_focus(&focus))
            .test_id(format!("preset:{key}"))
            .relative()
            .children(revealer)
            .flex()
            .items_center()
            .h(px(24.0))
            .px_2()
            .rounded(RADIUS)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(move |style| style.border_color(theme.accent))
            .bg(theme.element)
            .hover(move |style| style.bg(theme.hover))
            .cursor_pointer()
            .text_color(if applied { theme.text } else { theme.muted })
            .tooltip(tooltip(sections, None))
            .child(div().min_w_0().truncate().child(name))
            .children(preset.pack.clone().map(|pack| {
                // Where a read-only preset is from, after its name.
                div()
                    .ml_auto()
                    .pl_2()
                    .truncate()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.faint)
                    .child(pack)
            }))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.apply_preset(&clicked, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event, window, cx| {
                    this.preset_menu(&opened, read_only, event, window, cx);
                }),
            )
            // A pack's presets are read-only: there is nothing to rename or delete.
            .when(!read_only, |row| {
                row.on_action(cx.listener(move |this, _: &RenamePreset, window, cx| {
                    this.rename_preset(&renamed, window, cx);
                }))
                .on_action(cx.listener(
                    move |this, _: &DeletePreset, window, cx| {
                        this.delete_preset(&deleted, window, cx);
                    },
                ))
            })
    }

    /// How much of the preset applied last is used.
    fn preset_amount(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let control = Control::PresetAmount;
        let value = self.value(control, cx)?;
        let state = RowState {
            value,
            origin: 0.0,
            edited: true,
            effective: true,
        };
        let slider = self.slider(control)?;
        Some(self.slider_row(control, "preset-amount", slider, state, cx))
    }
}
