//! Plugin commands: what a command is told about a photo, and what its answer does to the
//! **Recipe**.
//!
//! A command knows a photo by its **Named parameters** (`rohditor_edit::Parameter`) and a small
//! **Scene-linear** picture, never by its recipe. The steps are separate, because a frontend
//! renders the picture, runs the plugin and changes the recipe on different threads:
//! [`command_photo`], [`PluginCommand::run`], [`apply_changes`].

use std::sync::Arc;

use rohditor_core::{CancellationToken, DemosaicedBase, PipelineError, render_scene_proxy};
use rohditor_edit::{EditRecipe, Parameter, PatchRejection, apply_parameter_patch};
use rohditor_plugin::{
    CaptureInfo, CommandContribution, CommandPhoto, ParameterState, Plugin, RunError, SettingChange,
};
use rohditor_raw::{RationalValue, RawFileInfo};

use super::PluginRegistry;

/// Long edge of the picture a command measures, in pixels.
const COMMAND_PROXY_LONG_EDGE: usize = 1024;

/// A command of a running plugin.
#[derive(Clone)]
pub struct PluginCommand {
    pub plugin_id: String,
    pub plugin_name: String,
    pub contribution: CommandContribution,
    plugin: Arc<Plugin>,
}

impl std::fmt::Debug for PluginCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.plugin_id, self.contribution.id)
    }
}

impl PluginCommand {
    /// Run the command on `photo`, in the sandbox and under its time and memory limits. This
    /// can take seconds, so call it off the interface thread. The changes are the plugin's word:
    /// [`apply_changes`] checks them.
    pub fn run(
        &self,
        photo: &CommandPhoto,
        cancellation: &CancellationToken,
    ) -> Result<Vec<SettingChange>, RunError> {
        self.plugin
            .run_command(&self.contribution.id, photo, None, &|| {
                cancellation.is_cancelled()
            })
    }

    /// Whether the plugin faulted, now or earlier, and is off until Rohditor restarts.
    #[must_use]
    pub fn is_faulted(&self) -> bool {
        self.plugin.fault().is_some()
    }
}

impl PluginRegistry {
    /// The commands of the running plugins.
    #[must_use]
    pub fn commands(&self) -> Vec<PluginCommand> {
        let running = self.plugins().iter().filter_map(|installed| {
            let plugin = installed.enabled_plugin()?;
            Some((installed.manifest()?, plugin))
        });
        running
            .flat_map(|(manifest, plugin)| {
                manifest.commands.iter().map(|contribution| PluginCommand {
                    plugin_id: manifest.id.clone(),
                    plugin_name: manifest.name.clone(),
                    contribution: contribution.clone(),
                    plugin: Arc::clone(plugin),
                })
            })
            .collect()
    }

    /// The command `id` of the plugin `plugin_id`, if that plugin is running.
    #[must_use]
    pub fn command(&self, plugin_id: &str, id: &str) -> Option<PluginCommand> {
        self.commands()
            .into_iter()
            .find(|command| command.plugin_id == plugin_id && command.contribution.id == id)
    }
}

/// What a command is told about the photo developed into `base` and edited with `recipe`.
/// `defaults` is the photo's own default recipe.
pub fn command_photo(
    base: &DemosaicedBase,
    info: &RawFileInfo,
    recipe: &EditRecipe,
    defaults: &EditRecipe,
    cancellation: &CancellationToken,
) -> Result<CommandPhoto, PipelineError> {
    Ok(CommandPhoto {
        settings: Parameter::all()
            .map(|parameter| {
                let range = parameter.range();
                ParameterState {
                    name: parameter.name(),
                    value: parameter.get(recipe, defaults),
                    default: parameter.get(defaults, defaults),
                    minimum: range.minimum,
                    maximum: range.maximum,
                }
            })
            .collect(),
        capture: capture_info(info),
        proxy: render_scene_proxy(
            base.image(),
            base.source_orientation(),
            COMMAND_PROXY_LONG_EDGE,
            cancellation,
        )?,
    })
}

