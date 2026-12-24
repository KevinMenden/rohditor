//! `develop --plugin`: turning `ID[/ADJUSTMENT][:KEY=VALUE,...]` into **Plugin edits**.
//!
//! The recipe keeps a plugin edit that cannot run, but one asked for on the command line must
//! run, so an unknown plugin, adjustment or control and a value out of range are errors here.

use std::collections::BTreeMap;
use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use rohditor_edit::{EditRecipe, PluginEdit, PluginParamValue};
use rohditor_engine::plugins::PluginRegistry;
use rohditor_plugin::{AdjustmentContribution, Manifest, ParamKind};

use crate::cli::plugin::describe_status;

/// One `--plugin` option as typed. Its names and values are checked against the plugin's
/// manifest by [`append`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::cli) struct PluginRequest {
    plugin_id: String,
    /// The id of the **Plugin contribution**; may be left out when the plugin has only one.
    adjustment: Option<String>,
    values: BTreeMap<String, String>,
}

impl FromStr for PluginRequest {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (target, assignments) = match text.split_once(':') {
            Some((target, assignments)) => (target, Some(assignments)),
            None => (text, None),
        };
        let (plugin_id, adjustment) = match target.split_once('/') {
            Some((plugin_id, adjustment)) => (plugin_id, Some(adjustment.to_owned())),
            None => (target, None),
        };
        if plugin_id.is_empty() {
            return Err("expected ID[/ADJUSTMENT][:KEY=VALUE,...]".to_owned());
        }
        let mut values = BTreeMap::new();
        for assignment in assignments.into_iter().flat_map(|list| list.split(',')) {
            let (key, value) = assignment
                .split_once('=')
                .ok_or_else(|| format!("expected KEY=VALUE instead of {assignment:?}"))?;
            let key = key.trim();
            if values
                .insert(key.to_owned(), value.trim().to_owned())
                .is_some()
            {
                return Err(format!("{key:?} is set twice"));
            }
        }
        Ok(Self {
            plugin_id: plugin_id.to_owned(),
            adjustment,
            values,
        })
    }
}

/// Add the `requests` to `recipe`, after the plugin edits it already has.
pub(super) fn append(
    recipe: &mut EditRecipe,
    requests: &[PluginRequest],
    plugins: &PluginRegistry,
) -> Result<()> {
    for request in requests {
        let edit = plugin_edit(request, free_instance_id(recipe), plugins)
            .with_context(|| format!("could not apply --plugin {}", request.plugin_id))?;
        recipe.plugins.push(edit);
    }
    recipe
        .validate()
        .context("could not validate the development recipe")
}

/// `cli-1`, `cli-2` and so on: the first that `recipe` does not use yet.
fn free_instance_id(recipe: &EditRecipe) -> String {
    let mut number = 1;
    loop {
        let id = format!("cli-{number}");
        if recipe.plugins.iter().all(|edit| edit.instance_id != id) {
            return id;
        }
        number += 1;
    }
}

fn plugin_edit(
    request: &PluginRequest,
    instance_id: String,
    plugins: &PluginRegistry,
) -> Result<PluginEdit> {
    let installed = plugins.get(&request.plugin_id).with_context(|| {
        plugins.dir().map_or_else(
            || "there is no plugins folder".to_owned(),
            |dir| format!("no such plugin in {}", dir.display()),
        )
    })?;
    let manifest = installed
        .manifest()
        .ok_or_else(|| anyhow!(describe_status(&installed.status())))?;
    let adjustment = find_adjustment(manifest, request.adjustment.as_deref())?;
    if installed.enabled_plugin().is_none() {
        bail!(describe_status(&installed.status()));
    }
    let params = request
        .values
        .iter()
        .map(|(id, text)| Ok((id.clone(), param_value(adjustment, id, text)?)))
        .collect::<Result<_>>()?;
    Ok(PluginEdit {
        instance_id,
        plugin_id: manifest.id.clone(),
        contribution: adjustment.id.clone(),
        plugin_version: manifest.version.clone(),
        enabled: true,
        params,
    })
}

/// The adjustment called `id`, or the only one when none is named.
fn find_adjustment<'a>(
    manifest: &'a Manifest,
    id: Option<&str>,
) -> Result<&'a AdjustmentContribution> {
    let known = || id_list(manifest.adjustments.iter().map(|adjustment| &adjustment.id));
    match (id, manifest.adjustments.as_slice()) {
        (_, []) => bail!("the plugin has no adjustments"),
        (Some(id), _) => manifest
            .adjustment(id)
            .with_context(|| format!("no adjustment {id:?}; it has {}", known())),
        (None, [only]) => Ok(only),
        (None, _) => bail!(
            "name one of its adjustments as {}/ADJUSTMENT: {}",
            manifest.id,
            known()
        ),
    }
}

/// Read `text` as a value of the control `id`.
fn param_value(
    adjustment: &AdjustmentContribution,
    id: &str,
    text: &str,
) -> Result<PluginParamValue> {
    let spec = adjustment.param(id).with_context(|| {
        let known = id_list(adjustment.params.iter().map(|param| &param.id));
        format!("{} has no control {id:?}; it has {known}", adjustment.id)
    })?;
    match &spec.kind {
        ParamKind::Slider(slider) => text
            .parse()
            .ok()
            .filter(|number| (slider.min..=slider.max).contains(number))
            .map(PluginParamValue::Number)
            .with_context(|| {
                let (min, max) = (slider.min, slider.max);
                format!("{id} must be a number from {min} to {max}, not {text:?}")
            }),
        ParamKind::Toggle(_) => text
            .parse()
            .map(PluginParamValue::Toggle)
            .map_err(|_| anyhow!("{id} must be true or false, not {text:?}")),
        ParamKind::Choice(choice) => choice
            .options
            .iter()
            .position(|option| option.eq_ignore_ascii_case(text))
            .or_else(|| text.parse().ok())
            .filter(|&index| index < choice.options.len())
            .and_then(|index| u32::try_from(index).ok())
            .map(PluginParamValue::Choice)
            .with_context(|| {
                let options = choice.options.join(", ");
                format!("{id} must be one of {options}, not {text:?}")
            }),
    }
}

