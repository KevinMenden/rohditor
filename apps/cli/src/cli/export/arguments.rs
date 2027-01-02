//! The `export` options and how they map to the engine's batch request.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use rohditor_core::{
    CollisionPolicy, DitherMode, ExportDestination, ExportFolder, ExportFormat, ExportNaming,
    ExportSettings, FileNameTemplate, JPEG_QUALITY_DEFAULT, JPEG_QUALITY_MAX, JPEG_QUALITY_MIN,
    OutputSharpening, OutputSize, PhotoNameInfo, PluginSet, RenderOptions, TiffCompression,
};
use rohditor_edit::DemosaicMethod;
use rohditor_engine::batch_export::{BatchRequest, RecipeSource};
use rohditor_engine::export_choices::ExportChoices;
use rohditor_engine::luts::LutStore;
use rohditor_engine::plugins::PluginRegistry;
use rohditor_engine::settings;
use rohditor_sidecar::load_recipe_file;

use super::format::{CliFormat, parse_format, plugin_format};
use crate::cli::args::{parse_fit_box, parse_output_sharpening};
use crate::cli::model::{NeuralArgs, load_upscaler, neural_method};
use crate::cli::plugin::PluginsDirArgs;
use crate::cli::values::{
    CliBitDepth, CliColorSpace, CliCropPolicy, CliDemosaic, CliMetadata, CliOutputGamut,
    CliTiffCompression, CliUpscale, ExportProcessor,
};

/// What to do when an output file already exists.
#[derive(Debug, Clone, Copy, Default, ValueEnum)]
pub(super) enum CliCollision {
    /// Leave the existing file alone and skip that photo.
    #[default]
    Skip,
    /// Replace the existing file.
    Overwrite,
    /// Write `name-1`, `name-2`, ... instead.
    Rename,
}

impl From<CliCollision> for CollisionPolicy {
    fn from(value: CliCollision) -> Self {
        match value {
            CliCollision::Skip => Self::Skip,
            CliCollision::Overwrite => Self::Overwrite,
            CliCollision::Rename => Self::AutoRename,
        }
    }
}

/// Export many RAW files with the engine's batch queue, the same one the
/// desktop app uses.
///
/// Each photo is developed with its saved recipe (the `.rohdit` sidecar next
/// to it), or with the defaults a newly opened photo starts from when it has
/// none. A photo that fails is reported and the batch carries on; the exit
/// status is non-zero when any photo failed.
///
/// Works on the original photo itself; **Virtual copies** can be added later.
#[derive(Debug, Clone, Args)]
pub(in crate::cli) struct ExportArguments {
    /// RAW files, folders of RAW files, or quoted glob patterns such as
    /// 'shoot/**/*.ARW'. A file named explicitly is exported whatever its
    /// extension; one that is not a RAW file is reported as failed. Output
    /// file names are printed on stdout.
    #[arg(value_name = "INPUT", required = true)]
    pub(super) inputs: Vec<PathBuf>,

    /// Also export the RAW files in the subfolders of the folders given.
    #[arg(short, long)]
    pub(super) recursive: bool,

    /// Use this recipe file for every photo instead of its own sidecar. Any
    /// `.rohdit` sidecar can serve as one.
    #[arg(long, value_name = "FILE.rohdit")]
    recipe: Option<PathBuf>,