fn capture_info(info: &RawFileInfo) -> CaptureInfo {
    let number = |value: Option<RationalValue>| Some(value?.as_f64()? as f32);
    let capture = &info.capture;
    CaptureInfo {
        make: info.clean_make.clone(),
        model: info.clean_model.clone(),
        lens: capture.lens_model.clone(),
        iso: capture.iso,
        exposure_time: number(capture.exposure_time),
        aperture: number(capture.aperture),
        focal_length: number(capture.focal_length),
    }
}

/// `recipe` with all of `changes`, each moved into its parameter's range. A name Rohditor does not
/// have or a value that is no number refuses all of them, so a photo never gets half of what a
/// command meant.
pub fn apply_changes(
    recipe: &EditRecipe,
    defaults: &EditRecipe,
    changes: &[SettingChange],
) -> Result<EditRecipe, String> {
    let patch = changes
        .iter()
        .map(|change| (change.name.as_str(), change.value));
    let patched = apply_parameter_patch(recipe, defaults, patch);
    if let Some(rejected) = patched.rejected.first() {
        // The name can be anything.
        let name: String = rejected.name.chars().take(64).collect();
        return Err(match rejected.reason {
            PatchRejection::UnknownName => {
                format!("the plugin set {name:?}, which Rohditor does not have")
            }
            PatchRejection::NotFinite => format!("the plugin set {name:?} to no number"),
        });
    }
    let validated = patched.recipe.validate();
    validated.map_err(|error| format!("the plugin's settings do not fit together: {error}"))?;
    Ok(patched.recipe)
}

#[cfg(test)]
mod tests {
    // Tests unwrap freely; a failure panics with a useful backtrace anyway.
    #![allow(clippy::unwrap_used)]

    use rohditor_core::{CpuPipeline, PreviewOptions};

    use super::*;
    use crate::coordinator::fake_frame;
    use crate::coordinator::test_support::fixture_command;

    fn change(name: &str, value: f32) -> SettingChange {
        SettingChange {
            name: name.to_owned(),
            value,
        }
    }

    #[test]
    fn a_command_is_told_every_named_parameter_and_the_capture_data() {
        let mut frame = fake_frame();
        frame.info.capture.exposure_time = Some(RationalValue {
            numerator: 1,
            denominator: 4,
        });
        frame.info.capture.aperture = Some(RationalValue {
            numerator: 1,
            denominator: 0,
        });
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 0.5;
        let live = CancellationToken::default();
        let base = CpuPipeline::default()
            .prepare_preview_base(&frame, &recipe, PreviewOptions::default(), &live)
            .unwrap();
        let photo =
            command_photo(&base, &frame.info, &recipe, &EditRecipe::default(), &live).unwrap();

        assert_eq!(photo.settings.len(), Parameter::all().count());
        let exposure = photo.settings.iter().find(|s| s.name == "light.exposure");
        let exposure = exposure.unwrap();
        assert_eq!((exposure.value, exposure.default), (0.5, 0.0));
        assert_eq!(photo.capture.exposure_time, Some(0.25));
        assert_eq!(photo.capture.aperture, None, "no number");
        // The exposure of the edit is not in the picture.
        assert_eq!(photo.proxy.data(), base.image().data());

        let changes = fixture_command("brighten").run(&photo, &live).unwrap();
        let next = apply_changes(&recipe, &EditRecipe::default(), &changes).unwrap();
        assert_eq!(next.light.exposure_ev, 1.5);
        assert_eq!(next.light.contrast, Parameter::Contrast.range().maximum);
    }

    #[test]
    fn one_unusable_change_refuses_all_of_them() {
        let recipe = EditRecipe::default();
        let apply = |changes: &[SettingChange]| apply_changes(&recipe, &recipe, changes);
        let good = change("light.exposure", 1.0);
        let unknown = apply(&[good.clone(), change("light.sparkle", 1.0)]).unwrap_err();
        assert!(unknown.contains("light.sparkle"), "{unknown}");
        assert!(apply(&[good, change("light.contrast", f32::NAN)]).is_err());
        assert_eq!(apply(&[]), Ok(recipe.clone()));
    }
}