fn id_list<'a>(ids: impl Iterator<Item = &'a String>) -> String {
    ids.map(String::as_str).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use rohditor_engine::settings::AppSettings;

    use super::*;

    const MANIFEST: &str = r#"
id = "p"
name = "P"
version = "1"
api_version = "0.1"

[[adjustment]]
id = "a"
label = "A"
stage = "rendered"

[[adjustment.param]]
id = "gain"
label = "Gain"
kind = "slider"
min = -1.0
max = 4.0
step = 0.1
default = 1.0

[[adjustment.param]]
id = "on"
label = "On"
kind = "toggle"

[[adjustment.param]]
id = "mode"
label = "Mode"
kind = "choice"
options = ["Soft", "Hard", "0"]
"#;

    fn request(text: &str) -> PluginRequest {
        text.parse().expect("valid --plugin")
    }

    #[test]
    fn requests_are_split_into_plugin_adjustment_and_values() {
        assert_eq!(
            request("some.plugin/mix:red=-0.5, mode=Very soft"),
            PluginRequest {
                plugin_id: "some.plugin".to_owned(),
                adjustment: Some("mix".to_owned()),
                values: [("red", "-0.5"), ("mode", "Very soft")]
                    .map(|(key, value)| (key.to_owned(), value.to_owned()))
                    .into(),
            }
        );
        assert_eq!(request("some.plugin").values, BTreeMap::new());
        for bad in ["", ":red=1", "p:", "p:red", "p:red=1,red=2"] {
            assert!(bad.parse::<PluginRequest>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn values_are_read_as_the_kind_of_their_control() {
        let manifest = Manifest::parse(MANIFEST).expect("manifest");
        let value = |id, text| param_value(&manifest.adjustments[0], id, text);
        for (id, text, expected) in [
            ("gain", "-0.5", PluginParamValue::Number(-0.5)),
            ("on", "true", PluginParamValue::Toggle(true)),
            ("mode", "hard", PluginParamValue::Choice(1)),
            ("mode", "1", PluginParamValue::Choice(1)),
            // An option's name wins over a position.
            ("mode", "0", PluginParamValue::Choice(2)),
        ] {
            assert_eq!(value(id, text).expect("valid value"), expected, "{text}");
        }
        for (id, text, message) in [
            ("gain", "4.5", "from -1 to 4"),
            ("gain", "NaN", "from -1 to 4"),
            ("on", "1", "true or false"),
            ("mode", "3", "Soft, Hard, 0"),
            ("other", "1", "gain, on, mode"),
        ] {
            let error = value(id, text).expect_err(text).to_string();
            assert!(error.contains(message), "{error}");
        }
    }

    /// The plugin host's test plugin has several adjustments.
    #[test]
    fn requests_become_plugin_edits_after_those_of_the_recipe() {
        let folder = tempfile::tempdir().expect("plugins folder");
        let installed = folder.path().join("test.fixture");
        std::fs::create_dir(&installed).expect("plugin folder");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../crates/plugin/tests/fixtures/test-plugin");
        for file in ["rohditor-plugin.toml", "plugin.wasm"] {
            std::fs::copy(fixture.join(file), installed.join(file)).expect("copy fixture");
        }
        let mut settings = AppSettings::default();
        settings
            .set_accepted_plugin_capabilities("test.fixture", ["bundle-read".to_owned()].into());
        let plugins = PluginRegistry::discover(Some(folder.path()), None, &settings);

        let mut recipe = EditRecipe::default();
        let requests = ["test.fixture/gain:gain=0.5", "test.fixture/gain"].map(request);
        append(&mut recipe, &requests[..1], &plugins).expect("first");
        append(&mut recipe, &requests[1..], &plugins).expect("second");
        let ids: Vec<_> = (recipe.plugins.iter())
            .map(|edit| edit.instance_id.as_str())
            .collect();
        assert_eq!(ids, ["cli-1", "cli-2"]);
        assert_eq!(recipe.plugins[0].plugin_version, "0.1.0");
        assert_eq!(
            recipe.plugins[0].params["gain"],
            PluginParamValue::Number(0.5)
        );
        assert!(plugins.check_recipe(&recipe).is_empty());

        settings.set_plugin_enabled("test.fixture", false);
        let disabled = PluginRegistry::discover(Some(folder.path()), None, &settings);
        for (text, plugins, message) in [
            ("test.fixture", &plugins, "test.fixture/ADJUSTMENT"),
            ("test.fixture/nope", &plugins, "no adjustment \"nope\""),
            ("missing", &plugins, "no such plugin"),
            ("test.fixture/gain", &disabled, "disabled"),
        ] {
            let error = append(&mut recipe, &[request(text)], plugins).expect_err(text);
            let error = format!("{error:#}");
            assert!(error.contains(message), "{error}");
        }
        assert_eq!(recipe.plugins.len(), 2);
    }
}
