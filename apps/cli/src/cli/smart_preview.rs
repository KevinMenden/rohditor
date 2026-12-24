//! `smart-preview`: write the **Smart previews** of a folder for the phone app.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, bail};
use clap::Args;
use rohditor_app_dirs::AppDirs;
use rohditor_catalog::list_folder;
use rohditor_core::{CancellationToken, RenderOptions};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_engine::luts::LutLibrary;
use rohditor_engine::noise_cache::NoiseCache;
use rohditor_engine::pipeline::session_pipeline;
use rohditor_engine::settings::{self, AppSettings};
use rohditor_engine::smart_previews::{RefreshError, SmartPreviews};
use rohditor_neural::NeuralDemosaicer;
use rohditor_raw::RawlerDecoder;

use super::model::NeuralArgs;
use super::plugin::PluginsDirArgs;
use super::values::CliDemosaic;

/// Write a smart preview (`<name>.rohsmart`) beside every RAW file of a folder that has none, or
/// whose saved edit changed in a way that needs a new one. Subfolders are left out.
///
/// The LUTs of the photos are copied into the folder too, for the phone app.
///
/// Files are replaced whole, so the command can be interrupted and run again.
#[derive(Debug, Clone, Args)]
pub(super) struct SmartPreviewArguments {
    #[arg(value_name = "FOLDER")]
    folder: PathBuf,

    /// Also rewrite the smart previews that are up to date.
    #[arg(long)]
    force: bool,

    /// Demosaic algorithm (default: the one chosen in the editor's settings, so that the editor
    /// does not write the files again).
    #[arg(long, value_enum)]
    demosaic: Option<CliDemosaic>,

    #[command(flatten)]
    neural: NeuralArgs,
}

pub(super) fn smart_preview(arguments: &SmartPreviewArguments) -> Result<()> {
    let files = list_folder(&arguments.folder)?.files;
    if files.is_empty() {
        bail!("no supported RAW files in {}", arguments.folder.display());
    }
    let directories = AppDirs::locate();
    let settings = settings::load(directories.config.as_deref()).settings;
    let (demosaic, neural) = demosaic(arguments, &settings)?;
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

    let (mut written, mut current, mut failed) = (0, 0, 0);
    let total = files.len();
    for (index, file) in files.iter().enumerate() {
        let outcome = match refresh(&previews, file, arguments.force) {
            Ok(true) => {
                written += 1;
                "wrote the smart preview of".to_owned()
            }
            Ok(false) => {
                current += 1;
                "up to date:".to_owned()
            }
            Err(error) => {
                failed += 1;
                format!("FAILED ({error})")
            }
        };
        eprintln!("[{}/{total}] {outcome} {}", index + 1, file.display());
    }
    eprintln!("Wrote {written}, up to date {current}, failed {failed} of {total} photos.");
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

fn load_neural(arguments: &SmartPreviewArguments) -> Result<Arc<NeuralDemosaicer>> {
    arguments
        .neural
        .load(&PluginsDirArgs::default().discover()?)
}

/// The demosaic asked for, or the editor's. Like in the editor, a saved neural choice without a
/// usable model falls back to a classic one.
fn demosaic(
    arguments: &SmartPreviewArguments,
    settings: &AppSettings,
) -> Result<(DemosaicAlgorithm, Option<Arc<NeuralDemosaicer>>)> {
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
