//! Checking a recipe's plugin adjustments against the installed plugins.
//!
//! A recipe can name a plugin that is not installed, turned off or of another version than the
//! one its adjustment was made with. That is never fatal and never changes the recipe: the
//! entries stay as they are, so the photo looks as edited once the plugin is back. The checks
//! here only say why the photo does not render as it was edited.

use std::fmt;

use rohditor_edit::{EditRecipe, PluginEdit};

use super::{PluginRegistry, PluginStatus};

/// Why a plugin adjustment of a recipe does not render as it was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginEditWarning {
    /// No plugin with this id is installed.
    Missing { plugin_id: String },
    /// Installed, but not running: turned off, unable to load, or off after a fault.
    Unavailable {
        plugin_id: String,
        status: PluginStatus,
    },
    /// The installed version is not the one the adjustment was made with.
    VersionMismatch {
        plugin_id: String,
        recipe_version: String,
        installed_version: String,
    },
}

impl fmt::Display for PluginEditWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing { plugin_id } => write!(
                f,
                "The plugin {plugin_id} is not installed; its adjustments are kept but not applied."
            ),
            Self::Unavailable { plugin_id, status } => {
                let why = match status {
                    PluginStatus::LoadError(reason) => format!("could not be loaded ({reason})"),
                    PluginStatus::RuntimeDisabled(reason) => format!("stopped ({reason})"),
                    PluginStatus::ConsentRequired(reason) => {
                        format!("needs capability acceptance ({reason})")
                    }
                    PluginStatus::Disabled | PluginStatus::Enabled => "is turned off".to_owned(),
                };
                write!(
                    f,
                    "The plugin {plugin_id} {why}; its adjustments are kept but not applied."
                )
            }
            Self::VersionMismatch {
                plugin_id,
                recipe_version,
                installed_version,
            } => write!(
                f,
                "The edits were made with {plugin_id} {recipe_version}, but {installed_version} is \
                 installed; they may look different."
            ),
        }
    }
}

impl PluginRegistry {
    /// Why the adjustment `edit` does not render as it was made; `None` when its plugin is
    /// installed in the same version and running. A switched-off adjustment is checked too.
    #[must_use]
    pub fn check_edit(&self, edit: &PluginEdit) -> Option<PluginEditWarning> {
        let plugin_id = edit.plugin_id.clone();
        let Some(installed) = self.get(&edit.plugin_id) else {
            return Some(PluginEditWarning::Missing { plugin_id });
        };
        if installed.enabled_plugin().is_none() {
            let status = installed.status();
            return Some(PluginEditWarning::Unavailable { plugin_id, status });
        }
        let installed_version = &installed.manifest()?.version;
        (installed_version != &edit.plugin_version).then(|| PluginEditWarning::VersionMismatch {
            plugin_id,
            recipe_version: edit.plugin_version.clone(),
            installed_version: installed_version.clone(),
        })
    }

    /// The warnings for the switched-on plugin adjustments of `recipe`, each said once, in
    /// recipe order. Switched-off ones are left out: they do not change the picture.
    #[must_use]
    pub fn check_recipe(&self, recipe: &EditRecipe) -> Vec<PluginEditWarning> {
        let mut warnings = Vec::new();
        for edit in recipe.plugins.iter().filter(|edit| edit.enabled) {
            if let Some(warning) = self.check_edit(edit)
                && !warnings.contains(&warning)
            {
                warnings.push(warning);
            }
        }
        warnings
    }
}
