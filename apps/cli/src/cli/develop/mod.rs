//! The `develop` subcommand: build a recipe from the arguments or load a saved one, render and
//! export.

mod args;
mod arguments;
mod gain_map;
mod plugin_edits;
mod recipe;
mod report;

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use rohditor_core::{
    CpuPipeline, ExportFormat, ExportImage, ExportReport, ExportSettings, LutSet, OpticsService,
    RenderOptions, export_image, paths_refer_to_same_file, resolve_camera_color,
};
use rohditor_edit::{
    EditRecipe, LensProfileSelection, LutLook, RenderingProfileSelection, WhiteBalance,
};
use rohditor_engine::pipeline::session_plugin_set;
use rohditor_engine::plugins::PluginRegistry;
use rohditor_gpu::{ExportRender, ExportRequest, FallbackExporter};
use rohditor_raw::{RawDecoder, RawFileInfo, RawFrame, RawlerDecoder};
use rohditor_sidecar::load_recipe_file;

use super::look_report::fit_recipe_camera_tone;
use super::lut;
use super::output::write_stdout;
use super::values::CliDemosaic;
pub(super) use args::DevelopArguments;
use arguments::{
    develop_export_settings, validate_highlight_options, white_balance_from_arguments,
};
use recipe::recipe_from_arguments;
use report::{Written, cpu_report, gpu_report};

/// Develop `arguments.file` with the recipe the arguments describe, export it to
/// `arguments.output` and print a summary of what ran where.
pub(super) fn develop(arguments: &DevelopArguments) -> Result<()> {
    let (file, output) = (arguments.file.as_path(), arguments.output.as_path());
    let settings = checked_export_settings(arguments)?;
    let mut recipe = match &arguments.recipe {
        Some(path) => load_recipe_file(path).context("could not load --recipe")?,
        None => recipe_from_arguments(arguments)?,
    };
    if arguments.demosaic.is_some() {
        // `--demosaic` wins over the edit.
        recipe.demosaic = None;
    }
    let plugins = arguments.plugins.discover()?;
    plugin_edits::append(&mut recipe, &arguments.plugin_edits, &plugins)?;
    for warning in plugins.check_recipe(&recipe) {
        eprintln!("warning: {warning}");
    }
    let luts = match &arguments.lut {
        Some(name) => choose_lut(&mut recipe, name, arguments.lut_amount)?,
        None => saved_lut(&recipe),
    };
    let pipeline = pipeline_for(&recipe, arguments, &plugins)?
        .with_plugins(session_plugin_set(&plugins))
        .with_luts(luts);

    let decoder = RawlerDecoder::default();
    let decode_started = Instant::now();
    let frame = decoder
        .decode(file)
        .with_context(|| format!("could not decode {} for development", file.display()))?;
    let decode_time = decode_started.elapsed();
    // A saved recipe already holds its white balance and camera look.
    if arguments.recipe.is_none() {
        resolve_white_balance(&mut recipe, arguments, &frame)?;
        if recipe.rendering.profile == RenderingProfileSelection::MATCHED {
            fit_recipe_camera_tone(&decoder, &pipeline, file, &frame, &mut recipe)?;
        }
    }

    let options = RenderOptions {
        raw_crop_policy: arguments.crop.into(),
        demosaic: arguments.demosaic.unwrap_or(CliDemosaic::Amaze).into(),
        output_policy: arguments.output_gamut.into(),
    };
    if let Some(warning) = pipeline.demosaic_warning(&frame, &recipe, options) {
        eprintln!("warning: {warning}");
    }
    let options = pipeline.options_for(&recipe, options);
    let request = ExportRequest {
        backend: arguments.processor.into(),
        pipeline: &pipeline,
        frame: &frame,
        recipe: &recipe,
        options,
        settings: &settings,
    };
    if let ExportFormat::GainMapJpeg { headroom_stops, .. } = settings.format {
        return gain_map::develop_gain_map(request, headroom_stops, output, decode_time);
    }
    let rendered = FallbackExporter::default()
        .render(request, |error| {
            eprintln!("GPU export unavailable; using CPU: {error}")
        })
        .with_context(|| format!("could not develop {}", file.display()))?;
    let result = match rendered {
        ExportRender::Gpu {
            result,
            capabilities,
        } => {
            let encode_started = Instant::now();
            let report = encode(output, &result.image, &frame.info, &settings)?;
            let written = Written {
                output,
                settings: &settings,
                report: &report,
                decode_time,
                encode_time: encode_started.elapsed(),
            };
            return write_stdout(&gpu_report(&written, &capabilities, &result));
        }
        ExportRender::Cpu { result, .. } => result,
    };
    // The CPU result can be large; free the sensor data before encoding.
    let source_info = frame.info.clone();
    drop(frame);
    let encode_started = Instant::now();
    let report = encode(output, &result.image, &source_info, &settings)?;
    let written = Written {
        output,
        settings: &settings,
        report: &report,
        decode_time,
        encode_time: encode_started.elapsed(),
    };
    write_stdout(&cpu_report(&written, options, &recipe, &result))
}

