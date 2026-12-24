//! The Plugins group: a section for each plugin edit of the photo, in the order they run, with
//! the controls the plugin declares.

use gpui::{Context, Div, IntoElement, Role, SharedString, Stateful, Window, div, prelude::*, px};
use rohditor_edit::{ParameterRange, PluginEdit, PluginMove, PluginParamValue};
use rohditor_engine::plugins::{PluginAdjustment, PluginEditWarning, default_value, param_value};
use rohditor_plugin::{ChoiceSpec, ParamKind, ParamSpec, SliderSpec};

use super::DevelopPanel;
use super::control::Control;
use super::section::section_box;
use crate::assets::Icon;
use crate::panels::adjustments::GroupId;
use crate::panels::controls::{
    ControlPanel as _, FocusControls as _, Gestures as _, Header, ResetValue, RowState,
    SectionHeaders as _, Slider, SliderRows as _,
};
use crate::session::{EditPhase, Session, UsedPlugin};
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::button::icon_button;
use crate::ui::dropdown::dropdown;
use crate::ui::menu::MenuEntry;
use crate::ui::slider::Format;
use crate::ui::test_id::TestId as _;
use crate::ui::toggle::{switch, toggle};
use crate::ui::tooltip::tooltip;

const ADD: &str = "Add adjustment";

/// Stands for the instance id of a plugin edit in [`Control`], which is copied around. It stays
/// the same while the edits are reordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PluginKey(usize);

/// The instance ids seen so far; a [`PluginKey`] is an index into them.
#[derive(Default)]
pub(super) struct PluginKeys(Vec<String>);

impl PluginKeys {
    fn get(&self, instance_id: &str) -> Option<PluginKey> {
        let mut known = self.0.iter();
        known.position(|id| id == instance_id).map(PluginKey)
    }

    fn get_or_add(&mut self, instance_id: &str) -> PluginKey {
        self.get(instance_id).unwrap_or_else(|| {
            self.0.push(instance_id.to_owned());
            PluginKey(self.0.len() - 1)
        })
    }

    fn instance_id(&self, key: PluginKey) -> &str {
        &self.0[key.0]
    }
}

/// A declared control of a plugin edit.
struct ParamRow<'a> {
    control: Control,
    /// For the element's name.
    id: String,
    edit: &'a PluginEdit,
    param: &'a ParamSpec,
}

impl ParamRow<'_> {
    /// Sets the value of a switch or a choice, as one undo step.
    fn setter(
        &self,
    ) -> impl Fn(PluginParamValue, &mut Session, &mut Context<Session>) + Clone + use<> {
        let (instance_id, param_id) = (self.edit.instance_id.clone(), self.param.id.clone());
        move |value, session, cx| {
            session.set_plugin_param(&instance_id, &param_id, value, EditPhase::Finished, cx);
        }
    }
}

/// How the panel shows a declared slider.
fn declared_slider(label: &str, slider: &SliderSpec) -> Slider {
    Slider {
        label: label.to_owned().into(),
        format: Format::Step(slider.step),
        range: ParameterRange {
            minimum: slider.min,
            maximum: slider.max,
            neutral: slider.default,
        },
        ramp: None,
    }
}

/// `value` on the grid of the slider's steps, which its default and its end can be beside.
fn on_grid(slider: &Slider, value: f32) -> f32 {
    let range = slider.range;
    if value == range.neutral || value >= range.maximum {
        value
    } else {
        slider.format.stepped(range, value, 0)
    }
}

/// Whether the edit changes the photo.
fn is_applied(used: &UsedPlugin) -> bool {
    used.edit.enabled
        && matches!(
            used.warning,
            None | Some(PluginEditWarning::VersionMismatch { .. })
        )
}

/// Whether there is something to reset: a value, or edits made for another version.
fn is_resettable(used: &UsedPlugin) -> bool {
    let other_version = matches!(
        used.warning,
        Some(PluginEditWarning::VersionMismatch { .. } | PluginEditWarning::Incompatible { .. })
    );
    let adjustment = used.adjustment.as_ref();
    adjustment.is_some_and(|adjustment| other_version || adjustment.is_changed(&used.edit))
}

