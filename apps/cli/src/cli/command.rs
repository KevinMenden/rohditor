//! `command`: run a **Command plugin** on photos and save what it changes as their edits.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use clap::Args;
use rohditor_app_dirs::AppDirs;
use rohditor_core::{
    CancellationToken, CpuPipeline, PreviewOptions, StartingWhiteBalance,
    resolve_as_shot_camera_color, starting_recipe,
};
use rohditor_edit::{CameraProfileSelection, EditRecipe};
use rohditor_engine::noise_cache::{NoiseCache, noise_profile};
use rohditor_engine::pipeline::session_pipeline;
use rohditor_engine::plugins::{
    PluginCommand, PluginRegistry, PluginStatus, apply_changes, command_photo,
};
use rohditor_engine::settings::{self, AppSettings};
use rohditor_raw::{RawDecoder, RawFrame, RawlerDecoder};
use rohditor_sidecar::{CHANGED_EDIT_NAME, PhotoId, load_recipe, save_recipe_over};

use super::inputs::resolve_inputs;
use super::plugin::{PluginsDirArgs, describe_status};
use super::plugin_params::id_list;

/// Run a command of a plugin on photos, one after the other, and save its changes in their
/// sidecars, where the editor finds them. The command starts from each photo's saved edits.
///
/// The RAW files are never changed. A photo the command fails on keeps its edits.
#[derive(Debug, Clone, Args)]
pub(super) struct CommandArguments {
    /// The id of the plugin, and of its command when it has several.
    #[arg(value_name = "PLUGIN[/COMMAND]")]
    command: String,

    /// RAW files, folders or glob patterns.
    #[arg(value_name = "PHOTOS", required = true)]
    inputs: Vec<PathBuf>,

    /// Include the subfolders of folders.
    #[arg(long)]
    recursive: bool,

    #[command(flatten)]
    plugins: PluginsDirArgs,
}

pub(super) fn command(arguments: &CommandArguments) -> Result<()> {
    let command = find_command(&arguments.plugins.discover()?, &arguments.command)?;
    let files = resolve_inputs(&arguments.inputs, arguments.recursive)?;
    let runner = Runner::new(command);

    let (mut changed, mut unchanged, mut failed) = (0, 0, 0);
    let total = files.len();
    for (index, file) in files.iter().enumerate() {
        let outcome = match runner.run(file) {
            Ok(true) => {
                changed += 1;
                "changed".to_owned()
            }
            Ok(false) => {
                unchanged += 1;
                "nothing to change:".to_owned()
            }
            Err(error) => {
                failed += 1;
                format!("FAILED ({error:#})")
            }
        };
        eprintln!("[{}/{total}] {outcome} {}", index + 1, file.display());
        // It would refuse every other photo.
        if runner.command.is_faulted() {
            break;
        }
    }
    let left = total - changed - unchanged - failed;
    eprintln!("Changed {changed}, unchanged {unchanged}, failed {failed} of {total} photos.");
    if left > 0 {
        bail!("the plugin stopped working, so {left} of {total} photos were left alone");
    }
    if failed > 0 {
        bail!("{failed} of {total} photos failed");
    }
    Ok(())
}

/// The command `PLUGIN[/COMMAND]` names. The command may be left out when the plugin has only one.
fn find_command(plugins: &PluginRegistry, text: &str) -> Result<PluginCommand> {
    let (plugin_id, id) = match text.split_once('/') {
        Some((plugin_id, id)) => (plugin_id, Some(id)),
        None => (text, None),
    };
    let installed = plugins
        .get(plugin_id)
        .with_context(|| format!("no plugin {plugin_id:?} is installed"))?;
    // A plugin that only has data (presets, models) is enabled without running.
    if installed.status() != PluginStatus::Enabled {
        bail!("{plugin_id}: {}", describe_status(&installed.status()));
    }
    let mut commands = plugins.commands();
    commands.retain(|command| command.plugin_id == plugin_id);
    let known = id_list(commands.iter().map(|command| &command.contribution.id));
    match id {
        _ if commands.is_empty() => bail!("{plugin_id} has no commands"),
        Some(id) => commands
            .into_iter()
            .find(|command| command.contribution.id == id)
            .ok_or_else(|| anyhow!("{plugin_id} has no command {id:?}; it has {known}")),
        None if commands.len() == 1 => Ok(commands.remove(0)),
        None => bail!("name one of its commands as {plugin_id}/COMMAND: {known}"),
    }
}

/// What every photo is developed with, as in the editor.
struct Runner {
    command: PluginCommand,
    decoder: RawlerDecoder,
    pipeline: CpuPipeline,
    settings: AppSettings,
    noise_cache: Option<NoiseCache>,
}

impl Runner {
    fn new(command: PluginCommand) -> Self {
        let directories = AppDirs::locate();
        let settings = settings::load(directories.config.as_deref()).settings;
        // The command measures a small picture, for which a model is not worth loading.
        let (settings, _) = settings::without_neural(&settings, "not used by commands");
        Self {
            command,
            decoder: RawlerDecoder::default(),
            pipeline: session_pipeline(None),
            settings,
            noise_cache: directories.noise_cache().map(NoiseCache::new),
        }
    }

    /// Run the command on `file` and save the result. Returns whether it changed the edit.
    fn run(&self, file: &Path) -> Result<bool> {
        let photo = PhotoId::original(file);
        // Before the slow part, and never replaced when it cannot be read.
        let saved = load_recipe(&photo).context("could not load the saved edits")?;
        let frame = self.decoder.decode(file).context("could not decode")?;
        // The camera profile decides what the As Shot white balance is as Temperature/Tint.
        let camera_profile = (saved.as_ref())
            .map(|recipe| recipe.color.camera_profile.clone())
            .unwrap_or_default();
        let defaults = self.default_recipe(file, &frame, &camera_profile);
        let recipe = saved.clone().unwrap_or_else(|| defaults.clone());

        let live = CancellationToken::new();
        let options = PreviewOptions {
            render: (self.pipeline).options_for(&recipe, self.settings.render_options()),
            ..PreviewOptions::default()
        };
        let base = (self.pipeline)
            .prepare_preview_base(&frame, &recipe, options, &live)
            .context("could not develop")?;
        let photo_data = command_photo(&base, &frame.info, &recipe, &defaults, &live)?;
        let changes = self.command.run(&photo_data, &live)?;
        let next = apply_changes(&recipe, &defaults, &changes).map_err(|error| anyhow!(error))?;
        if next == recipe {
            return Ok(false);
        }
        let written =
            save_recipe_over(&photo, &next, saved.as_ref()).context("could not save the edits")?;
        if written.kept_other {
            eprintln!("an edit saved meanwhile was kept as the snapshot “{CHANGED_EDIT_NAME}”");
        }
        Ok(true)
    }

    /// The recipe the editor opens the photo with when it has no saved edits.
    fn default_recipe(
        &self,
        file: &Path,
        frame: &RawFrame,
        camera_profile: &CameraProfileSelection,
    ) -> EditRecipe {
        let coordinates = resolve_as_shot_camera_color(&frame.info, camera_profile)
            .and_then(|color| color.as_shot_coordinates);
        let noise = if self.settings.auto_noise_reduction() {
            let options = self.settings.render_options();
            noise_profile(
                self.noise_cache.as_ref(),
                &self.pipeline,
                file,
                frame,
                options,
            )
        } else {
            None
        };
        starting_recipe(
            StartingWhiteBalance::Coordinates(coordinates),
            noise.as_ref(),
        )
    }
}
