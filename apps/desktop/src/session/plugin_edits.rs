//! The plugin adjustments of the open photo.

use gpui::Context;
use rohditor_edit::{
    PluginEdit, PluginMove, PluginParamValue, add_plugin_edit, change_plugin_edit,
    move_plugin_edit, remove_plugin_edit,
};
use rohditor_engine::plugins::{PluginAdjustment, PluginEditWarning};

use super::{EditPhase, Session};

/// A plugin edit of the photo with what is known about its plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct UsedPlugin {
    pub edit: PluginEdit,
    /// `None` when the installed plugins do not have it.
    pub adjustment: Option<PluginAdjustment>,
    /// Why the edit does not render as it was made.
    pub warning: Option<PluginEditWarning>,
}

impl Session {
    /// The plugin edits of the open photo, in the order they run.
    pub fn used_plugins(&self) -> Vec<UsedPlugin> {
        let Some(document) = self.document() else {
            return Vec::new();
        };
        let edits = document.edits.recipe().plugins.iter();
        edits
            .map(|edit| UsedPlugin {
                edit: edit.clone(),
                adjustment: self.plugins().adjustment_of(edit),
                warning: self.plugins().check_edit(edit),
            })
            .collect()
    }

    /// Run `adjustment` on the photo after its other plugin edits. Returns the instance id of the
    /// new edit.
    pub fn add_plugin_edit(
        &mut self,
        adjustment: &PluginAdjustment,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.change_recipe(
            |recipe, _| add_plugin_edit(recipe, adjustment.new_edit()),
            cx,
        );
        let added = self.document()?.edits.recipe().plugins.last()?;
        Some(added.instance_id.clone())
    }

    /// Change a value of a plugin edit, as [`Self::set_parameter`].
    pub fn set_plugin_param(
        &mut self,
        instance_id: &str,
        param_id: &str,
        value: PluginParamValue,
        phase: EditPhase,
        cx: &mut Context<Self>,
    ) {
        if let Some(document) = self.document() {
            let next = change_plugin_edit(document.edits.recipe(), instance_id, |edit| {
                edit.params.insert(param_id.to_owned(), value);
            });
            self.edit(next, phase, false, cx);
        }
    }

    /// Switch a plugin edit on or off. It keeps its place and its values.
    pub fn switch_plugin_edit(&mut self, instance_id: &str, on: bool, cx: &mut Context<Self>) {
        self.change_recipe(
            |recipe, _| change_plugin_edit(recipe, instance_id, |edit| edit.enabled = on),
            cx,
        );
    }

    /// Put the values of a plugin edit back to the defaults of the installed plugin.
    pub fn reset_plugin_edit(&mut self, instance_id: &str, cx: &mut Context<Self>) {
        let used = self.used_plugins().into_iter();
        let mut adjustments = used.filter(|used| used.edit.instance_id == instance_id);
        let Some(adjustment) = adjustments.next().and_then(|used| used.adjustment) else {
            return;
        };
        self.change_recipe(
            |recipe, _| change_plugin_edit(recipe, instance_id, |edit| adjustment.reset(edit)),
            cx,
        );
    }

    /// Run a plugin edit one place earlier or later.
    pub fn move_plugin_edit(&mut self, instance_id: &str, to: PluginMove, cx: &mut Context<Self>) {
        self.change_recipe(|recipe, _| move_plugin_edit(recipe, instance_id, to), cx);
    }

    /// Take a plugin edit off the photo.
    pub fn remove_plugin_edit(&mut self, instance_id: &str, cx: &mut Context<Self>) {
        self.change_recipe(|recipe, _| remove_plugin_edit(recipe, instance_id), cx);
    }
}