/// The plugin's name for the adjustment, or its id when the plugin is not there to tell.
fn title(used: &UsedPlugin) -> SharedString {
    let adjustment = used.adjustment.as_ref();
    let label = adjustment.map(|adjustment| &adjustment.contribution.label);
    label.unwrap_or(&used.edit.contribution).clone().into()
}

/// The names in the Add menu, with the plugin's where several have the same.
fn menu_labels(available: &[PluginAdjustment]) -> Vec<String> {
    let labels = || available.iter().map(|one| &one.contribution.label);
    let named = available.iter().zip(labels());
    named
        .map(|(adjustment, label)| {
            if labels().filter(|other| *other == label).count() > 1 {
                format!("{label} ({})", adjustment.plugin_name)
            } else {
                label.clone()
            }
        })
        .collect()
}

impl DevelopPanel {
    /// The controls of the photo's plugin edits can have the focus.
    pub(super) fn list_plugin_controls(&mut self, cx: &mut Context<Self>) {
        for used in &self.model.plugins {
            let key = self.plugin_keys.get_or_add(&used.edit.instance_id);
            let adjustment = used.adjustment.as_ref();
            let params = adjustment.map_or(0, |one| one.contribution.params.len());
            let params = (0..params).map(|index| Control::PluginParam(key, index));
            let controls = std::iter::once(Control::PluginSection(key)).chain(params);
            self.controls.focus.add(controls, cx);
        }
    }

    fn used_plugin(&self, key: PluginKey) -> Option<&UsedPlugin> {
        let instance_id = self.plugin_keys.instance_id(key);
        let mut used = self.model.plugins.iter();
        used.find(|used| used.edit.instance_id == instance_id)
    }

    fn plugin_param(&self, key: PluginKey, index: usize) -> Option<&ParamSpec> {
        let adjustment = self.used_plugin(key)?.adjustment.as_ref()?;
        adjustment.contribution.params.get(index)
    }

    pub(super) fn plugin_slider(&self, key: PluginKey, index: usize) -> Option<Slider> {
        let param = self.plugin_param(key, index)?;
        match &param.kind {
            ParamKind::Slider(slider) => Some(declared_slider(&param.label, slider)),
            ParamKind::Toggle(_) | ParamKind::Choice(_) => None,
        }
    }

    /// The value of a slider in the photo's recipe.
    pub(super) fn plugin_slider_value(
        &self,
        key: PluginKey,
        index: usize,
        cx: &gpui::App,
    ) -> Option<f32> {
        let param = self.plugin_param(key, index)?;
        let instance_id = self.plugin_keys.instance_id(key);
        let document = self.session.read(cx).document()?;
        let mut edits = document.edits.recipe().plugins.iter();
        let edit = edits.find(|edit| edit.instance_id == instance_id)?;
        match param_value(edit, param) {
            PluginParamValue::Number(number) => Some(number),
            PluginParamValue::Toggle(_) | PluginParamValue::Choice(_) => None,
        }
    }

    pub(super) fn set_plugin_slider(
        &mut self,
        key: PluginKey,
        index: usize,
        value: f32,
        phase: EditPhase,
        cx: &mut Context<Self>,
    ) {
        let (Some(param), Some(slider)) = (
            self.plugin_param(key, index),
            self.plugin_slider(key, index),
        ) else {
            return;
        };
        let value = PluginParamValue::Number(on_grid(&slider, value));
        let instance_id = self.plugin_keys.instance_id(key);
        self.session.update(cx, |session, cx| {
            session.set_plugin_param(instance_id, &param.id, value, phase, cx);
        });
    }

    fn reset_plugin(&mut self, key: PluginKey, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_typing_in_plugin(key, window, cx);
        let instance_id = self.plugin_keys.instance_id(key).to_owned();
        self.choose(
            |session, cx| session.reset_plugin_edit(&instance_id, cx),
            cx,
        );
    }

