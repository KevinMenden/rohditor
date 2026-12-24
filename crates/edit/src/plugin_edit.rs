//! Plugin adjustments stored in the recipe.
//!
//! A [`PluginEdit`] records one use of a plugin's `[[adjustment]]` **Plugin contribution**:
//! which plugin and contribution, the plugin version it was made with, whether it is on, and
//! its parameter values. The recipe keeps them in execution order.
//!
//! This crate knows nothing about plugin manifests or the plugin host, so the checks here are
//! the ones that hold without the plugin: well-formed ids, unique instances and finite numbers.
//! Whether a parameter exists and is in range is checked by the host when the adjustment runs.
//! An entry whose plugin is missing or has another version is kept as it is, so nothing is lost
//! when the photo is opened where that plugin is not installed.
//!
//! A `PluginEdit` refers to nothing else in the recipe, so a **Mask layer** can hold one later.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::EditError;

/// Longest id (instance, plugin, contribution or parameter) in bytes; the manifest's limit.
pub(crate) const MAX_ID_LEN: usize = 64;
/// Longest plugin version in bytes; the manifest's limit.
const MAX_VERSION_LEN: usize = 32;

/// The value of one declared control of a plugin adjustment.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginParamValue {
    /// A slider value.
    Number(f32),
    /// A toggle state.
    Toggle(bool),
    /// A zero-based index into a choice's options.
    Choice(u32),
}

/// One plugin adjustment in a recipe. See the module documentation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginEdit {
    /// Unique within the recipe, so the same adjustment can be used more than once.
    pub instance_id: String,
    /// The plugin's manifest `id`.
    pub plugin_id: String,
    /// The `id` of the plugin's `[[adjustment]]` contribution.
    pub contribution: String,
    /// The plugin's `version` the edit was made with.
    pub plugin_version: String,
    pub enabled: bool,
    /// Values by parameter id. Parameters left out take their declared defaults.
    #[serde(default)]
    pub params: BTreeMap<String, PluginParamValue>,
}

impl PluginEdit {
    /// Whether this is an edit of the same adjustment as `other` (the same instance of the same
    /// contribution), whatever the version, switch and values.
    #[must_use]
    pub fn is_instance_of_same(&self, other: &Self) -> bool {
        self.instance_id == other.instance_id
            && self.plugin_id == other.plugin_id
            && self.contribution == other.contribution
    }

    /// Check the ids, the version and the parameter values.
    pub fn validate(&self) -> Result<(), EditError> {
        check_id("plugins.instance_id", &self.instance_id)?;
        check_id("plugins.plugin_id", &self.plugin_id)?;
        check_id("plugins.contribution", &self.contribution)?;
        check_version(&self.plugin_version)?;
        for (id, value) in &self.params {
            check_id("plugins.params", id)?;
            if let PluginParamValue::Number(number) = value
                && !number.is_finite()
            {
                return Err(EditError {
                    field: "plugins.params",
                    reason: format!("parameter {id:?} is not a finite number"),
                });
            }
        }
        Ok(())
    }
}

/// Check every edit and that no two share an `instance_id`.
pub(crate) fn validate_plugin_edits(edits: &[PluginEdit]) -> Result<(), EditError> {
    let mut instances = BTreeSet::new();
    for edit in edits {
        edit.validate()?;
        if !instances.insert(edit.instance_id.as_str()) {
            return Err(EditError {
                field: "plugins.instance_id",
                reason: format!("instance {:?} is used twice", edit.instance_id),
            });
        }
    }
    Ok(())
}

/// The manifest's id rule: 1 to 64 bytes of lowercase ASCII letters, digits, `-`, `_` and `.`,
/// starting with a letter or digit.
fn check_id(field: &'static str, id: &str) -> Result<(), EditError> {
    let starts_well = id
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let allowed = id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'));
    if starts_well && allowed && id.len() <= MAX_ID_LEN {
        return Ok(());
    }
    Err(EditError {
        field,
        reason: format!(
            "{id:?} must be 1 to {MAX_ID_LEN} lowercase letters, digits, '-', '_' or '.', \
             starting with a letter or digit"
        ),
    })
}

