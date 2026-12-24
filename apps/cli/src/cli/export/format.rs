//! `--format` and `--format-option`: the built-in formats and those of installed plugins.

use anyhow::{Result, bail};
use rohditor_core::{OutputBitDepth, PluginFormat, PluginSet};
use rohditor_edit::PluginParamValue;
use rohditor_plugin::{ExportContribution, ParamKind, ParamSpec};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum CliFormat {
    #[default]
    Jpeg,
    Png,
    Tiff,
    /// The export format `contribution` of the plugin `plugin_id`.
    Plugin {
        plugin_id: String,
        contribution: String,
    },
}

/// Parse a `--format` value.
pub(super) fn parse_format(text: &str) -> Result<CliFormat, String> {
    match text {
        "jpeg" => Ok(CliFormat::Jpeg),
        "png" => Ok(CliFormat::Png),
        "tiff" => Ok(CliFormat::Tiff),
        _ => match text.split_once(':') {
            Some((plugin_id, contribution)) => Ok(CliFormat::Plugin {
                plugin_id: plugin_id.to_owned(),
                contribution: contribution.to_owned(),
            }),
            None => Err("expected jpeg, png, tiff or PLUGIN:FORMAT".to_owned()),
        },
    }
}

/// The format `contribution` of `plugin_id` with the depth and `ID=VALUE` options given.
pub(super) fn plugin_format(
    plugin_id: &str,
    contribution: &str,
    bit_depth: Option<OutputBitDepth>,
    options: &[String],
    plugins: &PluginSet,
) -> Result<PluginFormat> {
    let Some((_, export)) = plugins
        .export_formats()
        .find(|(id, export)| *id == plugin_id && export.id == contribution)
    else {
        let available: Vec<String> = plugins
            .export_formats()
            .map(|(id, export)| format!("{id}:{}", export.id))
            .collect();
        bail!(
            "no enabled plugin provides the format {plugin_id}:{contribution} (available: {})",
            if available.is_empty() {
                "none".to_owned()
            } else {
                available.join(", ")
            }
        );
    };
    let mut format = PluginFormat::new(plugin_id, export);
    if let Some(bit_depth) = bit_depth {
        if !(export.bit_depths.iter()).any(|&depth| OutputBitDepth::from(depth) == bit_depth) {
            bail!("{} cannot hold {} bits", export.label, bit_depth.bits());
        }
        format.bit_depth = bit_depth;
    }
    for option in options {
        let (id, value) = parse_option(export, option)?;
        format.params.insert(id, value);
    }
    Ok(format)
}

/// One `ID=VALUE`, checked against the controls `export` declares.
fn parse_option(export: &ExportContribution, option: &str) -> Result<(String, PluginParamValue)> {
    let Some((id, text)) = option.split_once('=') else {
        bail!("--format-option {option:?} must be ID=VALUE");
    };
    let Some(spec) = export.params.iter().find(|spec| spec.id == id) else {
        let known: Vec<&str> = export.params.iter().map(|spec| spec.id.as_str()).collect();
        bail!(
            "{} has no option {id:?} (options: {})",
            export.label,
            known.join(", ")
        );
    };
    match parse_value(spec, text) {
        Ok(value) => Ok((id.to_owned(), value)),
        Err(expected) => bail!("--format-option {id} must be {expected}, not {text:?}"),
    }
}

/// `text` as a value of `spec`, or what was expected instead.
fn parse_value(spec: &ParamSpec, text: &str) -> Result<PluginParamValue, String> {
    match &spec.kind {
        ParamKind::Slider(slider) => (text.parse::<f32>().ok())
            .filter(|number| (slider.min..=slider.max).contains(number))
            .map(PluginParamValue::Number)
            .ok_or_else(|| format!("a number from {} to {}", slider.min, slider.max)),
        ParamKind::Toggle(_) => (text.parse().ok())
            .map(PluginParamValue::Toggle)
            .ok_or_else(|| "true or false".to_owned()),
        ParamKind::Choice(choice) => (choice.options.iter())
            .position(|option| option.eq_ignore_ascii_case(text))
            .map(|index| PluginParamValue::Choice(index as u32))
            .ok_or_else(|| format!("one of {}", choice.options.join(", "))),
    }
}