    fn remove_plugin(&mut self, key: PluginKey, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_typing_in_plugin(key, window, cx);
        let instance_id = self.plugin_keys.instance_id(key).to_owned();
        self.choose(
            |session, cx| session.remove_plugin_edit(&instance_id, cx),
            cx,
        );
    }

    /// What is being typed must not be applied after its edit is reset or gone.
    fn stop_typing_in_plugin(
        &mut self,
        key: PluginKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.controls.typed(), Some(Control::PluginParam(typed, _)) if typed == key) {
            self.stop_typing(false, window, cx);
        }
    }

    /// The group, or `None` without a plugin adjustment to show or add, or when the filter hides
    /// all of them.
    pub(super) fn plugin_group(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let edits = self.model.plugins.len();
        let mut sections: Vec<_> = (0..edits)
            .filter_map(|index| self.plugin_section(index, cx))
            .map(IntoElement::into_any_element)
            .collect();
        let group = GroupId::Plugins;
        let offered = !self.model.plugin_adjustments.is_empty()
            && !self.edited_only
            && self.finds_text(&format!("{} {ADD}", group.title()), cx);
        if offered {
            sections.push(self.add_plugin_row(cx).into_any_element());
        }
        // The sections tell it themselves while they are listed.
        let open = self.is_open(Control::Group(group), cx);
        let title = self.plain_group_title(group, edits > 0 && !open, cx);
        self.titled(group, title, sections, cx)
    }

    /// The section of the plugin edit that runs at `index`.
    fn plugin_section(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let used = &self.model.plugins[index];
        let key = self.plugin_keys.get(&used.edit.instance_id)?;
        let adjustment = used.adjustment.as_ref();
        let title = title(used);
        let plugin = adjustment.map_or(&used.edit.plugin_id, |one| &one.plugin_name);
        let name = format!("{} {plugin} {title}", GroupId::Plugins.title());
        let params = adjustment.map_or(&[][..], |one| &one.contribution.params);
        let shown: Vec<_> = params
            .iter()
            .enumerate()
            .filter(|(index, param)| {
                let control = Some(Control::PluginParam(key, *index));
                // A slider must not vanish while it is changed.
                let active = self.controls.dragged() == control || self.controls.typed() == control;
                let changed = param_value(&used.edit, param) != default_value(param);
                active
                    || ((!self.edited_only || changed)
                        && self.finds_text(&format!("{name} {}", param.label), cx))
            })
            .collect();
        // An edit changes the photo with every value at its default, so "Edited only" lists it.
        if shown.is_empty() && !self.finds_text(&name, cx) {
            return None;
        }
        let open = self.is_open(Control::PluginSection(key), cx);
        let rows: Vec<_> = shown
            .into_iter()
            .filter(|_| open)
            .map(|(index, param)| self.plugin_row(used, key, index, param, cx))
            .collect();
        // Also while the section is closed: the photo does not look as edited.
        let warning = used.warning.as_ref().map(|warning| {
            div()
                .test_id(format!("plugin-warning:{}", used.edit.instance_id))
                .pl_2()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme().warning)
                .child(warning.to_string())
        });
        Some(
            section_box(open)
                .id(SharedString::from(format!(
                    "plugin-edit:{}",
                    used.edit.instance_id
                )))
                .role(Role::Group)
                .aria_label(title.clone())
                .gap(px(3.0))
                .child(self.plugin_header(index, key, title, cx))
                .children(warning)
                .children(rows),
        )
    }

    /// The title with what acts on the edit as a whole.
    fn plugin_header(
        &self,
        index: usize,
        key: PluginKey,
        title: SharedString,
        cx: &mut Context<Self>,
    ) -> Div {
        let used = &self.model.plugins[index];
        let instance_id = &used.edit.instance_id;
        let header = Header {
            control: Control::PluginSection(key),
            title: title.clone(),
            id: format!("plugin:{instance_id}").into(),
            changed: is_resettable(used),
        };
        let reset = self.reset_button(
            &header,
            move |this, window, cx| this.reset_plugin(key, window, cx),
            cx,
        );
        let source = used
            .adjustment
            .as_ref()
            .map(|adjustment| format!("{} {}", adjustment.plugin_name, adjustment.plugin_version));
        let heading = self
            .title(header, cx)
            .when_some(source, |heading, source| {
                heading.tooltip(tooltip(source, None))
            })
            .on_action(cx.listener(move |this, _: &ResetValue, window, cx| {
                this.reset_plugin(key, window, cx);
            }));
        let last = self.model.plugins.len() - 1;
        let moves = [
            (PluginMove::Earlier, Icon::ArrowUp, "earlier", index > 0),
            (PluginMove::Later, Icon::ArrowDown, "later", index < last),
        ];
        let moves = moves
            .into_iter()
            .filter(|_| last > 0)
            .map(|(to, glyph, name, enabled)| {
                let moved = instance_id.clone();
                icon_button(
                    format!("plugin-{name}:{instance_id}"),
                    glyph,
                    format!("Run {title} {name}"),
                    enabled,
                    cx.listener(move |this, _, _, cx| {
                        this.choose(|session, cx| session.move_plugin_edit(&moved, to, cx), cx);
                    }),
                )
            });
        let moves: Vec<_> = moves.collect();
        let remove = icon_button(
            format!("remove-plugin-edit:{instance_id}"),
            Icon::Close,
            format!("Remove {title}"),
            true,
            cx.listener(move |this, _, window, cx| this.remove_plugin(key, window, cx)),
        );
        let (panel, switched, on) = (cx.entity(), instance_id.clone(), used.edit.enabled);
        let switch = switch(
            format!("plugin-edit:{instance_id}"),
            format!("Apply {title}"),
            on,
            move |_, cx| {
                panel.update(cx, |panel, cx| {
                    panel.choose(
                        |session, cx| session.switch_plugin_edit(&switched, !on, cx),
                        cx,
                    );
                });
            },
        );
        div()
            .flex()
            .items_center()
            .child(heading)
            .children(reset)
            .children(moves)
            .child(remove)
            .child(switch.flex_none().ml_1())
    }

    fn plugin_row(
        &self,
        used: &UsedPlugin,
        key: PluginKey,
        index: usize,
        param: &ParamSpec,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let row = ParamRow {
            control: Control::PluginParam(key, index),
            id: format!("plugin:{}:{}", used.edit.instance_id, param.id),
            edit: &used.edit,
            param,
        };
        let applied = is_applied(used);
        match (&param.kind, param_value(&used.edit, param)) {
            (ParamKind::Slider(slider), PluginParamValue::Number(value)) => {
                let state = RowState {
                    value,
                    origin: slider.default,
                    edited: value != slider.default,
                    effective: applied,
                };
                let slider = declared_slider(&param.label, slider);
                self.slider_row(row.control, &row.id, slider, state, cx)
                    .into_any_element()
            }
            (ParamKind::Toggle(_), PluginParamValue::Toggle(on)) => self
                .plugin_toggle(&row, on, cx)
                .when(!applied, |row| row.opacity(0.5))
                .into_any_element(),
            (ParamKind::Choice(choice), PluginParamValue::Choice(current)) => self
                .plugin_choice(&row, choice, current, cx)
                .when(!applied, |row| row.opacity(0.5))
                .into_any_element(),
            // `param_value` has the kind of its control.
            _ => div().into_any_element(),
        }
    }

    fn plugin_toggle(&self, row: &ParamRow, on: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let (panel, set) = (cx.entity(), row.setter());
        toggle(row.id.clone(), row.param.label.clone(), on, move |_, cx| {
            let value = PluginParamValue::Toggle(!on);
            panel.update(cx, |panel, cx| {
                panel.choose(|session, cx| set(value, session, cx), cx);
            });
        })
        .track_focus(self.controls.focus.control(row.control))
        .relative()
        .pl_2()
        .child(self.revealer(row.control, cx))
    }

    fn plugin_choice(
        &self,
        row: &ParamRow,
        choice: &ChoiceSpec,
        current: u32,
        cx: &mut Context<Self>,
    ) -> Div {
        let options = choice.options.clone();
        // Another version of the plugin can have had more options.
        let shown = options.get(current as usize).cloned();
        let shown = shown.unwrap_or_else(|| "Unknown".to_owned());
        let (panel, set) = (cx.entity(), row.setter());
        let list = dropdown(
            row.id.clone(),
            row.param.label.clone(),
            shown,
            self.overlays.clone(),
            move |_, cx| {
                panel.update(cx, |panel, cx| {
                    let options = (0_u32..).zip(&options);
                    options
                        .map(|(index, option)| {
                            let set = set.clone();
                            panel.entry(option.clone(), index == current, cx, move |session, cx| {
                                set(PluginParamValue::Choice(index), session, cx);
                            })
                        })
                        .collect()
                })
            },
        );
        let label = row.param.label.clone();
        self.dropdown_row(row.control, label, current != choice.default, list, cx)
    }

    /// Adds an adjustment of an installed plugin, also one that the photo already uses.
    fn add_plugin_row(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let available = self.model.plugin_adjustments.clone();
        let panel = cx.entity();
        let control = Control::AddPlugin;
        let menu = dropdown(
            "add-plugin-adjustment",
            "Add a plugin adjustment",
            ADD,
            self.overlays.clone(),
            move |_, _| {
                let named = menu_labels(&available).into_iter().zip(&available);
                named
                    .map(|(label, adjustment)| {
                        let (panel, adjustment) = (panel.clone(), adjustment.clone());
                        MenuEntry::new(label, move |_, cx| {
                            panel.update(cx, |panel, cx| panel.add_plugin(&adjustment, cx));
                        })
                    })
                    .collect()
            },
        );
        div().flex().px_2().py_1().child(
            menu.min_w_0()
                .text_color(theme().muted)
                .track_focus(self.controls.focus.control(control))
                .child(self.revealer(control, cx)),
        )
    }

    fn add_plugin(&mut self, adjustment: &PluginAdjustment, cx: &mut Context<Self>) {
        self.finish_nudge(cx);
        let session = self.session.clone();
        let added = session.update(cx, |session, cx| session.add_plugin_edit(adjustment, cx));
        if let Some(instance_id) = added {
            // The section of an earlier edit with this id can have been closed.
            let key = self.plugin_keys.get_or_add(&instance_id);
            self.expand(Control::PluginSection(key));
        }
    }
}

