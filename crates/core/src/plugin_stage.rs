//! The **Plugin stage** of the CPU pipeline: running a recipe's **Plugin edits** with the loaded
//! plugins.
//!
//! The stage sits inside the adjustment stage, after the per-pixel adjustments (global and
//! local, base rendering included) and before **Presence** and **Effects**; see
//! [`rohditor_plugin::PluginStage`]. The pipeline holds a [`PluginSet`] of the plugins the app
//! runtime loaded, in the same way it holds the optics database.
//!
//! A plugin that cannot run never fails a render. A fault disables the plugin for the session
//! (`rohditor_plugin::Plugin::fault`; the app runtime reports it through its plugin registry),
//! and the edit is skipped from then on, like an edit whose plugin is not installed. Only a
//! cancellation stops the render.
//!
//! A plugin runs on the frame the render path hands the stage, in pixels of that frame. A preview
//! from a base reduced below the source (`max_long_edge`) therefore runs a spatial plugin (one
//! with a tile margin, such as a blur) at the reduced scale and can differ from the export; a
//! point operation does not. Making the preview match at any zoom is left to the app-runtime
//! slice of #372.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use rohditor_edit::{EditRecipe, PluginEdit, PluginParamValue};
use rohditor_image::LinearRgbImage;
use rohditor_plugin::{ParamValue, Plugin, RunError, RunOptions};

use crate::{CancellationToken, PipelineError};

/// The loaded plugins a pipeline can run, by plugin id, and how it runs them.
#[derive(Clone, Default)]
pub struct PluginSet {
    plugins: BTreeMap<String, Arc<Plugin>>,
    options: RunOptions,
}

impl PluginSet {
    /// Add `plugin`, replacing one with the same id.
    #[must_use]
    pub fn with_plugin(mut self, plugin: Arc<Plugin>) -> Self {
        self.plugins.insert(plugin.manifest().id.clone(), plugin);
        self
    }

    /// Run plugins with `options` (threads, tile size, limits) instead of the defaults.
    #[must_use]
    pub fn with_options(mut self, options: RunOptions) -> Self {
        self.options = options;
        self
    }

    /// The plugin that `edit` runs, when it is loaded and has not faulted.
    fn runnable(&self, edit: &PluginEdit) -> Option<&Plugin> {
        let plugin = self.plugins.get(&edit.plugin_id)?;
        plugin.fault().is_none().then_some(plugin.as_ref())
    }
}

impl fmt::Debug for PluginSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginSet")
            .field("plugins", &self.plugins.keys().collect::<Vec<_>>())
            .field("options", &self.options)
            .finish()
    }
}

/// Whether `recipe` has a switched-on **Plugin edit** that `plugins` can run.
pub(crate) fn has_runnable_edits(recipe: &EditRecipe, plugins: &PluginSet) -> bool {
    recipe
        .plugins
        .iter()
        .any(|edit| edit.enabled && plugins.runnable(edit).is_some())
}

/// Bytes the stage holds beyond the image: the frame a plugin writes its result into. 0 when no
/// edit would run. Instances have their own memory limit inside the sandbox.
pub(crate) fn plugin_stage_bytes(
    recipe: &EditRecipe,
    plugins: &PluginSet,
    width: usize,
    height: usize,
) -> usize {
    if has_runnable_edits(recipe, plugins) {
        width
            .saturating_mul(height)
            .saturating_mul(3 * size_of::<f32>())
    } else {
        0
    }
}

/// Run the switched-on plugin edits of `recipe` over `image` (Working space) in recipe order.
///
/// # Errors
///
/// Only [`PipelineError::Cancelled`]; see the module documentation for everything else.
pub(crate) fn apply_plugin_edits(
    image: &mut LinearRgbImage<f32>,
    recipe: &EditRecipe,
    plugins: &PluginSet,
    cancellation: &CancellationToken,
) -> Result<(), PipelineError> {
    for edit in recipe.plugins.iter().filter(|edit| edit.enabled) {
        cancellation.checkpoint()?;
        // Not installed, turned off or faulted: kept in the recipe, skipped here.
        let Some(plugin) = plugins.runnable(edit) else {
            continue;
        };
        let span = tracing::info_span!(
            "cpu.plugin",
            plugin = %edit.plugin_id,
            contribution = %edit.contribution,
            width = image.width(),
            height = image.height()
        );
        let _guard = span.enter();
        let params = edit
            .params
            .iter()
            .map(|(id, value)| (id.clone(), host_value(*value)))
            .collect();
        match plugin.run(
            &edit.contribution,
            image,
            &params,
            &plugins.options,
            &|| cancellation.is_cancelled(),
        ) {
            Ok(output) => copy_into(image, &output),
            Err(RunError::Cancelled) => return Err(PipelineError::Cancelled),
            // A fault has disabled the plugin (`Plugin::fault`); the edit is skipped from now
            // on and the app runtime says why. Parameters or a contribution the installed
            // version does not have are the recipe's problem, not the render's.
            Err(error) => {
                tracing::warn!(instance = %edit.instance_id, "plugin edit skipped: {error}");
            }
        }
    }
    Ok(())
}

fn host_value(value: PluginParamValue) -> ParamValue {
    match value {
        PluginParamValue::Number(number) => ParamValue::Number(number),
        PluginParamValue::Toggle(on) => ParamValue::Toggle(on),
        PluginParamValue::Choice(index) => ParamValue::Choice(index),
    }
}

/// Write `output` (same size, tightly packed) into `image`, keeping its allocation and stride.
fn copy_into(image: &mut LinearRgbImage<f32>, output: &LinearRgbImage<f32>) {
    let row_samples = image.width() * 3;
    let stride = image.row_stride();
    for (target, source) in image
        .data_mut()
        .chunks_mut(stride)
        .zip(output.data().chunks(output.row_stride()))
    {
        target[..row_samples].copy_from_slice(&source[..row_samples]);
    }
}

#[cfg(test)]
#[path = "plugin_stage_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "plugin_parity_tests.rs"]
mod parity_tests;
