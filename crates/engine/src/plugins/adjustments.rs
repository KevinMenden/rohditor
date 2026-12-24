//! The plugin adjustments a frontend can offer, and the values their declared controls have in a
//! **Plugin edit**.

use std::collections::BTreeMap;

use rohditor_edit::{PluginEdit, PluginParamValue};
use rohditor_plugin::{AdjustmentContribution, Manifest, ParamKind, ParamSpec};

use super::PluginRegistry;

/// An adjustment of an installed plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginAdjustment {
    pub plugin_id: String,
    pub plugin_name: String,
    pub plugin_version: String,
    /// Its label and declared controls.
    pub contribution: AdjustmentContribution,
}

impl PluginAdjustment {
    fn new(manifest: &Manifest, contribution: &AdjustmentContribution) -> Self {
        Self {
            plugin_id: manifest.id.clone(),
            plugin_name: manifest.name.clone(),
            plugin_version: manifest.version.clone(),
            contribution: contribution.clone(),
        }
    }

    /// A switched-on edit with every control at its default. `rohditor_edit::add_plugin_edit`
    /// gives it its instance id. The defaults are written out, so the photo keeps its look when
    /// another version of the plugin declares other ones.
    #[must_use]
    pub fn new_edit(&self) -> PluginEdit {
        PluginEdit {
            instance_id: String::new(),
            plugin_id: self.plugin_id.clone(),
            contribution: self.contribution.id.clone(),
            plugin_version: self.plugin_version.clone(),
            enabled: true,
            params: self.defaults(),
        }
    }

    /// Put every control of `edit` back to its default, as this version of the plugin declares
    /// them. Its place and its switch stay.
    pub fn reset(&self, edit: &mut PluginEdit) {
        edit.plugin_version.clone_from(&self.plugin_version);
        edit.params = self.defaults();
    }

    /// Whether a control of `edit` is not at its default.
    #[must_use]
    pub fn is_changed(&self, edit: &PluginEdit) -> bool {
        let mut params = self.contribution.params.iter();
        params.any(|param| param_value(edit, param) != default_value(param))
    }

    fn defaults(&self) -> BTreeMap<String, PluginParamValue> {
        let params = self.contribution.params.iter();
        params
            .map(|param| (param.id.clone(), default_value(param)))
            .collect()
    }
}

/// The value of `param` in `edit`; its default when the edit has none, or one of another kind.
#[must_use]
pub fn param_value(edit: &PluginEdit, param: &ParamSpec) -> PluginParamValue {
    match (&param.kind, edit.params.get(&param.id)) {
        (ParamKind::Slider(_), Some(value @ PluginParamValue::Number(_)))
        | (ParamKind::Toggle(_), Some(value @ PluginParamValue::Toggle(_)))
        | (ParamKind::Choice(_), Some(value @ PluginParamValue::Choice(_))) => *value,
        _ => default_value(param),
    }
}

/// The declared default of `param`.
#[must_use]
pub const fn default_value(param: &ParamSpec) -> PluginParamValue {
    match &param.kind {
        ParamKind::Slider(slider) => PluginParamValue::Number(slider.default),
        ParamKind::Toggle(toggle) => PluginParamValue::Toggle(toggle.default),
        ParamKind::Choice(choice) => PluginParamValue::Choice(choice.default),
    }
}

impl PluginRegistry {
    /// The adjustments of the running plugins, which can be added to a photo.
    #[must_use]
    pub fn adjustments(&self) -> Vec<PluginAdjustment> {
        let running = self.plugins().iter().filter_map(|installed| {
            installed.enabled_plugin()?;
            installed.manifest()
        });
        running
            .flat_map(|manifest| {
                let adjustments = manifest.adjustments.iter();
                adjustments.map(|contribution| PluginAdjustment::new(manifest, contribution))
            })
            .collect()
    }

    /// The adjustment that `edit` uses, also while its plugin is not running. `None` when the
    /// installed plugins do not have it.
    #[must_use]
    pub fn adjustment_of(&self, edit: &PluginEdit) -> Option<PluginAdjustment> {
        let manifest = self.get(&edit.plugin_id)?.manifest()?;
        let mut adjustments = manifest.adjustments.iter();
        let contribution = adjustments.find(|one| one.id == edit.contribution)?;
        Some(PluginAdjustment::new(manifest, contribution))
    }
}
