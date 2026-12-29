//! The **Plugin stage** of the CPU pipeline: running a recipe's **Plugin edits** with the loaded
//! plugins.
//!
//! The stage sits inside the adjustment stage, after the per-pixel adjustments (global and
//! local, base rendering included) and before **Presence** and **Effects**; see
//! [`rohditor_plugin::PluginStage`]. The pipeline holds a [`PluginSet`] of the plugins the app
//! runtime loaded, in the same way it holds the optics database.
//!
//! A plugin that cannot run does not publish a partial render. The render that encounters a fault
//! stops with [`PipelineError::PluginFault`], before its frame can be cached or exported. The fault
//! disables the plugin for the session (`rohditor_plugin::Plugin::fault`), and subsequent renders
//! skip its edits like edits whose plugin is not installed. Only cancellation stops other renders.
//!
//! A plugin runs on the frame the render path hands the stage, in pixels of that frame. A preview
//! from a base reduced below the source (`max_long_edge`) therefore runs a spatial plugin (one
//! with a tile margin, such as a blur) at the reduced scale and can differ from the export; a
//! point operation does not.
//!
//! During a gesture (dragging a slider, mask or brush), a chain of several edits runs at half the
//! preview's size ([`PluginSet::for_dragging`]), and the app runtime renders the exact preview
//! when it ends. A spatial plugin therefore also looks stronger while dragging.
//!
//! An interactive preview keeps the frame before the stage and one frame inside the chain between
//! renders ([`PluginStageCache`]), so moving a plugin's slider runs only that plugin and the ones
//! after it.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::sync::Arc;

use rohditor_edit::{EditRecipe, PluginEdit, PluginParamValue};
use rohditor_image::LinearRgbImage;
use rohditor_plugin::{ParamValue, Plugin, PluginFault, RunError, RunOptions};

use crate::{CancellationToken, PipelineError};

mod cache;
mod reduced;

pub use cache::PluginStageCache;

/// From this many edits on, the chain is too slow to follow a drag at the full preview size:
/// one plugin stays within about 100 ms per change on a 4-core machine (measured in #366).
const REDUCED_CHAIN_MIN_EDITS: usize = 2;

/// The loaded plugins a pipeline can run, by plugin id, and how it runs them.
#[derive(Clone, Default)]
pub struct PluginSet {
    plugins: BTreeMap<String, Arc<Plugin>>,
    options: RunOptions,
    dragging: bool,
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

    /// This set for a preview during a gesture: a chain of several edits runs on a
    /// smaller copy of the frame, which is faster and softer. Not for an export.
    #[must_use]
    pub fn for_dragging(mut self) -> Self {
        self.dragging = true;
        self
    }

    /// Whether this set runs the plugin edits of `recipe` at a reduced size, so that an exact
    /// render has to follow.
    #[must_use]
    pub fn reduces(&self, recipe: &EditRecipe) -> bool {
        self.dragging && self.runnable_edits(recipe).count() >= REDUCED_CHAIN_MIN_EDITS
    }

    /// Exact adjusted-cache provenance of `recipe` in this snapshot.
    ///
    /// Only switched-on edits contribute, in execution order. Each one records its identity,
    /// version and bit-exact parameters, plus the referenced runtime's load generation and
    /// runnable/fault state. A referenced plugin absent from this set (including one disabled by
    /// the app) has a distinct `None` state. Other installed plugins do not contribute. A chain
    /// that runs at a reduced size ([`Self::reduces`]) is marked as such. The returned string is
    /// opaque; callers should only store and compare it.
    #[must_use]
    pub fn cache_provenance(&self, recipe: &EditRecipe) -> String {
        let mut provenance = String::new();
        if self.reduces(recipe) {
            provenance.push_str("reduced;");
        }
        for edit in recipe.plugins.iter().filter(|edit| edit.enabled) {
            self.push_edit(&mut provenance, edit);
        }
        provenance
    }

