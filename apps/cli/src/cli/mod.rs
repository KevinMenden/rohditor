//! CLI facade: parses the arguments and dispatches to one module per subcommand.

mod args;
mod command;
mod demosaic_npy;
mod detail_compare;
mod detail_corpus;
mod develop;
mod export;
mod extract_preview;
mod highlight_compare;
mod index;
mod inputs;
mod inspect;
mod look_report;
mod lut;
mod mcp;
mod merge;
mod model;
mod neural_input;
mod npy;
mod output;
mod plugin;
mod plugin_params;
mod qualify;
mod quality_crops;
mod smart_preview;
mod values;
mod verify_libraw;

use std::io::{self};

use anyhow::Result;
use clap::Parser;
use rohditor_edit::NoiseReduction;
use tracing_subscriber::EnvFilter;

use args::{Cli, Command};
use command::command;
use demosaic_npy::{DemosaicNpy, demosaic_npy};
use detail_compare::{StageSettings, detail_compare};
use detail_corpus::detail_corpus;
use develop::develop;
use export::export;
use extract_preview::extract_preview;
use highlight_compare::highlight_compare;
use index::index;
use inspect::inspect;
use look_report::look_report;
use lut::lut;
use mcp::mcp;
use merge::merge;
use model::model;
use neural_input::neural_input_npy;
use plugin::{PluginsDirArgs, plugin};
use qualify::qualify_format;
use quality_crops::quality_crops;
use smart_preview::smart_preview;
use values::CliDemosaic;
use verify_libraw::verify_libraw;

pub(crate) fn run() -> Result<()> {
    initialize_tracing();
    let cli = Cli::parse();

    match cli.command {
        Command::Inspect {
            file,
            json,
            metadata_only,
        } => inspect(&file, json, metadata_only),
        Command::ExtractPreview {
            file,
            output,
            force,
        } => extract_preview(&file, &output, force),
        Command::Develop(arguments) => develop(&arguments),
        Command::Export(arguments) => export(&arguments),
        Command::Merge(arguments) => merge(&arguments),
        Command::RunPlugin(arguments) => command(&arguments),
        Command::SmartPreview(arguments) => smart_preview(&arguments),
        Command::QualityCrops {
            manifest,
            corpus,
            output,
            demosaic,
            force,
        } => quality_crops(&manifest, &corpus, &output, demosaic, force),
        Command::DetailCompare {
            stage,
            strength,
            detail,
            steps,
            demosaic,
            raw_dir,
        } => detail_compare(
            stage,
            StageSettings {
                strength,
                detail,
                steps,
                demosaic: demosaic.into(),
            },
            raw_dir.as_deref(),
        ),
        Command::DetailCorpus {
            manifest,
            corpus,
            output,
            demosaic,
            force,
        } => detail_corpus(&manifest, &corpus, &output, demosaic.into(), force),
        Command::HighlightCompare {
            manifest,
            corpus,
            output,
            demosaic,
            exposure,
            full_exports,
            force,
        } => highlight_compare(
            &manifest,
            &corpus,
            &output,
            demosaic.into(),
            exposure,
            full_exports,
            force,
        ),
        Command::LookReport {
            files,
            camera_profile,
            json,
        } => look_report(&files, camera_profile.as_deref(), json),
        Command::QualifyFormat {
            files,
            output,
            force,
        } => qualify_format(&files, &output, force),
        Command::VerifyLibraw {
            file,
            libraw_pgm,
            json,
            max_error,
            max_rmse,
        } => verify_libraw(&file, &libraw_pgm, json, max_error, max_rmse),
        Command::DemosaicNpy {
            input,
            wb,
            output,
            demosaic,
            neural,
            chroma,
            luminance,
            luminance_detail,
            force,
        } => demosaic_npy(&DemosaicNpy {
            input: &input,
            wb: &wb,
            output: &output,
            algorithm: demosaic.into(),
            neural: match demosaic {
                CliDemosaic::Neural => {
                    let plugins = PluginsDirArgs::default().discover()?;
                    Some(model::load_active(neural.load(&plugins)?.as_ref())?)
                }
                _ => None,
            },
            noise_reduction: NoiseReduction {
                chroma,
                luminance,
                luminance_detail,
                ..NoiseReduction::default()
            },
            force,
        }),
        Command::NeuralInputNpy {
            file,
            output,
            force,
        } => neural_input_npy(&file, &output, force),
        Command::Model { command } => model(&command),
        Command::Lut { command } => lut(&command),
        Command::Plugin { command } => plugin(&command),
        Command::Index { command } => index(&command),
        Command::Mcp {
            roots,
            allow_export,
        } => mcp(roots, allow_export),
    }
}

fn initialize_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("error"));
    let _subscriber_result = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(io::stderr)
        .try_init();
}
