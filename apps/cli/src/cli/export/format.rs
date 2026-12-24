//! `--format` and `--format-option`: the built-in formats and those of installed plugins.

use anyhow::{Result, bail};
use rohditor_core::{OutputBitDepth, PluginFormat, PluginSet};

use crate::cli::plugin_params::param_value;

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
        let Some((id, text)) = option.split_once('=') else {
            bail!("--format-option {option:?} must be ID=VALUE");
        };
        let value = param_value(&export.id, &export.params, id, text)?;
        format.params.insert(id.to_owned(), value);
    }
    Ok(format)
}