#[cfg(test)]
mod tests {
    use rohditor_plugin::Manifest;

    use super::*;

    #[test]
    fn values_follow_the_steps_but_reach_the_default_and_the_end() {
        let slider = SliderSpec {
            min: -2.0,
            max: 3.005,
            step: 0.01,
            default: 0.2627,
        };
        let slider = declared_slider("Red", &slider);
        assert_eq!(on_grid(&slider, 0.5049), 0.5);
        assert_eq!(on_grid(&slider, 0.2627), 0.2627);
        assert_eq!(on_grid(&slider, 3.005), 3.005);
    }

    #[test]
    fn the_menu_tells_adjustments_of_the_same_name_apart() {
        let adjustment = |plugin: &str, label: &str| {
            let manifest = format!(
                "id = \"p\"\nname = \"{plugin}\"\nversion = \"1\"\napi_version = \"0.1\"\n\
                 [[adjustment]]\nid = \"a\"\nlabel = \"{label}\"\nstage = \"rendered\"\n"
            );
            let manifest = Manifest::parse(&manifest).expect("a valid manifest");
            PluginAdjustment {
                plugin_id: manifest.id.clone(),
                plugin_name: manifest.name.clone(),
                plugin_version: manifest.version.clone(),
                contribution: manifest.adjustments[0].clone(),
            }
        };
        let available = [
            adjustment("One", "Mixer"),
            adjustment("Two", "Mixer"),
            adjustment("Two", "Glow"),
        ];
        assert_eq!(
            menu_labels(&available),
            ["Mixer (One)", "Mixer (Two)", "Glow"]
        );
    }
}