    /// Append everything the output of `edit` depends on beside its input frame.
    fn push_edit(&self, provenance: &mut String, edit: &PluginEdit) {
        provenance.push_str("edit;");
        push_field(provenance, "instance:", &edit.instance_id);
        push_field(provenance, "plugin-id:", &edit.plugin_id);
        push_field(provenance, "contribution:", &edit.contribution);
        push_field(provenance, "version:", &edit.plugin_version);
        match self.plugins.get(&edit.plugin_id) {
            None => provenance.push_str("plugin:none;"),
            Some(plugin) => {
                write!(
                    provenance,
                    "plugin:some:generation={};",
                    plugin.load_generation()
                )
                .expect("writing provenance to a String is infallible");
                match plugin.fault() {
                    None => provenance.push_str("state:runnable;"),
                    Some(fault) => push_fault(provenance, &fault),
                }
            }
        }
        write!(provenance, "params:{};", edit.params.len())
            .expect("writing provenance to a String is infallible");
        for (id, value) in &edit.params {
            push_field(provenance, "param:", id);
            match value {
                PluginParamValue::Number(number) => {
                    write!(provenance, "number:{};", number.to_bits())
                }
                PluginParamValue::Toggle(on) => write!(provenance, "toggle:{on};"),
                PluginParamValue::Choice(index) => write!(provenance, "choice:{index};"),
            }
            .expect("writing provenance to a String is infallible");
        }
        provenance.push_str("end;");
    }

    /// Identity of every loaded runtime, independent of any one recipe. Frontends use this to
    /// replace long-lived hosts after a lifecycle change or fault.
    #[must_use]
    pub fn runtime_provenance(&self) -> String {
        let mut provenance = String::new();
        for (id, plugin) in &self.plugins {
            push_field(&mut provenance, "plugin:", id);
            write!(provenance, "generation:{};", plugin.load_generation())
                .expect("writing provenance to a String is infallible");
            match plugin.fault() {
                None => provenance.push_str("state:runnable;"),
                Some(fault) => push_fault(&mut provenance, &fault),
            }
        }
        provenance
    }

    /// The loaded plugin `id`, which may have faulted.
    pub(crate) fn plugin(&self, id: &str) -> Option<&Plugin> {
        self.plugins.get(id).map(Arc::as_ref)
    }

    /// The plugins that have not faulted, by id.
    #[cfg(feature = "raw")]
    pub(crate) fn runnable_plugins(&self) -> impl Iterator<Item = &Plugin> {
        self.plugins
            .values()
            .map(Arc::as_ref)
            .filter(|plugin| plugin.fault().is_none())
    }

    /// The version of the plugin that `edit` runs with, which need not be the one it was made with.
    /// `None` when the plugin is not loaded or has faulted, and a render skips the edit.
    #[must_use]
    pub fn running_version(&self, edit: &PluginEdit) -> Option<&str> {
        self.runnable(edit)
            .map(|plugin| plugin.manifest().version.as_str())
    }

    /// The plugin that `edit` runs, when it is loaded and has not faulted.
    fn runnable(&self, edit: &PluginEdit) -> Option<&Plugin> {
        self.plugin(&edit.plugin_id)
            .filter(|plugin| plugin.fault().is_none())
    }

    /// The switched-on edits of `recipe` that this set can run, in recipe order.
    fn runnable_edits<'a>(
        &'a self,
        recipe: &'a EditRecipe,
    ) -> impl Iterator<Item = &'a PluginEdit> {
        recipe
            .plugins
            .iter()
            .filter(|edit| edit.enabled && self.runnable(edit).is_some())
    }
}

/// Length-prefix strings so every recipe value has an unambiguous deterministic encoding.
fn push_field(provenance: &mut String, name: &str, value: &str) {
    write!(provenance, "{name}{}:", value.len())
        .expect("writing provenance to a String is infallible");
    provenance.push_str(value);
    provenance.push(';');
}

fn push_fault(provenance: &mut String, fault: &PluginFault) {
    match fault {
        PluginFault::Trap(message) => {
            provenance.push_str("state:fault:trap;");
            push_field(provenance, "message:", message);
        }
        PluginFault::TimedOut(duration) => {
            write!(provenance, "state:fault:timed-out:{};", duration.as_nanos())
                .expect("writing provenance to a String is infallible");
        }
        PluginFault::OutOfMemory(bytes) => {
            write!(provenance, "state:fault:out-of-memory:{bytes};")
                .expect("writing provenance to a String is infallible");
        }
        PluginFault::Reported(message) => {
            provenance.push_str("state:fault:reported;");
            push_field(provenance, "message:", message);
        }
        PluginFault::WrongLength { expected, actual } => {
            write!(provenance, "state:fault:wrong-length:{expected}:{actual};")
                .expect("writing provenance to a String is infallible");
        }
        PluginFault::NonFinite => provenance.push_str("state:fault:non-finite;"),
    }
}