/// The manifest's version rule: 1 to 32 printable ASCII characters.
fn check_version(version: &str) -> Result<(), EditError> {
    if !version.is_empty()
        && version.len() <= MAX_VERSION_LEN
        && version.bytes().all(|b| b.is_ascii_graphic())
    {
        return Ok(());
    }
    Err(EditError {
        field: "plugins.plugin_version",
        reason: format!("{version:?} must be 1 to {MAX_VERSION_LEN} printable ASCII characters"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EDIT_RECIPE_SCHEMA_VERSION, EditRecipe};

    fn edit(instance_id: &str) -> PluginEdit {
        PluginEdit {
            instance_id: instance_id.to_owned(),
            plugin_id: "bw.mixer".to_owned(),
            contribution: "mixer".to_owned(),
            plugin_version: "1.2.0".to_owned(),
            enabled: true,
            params: BTreeMap::from([
                ("red".to_owned(), PluginParamValue::Number(0.4)),
                ("invert".to_owned(), PluginParamValue::Toggle(true)),
                ("filter".to_owned(), PluginParamValue::Choice(2)),
            ]),
        }
    }

    fn with_plugins(plugins: Vec<PluginEdit>) -> EditRecipe {
        EditRecipe {
            plugins,
            ..EditRecipe::default()
        }
    }

    #[test]
    fn plugin_edits_round_trip_in_order_with_every_value_kind() {
        let mut recipe = with_plugins(vec![edit("second"), edit("first")]);
        recipe.plugins[1].enabled = false;
        let json = serde_json::to_string(&recipe).expect("serialize");
        assert!(json.contains(r#""red":{"number":0.4}"#), "{json}");
        assert!(json.contains(r#""invert":{"toggle":true}"#), "{json}");
        assert!(json.contains(r#""filter":{"choice":2}"#), "{json}");
        let loaded: EditRecipe = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(loaded, recipe);
        assert_eq!(loaded.plugins[0].instance_id, "second");
    }

    #[test]
    fn recipes_before_plugins_load_with_none() {
        let json = format!(
            r#"{{"schema_version": {}, "light": {{}}, "color": {{}}, "geometry": {{}}}}"#,
            EDIT_RECIPE_SCHEMA_VERSION - 1
        );
        let recipe: EditRecipe = serde_json::from_str(&json).expect("previous schema");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert!(recipe.plugins.is_empty());
        // So does one of the oldest supported schemas.
        let legacy: EditRecipe =
            serde_json::from_str(r#"{"schema_version": 1, "exposure_ev": 0.5}"#).expect("schema 1");
        assert!(legacy.plugins.is_empty());
    }

    #[test]
    fn an_edit_without_params_takes_the_defaults() {
        let json = r#"{"instance_id":"a","plugin_id":"p","contribution":"c",
            "plugin_version":"1","enabled":true}"#;
        let edit: PluginEdit = serde_json::from_str(json).expect("deserialize");
        assert!(edit.params.is_empty());
        assert!(edit.validate().is_ok());
    }

    #[test]
    fn instance_ids_must_be_unique() {
        let mut recipe = with_plugins(vec![edit("one"), edit("two")]);
        assert!(recipe.validate().is_ok());
        recipe.plugins[1].instance_id = "one".to_owned();
        let error = recipe.validate().expect_err("duplicate instance");
        assert_eq!(error.field, "plugins.instance_id");
        // The same instance id is refused even for another plugin.
        recipe.plugins[1].plugin_id = "other".to_owned();
        assert!(recipe.validate().is_err());
    }

    #[test]
    fn ids_versions_and_numbers_are_checked() {
        type Change = fn(&mut PluginEdit);
        let cases: [(&str, Change); 9] = [
            ("plugins.instance_id", |edit| edit.instance_id.clear()),
            ("plugins.instance_id", |edit| edit.instance_id = "A".into()),
            ("plugins.plugin_id", |edit| edit.plugin_id = "-p".into()),
            ("plugins.contribution", |edit| {
                edit.contribution = "c".repeat(MAX_ID_LEN + 1)
            }),
            ("plugins.plugin_version", |edit| edit.plugin_version.clear()),
            ("plugins.plugin_version", |edit| {
                edit.plugin_version = "1 0".into()
            }),
            ("plugins.params", |edit| {
                edit.params
                    .insert("Gain".into(), PluginParamValue::Toggle(true));
            }),
            ("plugins.params", |edit| {
                edit.params
                    .insert("gain".into(), PluginParamValue::Number(f32::NAN));
            }),
            ("plugins.params", |edit| {
                edit.params
                    .insert("gain".into(), PluginParamValue::Number(f32::INFINITY));
            }),
        ];
        for (field, change) in cases {
            let mut bad = edit("a");
            change(&mut bad);
            assert_eq!(bad.validate().expect_err(field).field, field, "{bad:?}");
        }
        // The longest id and version are fine.
        let mut longest = edit(&"i".repeat(MAX_ID_LEN));
        longest.plugin_version = "v".repeat(MAX_VERSION_LEN);
        assert!(longest.validate().is_ok());
    }

    #[test]
    fn an_invalid_plugin_edit_makes_the_sidecar_recipe_invalid() {
        let recipe = with_plugins(vec![edit("a")]);
        let json = serde_json::to_string(&recipe)
            .expect("serialize")
            .replace(r#""plugin_id":"bw.mixer""#, r#""plugin_id":"""#);
        assert!(serde_json::from_str::<EditRecipe>(&json).is_err());
    }
}