    /// Export with a saved export preset (from the editor's configuration folder) instead of
    /// the options below, which cannot be combined with it. `--destination` still applies.
    /// Without a preset, the options below start from their defaults, not from the editor's
    /// last export.
    #[arg(
        long,
        value_name = "NAME",
        conflicts_with_all = [
            "format", "format_option", "name_template", "on_collision", "jpeg_quality", "bit_depth",
            "tiff_compression", "long_edge", "fit", "output_sharpen", "dither", "metadata",
            "no_description", "color_space", "upscale",
        ]
    )]
    preset: Option<String>,

    /// Output format: jpeg, png or tiff, or a format of an installed plugin as
    /// PLUGIN:FORMAT, such as rohditor.webp-export:webp.
    #[arg(long, value_name = "FORMAT", value_parser = parse_format, default_value = "jpeg")]
    format: CliFormat,

    /// An option of a plugin's format as ID=VALUE; can be repeated. A slider takes a number, a
    /// toggle true or false, and a choice the name of an option or its position, counted from 0.
    #[arg(long, value_name = "ID=VALUE")]
    format_option: Vec<String>,

    /// Folder for the exports (default: next to each source photo).
    #[arg(long, value_name = "DIR")]
    destination: Option<PathBuf>,

    /// File name without extension. Tokens: {name}, {seq}, {seq:4} (zero
    /// padded), {date} and {camera}.
    #[arg(long, value_name = "TEMPLATE", default_value = "{name}-edited")]
    name_template: String,

    /// What to do when an output file already exists.
    #[arg(long, value_enum, default_value_t = CliCollision::Skip)]
    on_collision: CliCollision,

    /// JPEG quality from 1 (smallest) to 100 (highest); JPEG only.
    #[arg(
        long,
        value_name = "1-100",
        value_parser = clap::value_parser!(u8).range(i64::from(JPEG_QUALITY_MIN)..=i64::from(JPEG_QUALITY_MAX))
    )]
    jpeg_quality: Option<u8>,

    /// Integer sample depth; PNG, TIFF and plugin formats that offer it (default: 8, or the
    /// plugin's).
    #[arg(long, value_enum, value_name = "8|16")]
    bit_depth: Option<CliBitDepth>,

    /// TIFF strip compression; TIFF only (default: deflate).
    #[arg(long, value_enum)]
    tiff_compression: Option<CliTiffCompression>,

    /// Resize so the longer edge has this many pixels (never upscales).
    #[arg(long, value_name = "PIXELS", conflicts_with = "fit", value_parser = clap::value_parser!(u32).range(1..))]
    long_edge: Option<u32>,

    /// Resize to fit inside a WxH bounding box (never upscales).
    #[arg(long, value_name = "WxH", value_parser = parse_fit_box)]
    fit: Option<(u32, u32)>,

    /// Sharpen after resizing: MEDIUM[:STRENGTH] with medium screen, matte
    /// or glossy and strength low, standard (default) or high.
    #[arg(long, value_name = "MEDIUM[:STRENGTH]", value_parser = parse_output_sharpening)]
    output_sharpen: Option<OutputSharpening>,

    /// Apply deterministic ordered dithering before integer quantization.
    #[arg(long)]
    dither: bool,

    /// Write selected safe capture EXIF fields and the photo's title, caption, keywords,
    /// creator and copyright, or no metadata at all. The creator and copyright set in the
    /// editor's settings are used for photos without their own.
    #[arg(long, value_enum, default_value_t = CliMetadata::Safe)]
    metadata: CliMetadata,

    /// Leave out the title, caption, keywords, creator and copyright, and write only the
    /// capture fields.
    #[arg(long)]
    no_description: bool,

    /// Color execution backend. `auto` uses the GPU and falls back to the CPU.
    #[arg(long, value_enum, default_value_t = ExportProcessor::Auto)]
    processor: ExportProcessor,

    /// Demosaic algorithm for every photo (default: the one the edit of a photo names, else
    /// amaze).
    #[arg(long, value_enum)]
    pub(super) demosaic: Option<CliDemosaic>,

    #[command(flatten)]
    pub(super) neural: NeuralArgs,

    #[command(flatten)]
    pub(super) plugins: PluginsDirArgs,

    /// RAW sensor crop policy, applied before normalization.
    #[arg(long, value_enum, default_value_t = CliCropPolicy::Recommended)]
    crop: CliCropPolicy,

    /// Gamut handling into the output color space after rendering and
    /// creative edits.
    #[arg(long, value_enum, default_value_t = CliOutputGamut::Clip)]
    output_gamut: CliOutputGamut,

    /// Color space of the exported files; its ICC profile is embedded.
    #[arg(long, value_enum, default_value_t = CliColorSpace::Srgb)]
    color_space: CliColorSpace,

    /// Optional post-render AI upscaling (needs an installed upscale `.dtmodel`
    /// package or `--upscale-model`).
    #[arg(long, value_enum, value_name = "2x|4x")]
    upscale: Option<CliUpscale>,

    /// Extracted upscale `.dtmodel` package directory for `--upscale` instead of
    /// the active installed model.
    #[arg(long = "upscale-model", value_name = "DIR")]
    upscale_model: Option<PathBuf>,
}

impl ExportArguments {
    /// How the edits of `files`, or the one of `--recipe`, ask for the neural demosaic.
    /// `--demosaic` wins over the edits.
    pub(super) fn neural_methods(&self, files: &[PathBuf]) -> Vec<DemosaicMethod> {
        if self.demosaic.is_some() {
            return Vec::new();
        }
        match &self.recipe {
            // A file that cannot be loaded is reported by [`Self::request`].
            Some(path) => (load_recipe_file(path).ok())
                .and_then(|recipe| recipe.demosaic)
                .filter(DemosaicMethod::is_neural)
                .into_iter()
                .collect(),
            None => files
                .iter()
                .filter_map(|file| neural_method(file))
                .collect(),
        }
    }