impl fmt::Debug for PluginSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginSet")
            .field("plugins", &self.plugins.keys().collect::<Vec<_>>())
            .field("options", &self.options)
            .field("dragging", &self.dragging)
            .finish()
    }
}

/// Whether `recipe` has a switched-on **Plugin edit** that `plugins` can run.
pub(crate) fn has_runnable_edits(recipe: &EditRecipe, plugins: &PluginSet) -> bool {
    plugins.runnable_edits(recipe).next().is_some()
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

/// Run the switched-on plugin edits of `recipe` over `image` (Working space) in recipe order, at
/// a reduced size when [`PluginSet::reduces`] says so.
///
/// # Errors
///
/// [`PipelineError::Cancelled`], or [`PipelineError::PluginFault`] for the first render that
/// encounters a fault. See the module documentation for the subsequent skip behavior.
pub(crate) fn apply_plugin_edits(
    image: &mut LinearRgbImage<f32>,
    recipe: &EditRecipe,
    plugins: &PluginSet,
    cancellation: &CancellationToken,
) -> Result<(), PipelineError> {
    if plugins.reduces(recipe) {
        return reduced::run_reduced(image, cancellation, |reduced| {
            run_chain(reduced, recipe, plugins, cancellation)
        });
    }
    run_chain(image, recipe, plugins, cancellation)
}

/// Run the edits one after the other, each on the result of the one before.
fn run_chain(
    image: &mut LinearRgbImage<f32>,
    recipe: &EditRecipe,
    plugins: &PluginSet,
    cancellation: &CancellationToken,
) -> Result<(), PipelineError> {
    for edit in recipe.plugins.iter().filter(|edit| edit.enabled) {
        run_edit(image, edit, plugins, cancellation)?;
    }
    Ok(())
}

/// Replace `image` by what `edit` makes of it.
fn run_edit(
    image: &mut LinearRgbImage<f32>,
    edit: &PluginEdit,
    plugins: &PluginSet,
    cancellation: &CancellationToken,
) -> Result<(), PipelineError> {
    cancellation.checkpoint()?;
    // Not installed, turned off or faulted: kept in the recipe, skipped here.
    let Some(plugin) = plugins.runnable(edit) else {
        return Ok(());
    };
    let span = tracing::info_span!(
        "cpu.plugin",
        plugin = %edit.plugin_id,
        contribution = %edit.contribution,
        width = image.width(),
        height = image.height()
    );
    let _guard = span.enter();
    let params = plugin_host_params(edit);
    match plugin.run(
        &edit.contribution,
        image,
        &params,
        &plugins.options,
        &|| cancellation.is_cancelled(),
    ) {
        Ok(output) => copy_into(image, &output),
        Err(RunError::Cancelled) => return Err(PipelineError::Cancelled),
        // Do not publish a frame containing only the edits before a new fault. The plugin is
        // now disabled, so the caller can retry and follow the documented skip behavior.
        Err(RunError::Fault(fault)) => {
            return Err(PipelineError::PluginFault {
                plugin_id: edit.plugin_id.clone(),
                message: fault.to_string(),
            });
        }
        // Caller/recipe mistakes and an earlier fault do not fail this render. The plugin's
        // own error type deliberately keeps those cases distinct from RunError::Fault.
        Err(error) => {
            tracing::warn!(instance = %edit.instance_id, "plugin edit skipped: {error}");
        }
    }
    Ok(())
}

/// The values of `edit` as the plugin host takes them.
#[must_use]
pub fn plugin_host_params(edit: &PluginEdit) -> BTreeMap<String, ParamValue> {
    let params = edit.params.iter();
    params
        .map(|(id, value)| (id.clone(), host_value(*value)))
        .collect()
}

pub(crate) fn host_value(value: PluginParamValue) -> ParamValue {
    match value {
        PluginParamValue::Number(number) => ParamValue::Number(number),
        PluginParamValue::Toggle(on) => ParamValue::Toggle(on),
        PluginParamValue::Choice(index) => ParamValue::Choice(index),
    }
}

/// Write `output` (same size) into `image`, keeping its allocation and stride.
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
