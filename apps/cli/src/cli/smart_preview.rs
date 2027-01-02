//! `smart-preview`: write the **Smart previews** of a folder for the phone app.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, bail};
use clap::Args;
use rohditor_app_dirs::AppDirs;
use rohditor_catalog::list_folder;
use rohditor_core::{CancellationToken, DemosaicWarning, NeuralModels, RenderOptions};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::DemosaicMethod;
use rohditor_engine::luts::LutLibrary;
use rohditor_engine::noise_cache::NoiseCache;
use rohditor_engine::pipeline::session_pipeline;
use rohditor_engine::settings::{self, AppSettings};
use rohditor_engine::smart_previews::{RefreshError, SmartPreviews, is_rejected, photos_below};
use rohditor_raw::RawlerDecoder;

use super::model::{NeuralArgs, neural_method};
use super::plugin::PluginsDirArgs;
use super::values::CliDemosaic;

/// Write a smart preview (`<name>.rohsmart`) beside every RAW file of a folder that has none, or
/// whose saved edit changed in a way that needs a new one. Rejected photos are skipped.
///
/// The LUTs of the photos are copied into the folder too, for the phone app.
///
/// Files are replaced whole, so the command can be interrupted and run again.
#[derive(Debug, Clone, Args)]
pub(super) struct SmartPreviewArguments {
    #[arg(value_name = "FOLDER")]
    folder: PathBuf,

    /// Include the photos in all subfolders.
    #[arg(long)]
    recursive: bool,

    /// Also rewrite the smart previews that are up to date.
    #[arg(long)]
    force: bool,

    /// Demosaic algorithm for the photos whose edit names none (default: the one chosen in the
    /// editor's settings, so that the editor does not write the files again).
    #[arg(long, value_enum)]
    demosaic: Option<CliDemosaic>,

    #[command(flatten)]
    neural: NeuralArgs,
}

pub(super) fn smart_preview(arguments: &SmartPreviewArguments) -> Result<()> {
    let mut unreadable = 0;
    let files = if arguments.recursive {
        let found = photos_below(&arguments.folder, &CancellationToken::new())?;
        unreadable = found.unreadable_folders;
        found.photos
    } else {
        list_folder(&arguments.folder)?.files
    };
    if files.is_empty() {
        bail!("no supported RAW files in {}", arguments.folder.display());
    }
    let directories = AppDirs::locate();
    let settings = settings::load(directories.config.as_deref()).settings;
    let (demosaic, mut neural) = demosaic(arguments, &settings)?;
    let methods: HashSet<_> = files
        .iter()
        .filter_map(|file| neural_method(file))
        .collect();
    if neural.is_none() && !methods.is_empty() {
        let methods = Vec::from_iter(methods.iter().cloned());
        let plugins = PluginsDirArgs::default().discover()?;
        neural = arguments.neural.load_for_edits(&methods, &plugins)?;
    }
    for model in methods.iter().filter_map(DemosaicMethod::neural_model) {
        if (neural.as_ref()).is_none_or(|models| models.model(Some(model)).is_none()) {
            let name = model.name.clone();
            eprintln!("warning: {}", DemosaicWarning::ModelUnavailable { name });
        }
    }
    let previews = SmartPreviews {
        pipeline: session_pipeline(neural),
        decoder: Arc::new(RawlerDecoder::default()),
        render_options: RenderOptions {
            demosaic,
            ..settings.render_options()
        },
        // As in the editor, so that it does not write the files again.
        automatic_noise_reduction: settings.auto_noise_reduction(),
        noise_cache: directories.noise_cache().map(NoiseCache::new),
        luts: LutLibrary::new(directories.config.as_deref()),
    };

    let (mut written, mut current, mut rejected, mut failed) = (0, 0, 0, 0);
    let total = files.len();
    for (index, file) in files.iter().enumerate() {
        let result = (!is_rejected(file)).then(|| refresh(&previews, file, arguments.force));
        let outcome = match result {
            None => {
                rejected += 1;
                "skipped, because it is rejected:".to_owned()
            }
            Some(Ok(true)) => {
                written += 1;
                "wrote the smart preview of".to_owned()
            }
            Some(Ok(false)) => {
                current += 1;
                "up to date:".to_owned()
            }
            Some(Err(error)) => {
                failed += 1;
                format!("FAILED ({error})")
            }
        };
        eprintln!("[{}/{total}] {outcome} {}", index + 1, file.display());
    }
    eprintln!(
        "Wrote {written}, up to date {current}, rejected {rejected}, failed {failed} of {total} photos."
    );
    if unreadable > 0 {
        bail!("{unreadable} subfolders could not be read");
    }
    if failed > 0 {
        bail!("{failed} of {total} photos failed");
    }
    Ok(())
}

/// Returns whether a smart preview was written.
fn refresh(previews: &SmartPreviews, file: &Path, force: bool) -> Result<bool, RefreshError> {
    // A LUT that cannot be copied is no reason to go without the smart preview.
    let shared = previews.share_luts(file);
    let needed = force || !previews.is_current(file)?;
    if needed {
        previews.write(file, None, &CancellationToken::new())?;
    }
    shared?;
    Ok(needed)
}

fn load_neural(arguments: &SmartPreviewArguments) -> Result<Arc<dyn NeuralModels>> {
    arguments
        .neural
        .load(&PluginsDirArgs::default().discover()?)
}

/// The demosaic asked for, or the editor's. Like in the editor, a saved neural choice without a
/// usable model falls back to a classic one.
fn demosaic(
    arguments: &SmartPreviewArguments,
    settings: &AppSettings,
) -> Result<(DemosaicAlgorithm, Option<Arc<dyn NeuralModels>>)> {
    if let Some(demosaic) = arguments.demosaic {
        let neural = match demosaic {
            CliDemosaic::Neural => Some(load_neural(arguments)?),
            _ => None,
        };
        return Ok((demosaic.into(), neural));
    }
    if settings.demosaic() != DemosaicAlgorithm::Neural {
        return Ok((settings.demosaic(), None));
    }
    match load_neural(arguments) {
        Ok(model) => Ok((DemosaicAlgorithm::Neural, Some(model))),
        Err(error) => {
            let (settings, warning) = settings::without_neural(settings, &format!("{error:#}"));
            if let Some(warning) = warning {
                eprintln!("{warning}");
            }
            Ok((settings.demosaic(), None))
        }
    }
}