    /// Everything but the photos: format and size, naming, recipe and render
    /// choices. Rejects inconsistent options before any file is touched. `config_directory`
    /// is where the desktop app keeps its settings and export presets, `plugins` provide models,
    /// and `formats` is their loaded set, which provides more formats.
    pub(super) fn request(
        &self,
        photos: Vec<PhotoNameInfo>,
        config_directory: Option<&Path>,
        plugins: &PluginRegistry,
        formats: &PluginSet,
    ) -> Result<BatchRequest> {
        let (settings, naming) = match &self.preset {
            Some(name) => self.preset_settings(name, config_directory)?,
            None => (self.export_settings(formats)?, self.export_naming()?),
        };
        let recipe = match &self.recipe {
            Some(path) => RecipeSource::Fixed(Box::new(
                load_recipe_file(path).context("could not load --recipe")?,
            )),
            None => RecipeSource::Sidecar,
        };
        let upscaler = match settings.upscale {
            Some(factor) => Some(load_upscaler(
                self.upscale_model.as_deref(),
                factor,
                self.neural.backend(),
                plugins,
            )?),
            None => None,
        };
        Ok(BatchRequest {
            photos,
            settings,
            naming,
            render_options: RenderOptions {
                raw_crop_policy: self.crop.into(),
                demosaic: self.demosaic.unwrap_or(CliDemosaic::Amaze).into(),
                output_policy: self.output_gamut.into(),
            },
            ignore_recipe_demosaic: self.demosaic.is_some(),
            backend: self.processor.into(),
            recipe,
            // The command line does not keep estimates and fits between runs.
            noise_cache: None,
            camera_look_cache: None,
            upscaler,
            credits: settings::load(config_directory)
                .settings
                .export_credits()
                .clone(),
            luts: LutStore::open(config_directory),
        })
    }

    /// The settings and naming of the saved export preset `name`; `--destination` replaces its
    /// folder.
    fn preset_settings(
        &self,
        name: &str,
        config_directory: Option<&Path>,
    ) -> Result<(ExportSettings, ExportNaming)> {
        let choices = ExportChoices::starting_point(config_directory, Some(name))
            .map_err(anyhow::Error::msg)?;
        let mut naming = choices
            .naming
            .naming()
            .context("the preset's file name template is invalid")?;
        if let Some(folder) = &self.destination {
            naming.destination.folder = ExportFolder::Fixed(folder.clone());
        }
        Ok((choices.options.core(), naming))
    }

    fn export_naming(&self) -> Result<ExportNaming> {
        let template =
            FileNameTemplate::parse(&self.name_template).context("invalid --name-template")?;
        Ok(ExportNaming {
            template,
            destination: ExportDestination {
                folder: self
                    .destination
                    .clone()
                    .map_or(ExportFolder::NextToSource, ExportFolder::Fixed),
                subfolder: None,
            },
            collision: self.on_collision.into(),
            ..ExportNaming::default()
        })
    }

    fn export_settings(&self, plugins: &PluginSet) -> Result<ExportSettings> {
        let format = match &self.format {
            CliFormat::Jpeg => ExportFormat::Jpeg {
                quality: self.jpeg_quality.unwrap_or(JPEG_QUALITY_DEFAULT),
            },
            CliFormat::Png => ExportFormat::Png {
                bit_depth: self.bit_depth.unwrap_or(CliBitDepth::Eight).into(),
            },
            CliFormat::Tiff => ExportFormat::Tiff {
                bit_depth: self.bit_depth.unwrap_or(CliBitDepth::Eight).into(),
                compression: self
                    .tiff_compression
                    .map_or_else(TiffCompression::default, Into::into),
            },
            CliFormat::Plugin {
                plugin_id,
                contribution,
            } => ExportFormat::Plugin(plugin_format(
                plugin_id,
                contribution,
                self.bit_depth.map(Into::into),
                &self.format_option,
                plugins,
            )?),
        };
        let is_jpeg = matches!(self.format, CliFormat::Jpeg);
        if !is_jpeg && self.jpeg_quality.is_some() {
            bail!("--jpeg-quality can only be used with --format jpeg");
        }
        if is_jpeg && self.bit_depth.is_some() {
            bail!("--bit-depth cannot be used with --format jpeg");
        }
        if !matches!(self.format, CliFormat::Tiff) && self.tiff_compression.is_some() {
            bail!("--tiff-compression can only be used with --format tiff");
        }
        if !matches!(self.format, CliFormat::Plugin { .. }) && !self.format_option.is_empty() {
            bail!("--format-option can only be used with a plugin's --format");
        }
        if self.upscale_model.is_some() && self.upscale.is_none() {
            bail!("--upscale-model requires --upscale");
        }
        Ok(ExportSettings {
            format,
            dithering: if self.dither {
                DitherMode::Ordered8x8
            } else {
                DitherMode::None
            },
            metadata: self.metadata.into(),
            descriptive_metadata: !self.no_description
                && !matches!(self.metadata, CliMetadata::None),
            // The request's naming carries the real policy.
            collision: CollisionPolicy::default(),
            size: match (self.long_edge, self.fit) {
                (Some(pixels), _) => OutputSize::LongEdge { pixels },
                (None, Some((width, height))) => OutputSize::Fit { width, height },
                (None, None) => OutputSize::Original,
            },
            sharpening: self.output_sharpen,
            color_space: self.color_space.into(),
            upscale: self.upscale.map(Into::into),
        })
    }
}