/// The export settings of `arguments`, once the highlight options are valid and the output
/// neither is the RAW file nor (without `--force`) already exists.
fn checked_export_settings(arguments: &DevelopArguments) -> Result<ExportSettings> {
    let (file, output) = (arguments.file.as_path(), arguments.output.as_path());
    validate_highlight_options(
        arguments.highlight_reconstruction,
        arguments.highlight_clip_threshold,
        arguments.highlight_detection_threshold,
    )?;
    let settings = develop_export_settings(output, arguments)?;
    if paths_refer_to_same_file(file, output).with_context(|| {
        format!(
            "could not compare RAW source {} with output {}",
            file.display(),
            output.display()
        )
    })? {
        bail!(
            "refusing to replace source RAW file {} with developed output",
            file.display()
        );
    }
    if !settings.collision.replaces_existing() && output.exists() {
        bail!(
            "output {} already exists; pass --force to replace it",
            output.display()
        );
    }
    Ok(settings)
}

/// The pipeline `recipe` needs: with the bundled Lensfun database when it asks for a Lensfun
/// profile, and with the neural demosaic model when the arguments or the recipe ask for it.
fn pipeline_for(
    recipe: &EditRecipe,
    arguments: &DevelopArguments,
    plugins: &PluginRegistry,
) -> Result<CpuPipeline> {
    let pipeline = match recipe.optics.profile {
        // Embedded corrections need no profile database.
        LensProfileSelection::Off | LensProfileSelection::Embedded => CpuPipeline::default(),
        LensProfileSelection::Automatic | LensProfileSelection::Lensfun { .. } => {
            let service = OpticsService::load_bundled()
                .context("could not load the bundled Lensfun profile database")?;
            CpuPipeline::new(Arc::new(service))
        }
    };
    let neural = if matches!(arguments.demosaic, Some(CliDemosaic::Neural)) {
        Some(arguments.neural.load(plugins)?)
    } else if let Some(method) = recipe.demosaic.as_ref().filter(|method| method.is_neural()) {
        (arguments.neural).load_for_edits(std::slice::from_ref(method), plugins)?
    } else {
        None
    };
    Ok(match neural {
        Some(neural) => pipeline.with_neural_models(neural),
        None => pipeline,
    })
}

/// Put the installed LUT `name` into `recipe` and load it.
fn choose_lut(recipe: &mut EditRecipe, name: &str, amount: f32) -> Result<LutSet> {
    let store = lut::installed();
    recipe.lut = Some(LutLook {
        amount,
        ..lut::find_by_name(&store, name)?.look()
    });
    recipe
        .validate()
        .context("could not validate the development recipe")?;
    match store.load_for(recipe) {
        (luts, None) => Ok(luts),
        (_, Some(warning)) => bail!("{warning}"),
    }
}

/// The LUT a saved `recipe` uses. As in every export, a missing one is only a warning.
fn saved_lut(recipe: &EditRecipe) -> LutSet {
    let (luts, warning) = lut::installed().load_for(recipe);
    if let Some(warning) = warning {
        eprintln!("warning: {warning}");
    }
    luts
}

/// Set the white balance of `recipe` from the arguments, relative to the as-shot balance of
/// `frame`, and validate the recipe again.
fn resolve_white_balance(
    recipe: &mut EditRecipe,
    arguments: &DevelopArguments,
    frame: &RawFrame,
) -> Result<()> {
    let as_shot_coordinates = resolve_camera_color(
        &frame.info.camera_calibration(),
        &recipe.color.camera_profile,
        WhiteBalance::AsShot,
    )
    .ok()
    .and_then(|resolved| resolved.as_shot_coordinates);
    recipe.color.white_balance = white_balance_from_arguments(arguments, as_shot_coordinates);
    recipe
        .validate()
        .context("could not validate the development recipe")
}

/// Write `image`, developed from the RAW file described by `source`, to `output`.
fn encode(
    output: &Path,
    image: &ExportImage,
    source: &RawFileInfo,
    settings: &ExportSettings,
) -> Result<ExportReport> {
    export_image(output, image, source, settings)
        .with_context(|| format!("could not export developed image to {}", output.display()))
}
