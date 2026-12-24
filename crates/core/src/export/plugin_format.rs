//! Export formats that a **Plugin** encodes (`[[export]]` contributions).
//!
//! A [`PluginFormat`] names the format and carries the choices the user made for it. The
//! [`PluginSet`] of the pipeline has the plugins that run it. A plugin only turns pixels and
//! metadata into bytes; [`super::export_image_with_plugins`] writes them transactionally, like
//! every other export.

use std::collections::BTreeMap;

use rohditor_edit::PluginParamValue;
use rohditor_plugin::{
    ExportContribution, ExportInput, ExportSamples, ParamValue, Plugin, RunError, SampleDepth,
    resolve_params,
};
use serde::{Deserialize, Serialize};

use super::exif::EmbeddedMetadata;
use super::{ExportError, ExportFormat, ExportImage, OutputBitDepth};
use crate::plugin_stage::{PluginSet, host_value};

/// One plugin export format as the user chose it.
///
/// The label and extensions are copies from the **Plugin manifest**, so that settings can be
/// described and files named without the plugin at hand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginFormat {
    /// The plugin's manifest `id`.
    pub plugin_id: String,
    /// The `id` of the plugin's `[[export]]` contribution.
    pub contribution: String,
    pub label: String,
    /// Extensions a file of this format may have; generated names get the first one.
    pub extensions: Vec<String>,
    pub bit_depth: OutputBitDepth,
    /// Values by parameter id. Parameters left out take their declared defaults.
    #[serde(default)]
    pub params: BTreeMap<String, PluginParamValue>,
}

impl PluginFormat {
    /// The format `export` of the plugin `plugin_id` with its declared defaults.
    #[must_use]
    pub fn new(plugin_id: &str, export: &ExportContribution) -> Self {
        Self {
            plugin_id: plugin_id.to_owned(),
            contribution: export.id.clone(),
            label: export.label.clone(),
            extensions: export.extensions.clone(),
            // A validated manifest declares at least one depth.
            bit_depth: export
                .bit_depths
                .first()
                .map_or(OutputBitDepth::Eight, |&depth| depth.into()),
            params: BTreeMap::new(),
        }
    }

    /// Whether this is a choice of the format `export` of `plugin_id`, whatever its settings.
    #[must_use]
    pub fn is_for(&self, plugin_id: &str, export: &ExportContribution) -> bool {
        self.plugin_id == plugin_id && self.contribution == export.id
    }

    fn unavailable(&self, reason: impl Into<String>) -> ExportError {
        ExportError::PluginFormatUnavailable {
            format: self.label.clone(),
            plugin_id: self.plugin_id.clone(),
            reason: reason.into(),
        }
    }

    fn host_params(&self) -> BTreeMap<String, ParamValue> {
        self.params
            .iter()
            .map(|(id, value)| (id.clone(), host_value(*value)))
            .collect()
    }

    /// Whether these choices fit what `export` declares now; an update of the plugin may have
    /// changed it since they were saved.
    fn check_against(&self, export: &ExportContribution) -> Result<(), ExportError> {
        let depth_offered = export
            .bit_depths
            .iter()
            .any(|&depth| OutputBitDepth::from(depth) == self.bit_depth);
        if self.extensions != export.extensions || !depth_offered {
            return Err(self.unavailable("the plugin has changed it; choose the format again"));
        }
        resolve_params(&export.id, &export.params, &self.host_params())
            .map(|_| ())
            .map_err(|error| self.unavailable(error.to_string()))
    }
}

impl From<SampleDepth> for OutputBitDepth {
    fn from(depth: SampleDepth) -> Self {
        match depth {
            SampleDepth::Eight => Self::Eight,
            SampleDepth::Sixteen => Self::Sixteen,
        }
    }
}

impl PluginSet {
    /// Every export format of the plugins that can run, with the plugin's id, in plugin id and
    /// manifest order.
    pub fn export_formats(&self) -> impl Iterator<Item = (&str, &ExportContribution)> {
        self.runnable_plugins().flat_map(|plugin| {
            let manifest = plugin.manifest();
            (manifest.exports.iter()).map(|export| (manifest.id.as_str(), export))
        })
    }

    /// Check that `format` can be encoded here: always for a built-in format, and for a plugin
    /// format when its plugin runs and still declares it as chosen. Check before developing a
    /// photo, which takes long.
    pub fn check_format(&self, format: &ExportFormat) -> Result<(), ExportError> {
        match format {
            ExportFormat::Plugin(format) => self.exporter(format).map(|_| ()),
            _ => Ok(()),
        }
    }

    fn exporter(&self, format: &PluginFormat) -> Result<&Plugin, ExportError> {
        let plugin = self
            .plugin(&format.plugin_id)
            .ok_or_else(|| format.unavailable("the plugin is not installed or not turned on"))?;
        if let Some(fault) = plugin.fault() {
            return Err(format.unavailable(format!("it is off for this session: {fault}")));
        }
        let export = plugin
            .manifest()
            .export(&format.contribution)
            .ok_or_else(|| format.unavailable("the plugin no longer has this format"))?;
        format.check_against(export)?;
        Ok(plugin)
    }
}

/// The bytes of `image` as a file of `format`.
pub(super) fn encode(
    format: &PluginFormat,
    image: &ExportImage,
    icc_profile: &[u8],
    metadata: Option<&EmbeddedMetadata<'_>>,
    plugins: &PluginSet,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<u8>, ExportError> {
    let plugin = plugins.exporter(format)?;
    let exif = metadata.map(EmbeddedMetadata::to_exif_blob);
    let xmp = metadata
        .and_then(|metadata| metadata.descriptive)
        .map(|descriptive| descriptive.xmp_packet());
    let input = ExportInput {
        samples: match image {
            ExportImage::Rgb8(image) => ExportSamples::Rgb8(image),
            ExportImage::Rgb16(image) => ExportSamples::Rgb16(image),
        },
        icc_profile,
        exif: exif.as_deref(),
        xmp: xmp.as_deref().map(str::as_bytes),
    };
    plugin
        .encode(
            &format.contribution,
            &input,
            &format.host_params(),
            None,
            cancelled,
        )
        .map_err(|error| match error {
            RunError::Cancelled => ExportError::Cancelled,
            source => ExportError::PluginEncoding {
                format: format.label.clone(),
                source,
            },
        })
}
