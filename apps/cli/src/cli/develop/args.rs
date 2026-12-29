//! The `develop` options, as clap parses them.

use std::path::PathBuf;

use clap::Args;
use rohditor_core::{
    HDR_HEADROOM_STOPS_MAX, HDR_HEADROOM_STOPS_MIN, JPEG_QUALITY_MAX, JPEG_QUALITY_MIN,
    OutputSharpening,
};
use rohditor_edit::{
    BLACKS_RANGE, CONTRAST_RANGE, EXPOSURE_EV_RANGE, HIGHLIGHTS_RANGE, LUT_AMOUNT_RANGE,
    SATURATION_RANGE, SHADOWS_RANGE, TINT_RANGE, VIBRANCE_RANGE, WHITES_RANGE,
};

use crate::cli::args::{parse_fit_box, parse_output_sharpening};
use crate::cli::develop::plugin_edits::PluginRequest;
use crate::cli::model::NeuralArgs;
use crate::cli::plugin::PluginsDirArgs;
use crate::cli::values::{
    CliBitDepth, CliColorSpace, CliCropPolicy, CliDemosaic, CliHighlightMethod, CliMetadata,
    CliOrientation, CliOutputGamut, CliRenderingProfile, CliTiffCompression, ExportProcessor,
    RgbMultipliers,
};

/// The arguments of `rohditor-cli develop`: the RAW file, the destination, the edits of the
/// recipe and the export settings.
#[derive(Debug, Clone, Args)]
pub(in crate::cli) struct DevelopArguments {
    /// RAW file to develop. Detection uses file contents, not this extension.
    #[arg(value_name = "FILE")]
    pub(in crate::cli) file: PathBuf,

    /// sRGB destination (`.jpg`, `.jpeg`, or `.png`).
    #[arg(value_name = "OUTPUT")]
    pub(in crate::cli) output: PathBuf,

    /// Develop with a saved recipe instead of the edit options below, which cannot be combined
    /// with it. Any `.rohdit` sidecar can serve as one, and it is used as saved, like
    /// `rohditor-cli export` does. `--plugin` adds to its plugin edits.
    #[arg(
        long,
        value_name = "FILE.rohdit",
        conflicts_with_all = [
            "exposure", "contrast", "highlights", "shadows", "whites", "blacks", "tone_points",
            "saturation", "vibrance", "lut", "lut_amount", "highlight_reconstruction",
            "highlight_clip_threshold", "highlight_detection_threshold", "white_balance",
            "camera_profile", "false_color_steps", "defringe_purple", "defringe_purple_hue",
            "defringe_green", "defringe_green_hue", "chroma_nr", "luma_nr", "luma_nr_detail",
            "neural_denoise", "capture_sharpening", "capture_amount", "capture_radius",
            "capture_noise_protection", "rendering_profile", "temperature", "tint",
            "lens_profile", "no_lens_distortion", "no_lens_vignetting", "no_lens_tca",
            "orientation",
        ]
    )]
    pub(in crate::cli) recipe: Option<PathBuf>,

    /// Apply an adjustment of a plugin, for example
    /// `rohditor.bw-mixer:red=0.6,normalize=false`. Repeat for more; they run in this order.
    ///
    /// ID is the plugin's id (see `rohditor-cli plugin list`), followed by `/ADJUSTMENT` when the
    /// plugin has more than one adjustment. A slider takes a number, a toggle `true` or `false`,
    /// and a choice the name of an option or its position, counted from 0. Controls left out keep
    /// their defaults. Runs on the CPU.
    #[arg(long = "plugin", value_name = "ID[/ADJUSTMENT][:KEY=VALUE,...]")]
    pub(in crate::cli) plugin_edits: Vec<PluginRequest>,

    #[command(flatten)]
    pub(in crate::cli) plugins: PluginsDirArgs,

    /// Exposure compensation in stops (-5 to +5).
    #[arg(long, default_value_t = EXPOSURE_EV_RANGE.neutral, allow_hyphen_values = true)]
    pub(in crate::cli) exposure: f32,

    /// Contrast in stops of slope around 18% gray (-1 to +1).
    #[arg(long, default_value_t = CONTRAST_RANGE.neutral, allow_hyphen_values = true)]
    pub(in crate::cli) contrast: f32,

    /// Recover or increase highlight luminance (-1 to +1).
    #[arg(long, default_value_t = HIGHLIGHTS_RANGE.neutral, allow_hyphen_values = true)]
    pub(in crate::cli) highlights: f32,

    /// Recover or increase shadow luminance (-1 to +1).
    #[arg(long, default_value_t = SHADOWS_RANGE.neutral, allow_hyphen_values = true)]
    pub(in crate::cli) shadows: f32,

    /// Adjust the brightest white tones (-1 to +1).
    #[arg(long, default_value_t = WHITES_RANGE.neutral, allow_hyphen_values = true)]
    pub(in crate::cli) whites: f32,

    /// Adjust the darkest black tones (-1 to +1).
    #[arg(long, default_value_t = BLACKS_RANGE.neutral, allow_hyphen_values = true)]
    pub(in crate::cli) blacks: f32,

    /// A tone curve point as sRGB-encoded `INPUT,OUTPUT` (0 to 1). The curve runs
    /// from (0,0) to (1,1); a point at input 0 or 1 replaces that end, so `0,0.1`
    /// lifts black. Repeat for more points, in input order.
    #[arg(long = "tone-point", value_name = "INPUT,OUTPUT", value_parser = parse_tone_point)]
    pub(in crate::cli) tone_points: Vec<[f32; 2]>,

    /// Rec.2020 luminance-relative saturation (0 to 2; 1 is neutral).
    #[arg(long, default_value_t = SATURATION_RANGE.neutral)]
    pub(in crate::cli) saturation: f32,

    /// Increase or reduce saturation preferentially in less-saturated colors (-1 to +1).
    #[arg(long, default_value_t = VIBRANCE_RANGE.neutral, allow_hyphen_values = true)]
    pub(in crate::cli) vibrance: f32,

    /// An installed LUT to apply after the other color edits, by name (see `rohditor-cli lut`).
    /// Runs on the CPU.
    #[arg(long, value_name = "NAME")]
    pub(in crate::cli) lut: Option<String>,

    /// How much of the LUT to mix in (0 to 1).
    #[arg(long, requires = "lut", default_value_t = LUT_AMOUNT_RANGE.neutral)]
    pub(in crate::cli) lut_amount: f32,

    /// RAW-stage highlight handling.
    #[arg(long, value_enum, default_value_t = CliHighlightMethod::Opposed)]
    pub(in crate::cli) highlight_reconstruction: CliHighlightMethod,

    /// Effective normalized white threshold for highlight clipping (0.5 to 1.5);
    /// levels resolve at threshold x 0.987 safety margin below nominal white.
    #[arg(
        long = "highlight-clip-threshold",
        alias = "highlight-threshold",
        allow_hyphen_values = true
    )]
    pub(in crate::cli) highlight_clip_threshold: Option<f32>,

    /// Camera-native detection threshold for Opposed (0.5 to 1.5);
    /// detection resolves at threshold x 0.987 safety margin below nominal white.
    #[arg(long, allow_hyphen_values = true)]
    pub(in crate::cli) highlight_detection_threshold: Option<f32>,

    /// R,G,B multipliers relative to the as-shot white balance.
    #[arg(long, value_name = "RED,GREEN,BLUE")]
    pub(in crate::cli) white_balance: Option<RgbMultipliers>,

    /// DNG Camera Profile (DCP) to embed in the recipe: its matrices, hue/saturation map, and look table.
    #[arg(long, value_name = "PROFILE.dcp")]
    pub(in crate::cli) camera_profile: Option<PathBuf>,

    /// Moiré / false-color suppression: median passes over the color
    /// differences (0 to 5; 0 is off). Runs on the CPU.
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u8).range(0..=5))]
    pub(in crate::cli) false_color_steps: u8,

    /// Purple defringe strength (0 to 1; 0 is off). Runs on the CPU.
    #[arg(long, default_value_t = 0.0)]
    pub(in crate::cli) defringe_purple: f32,

    /// Hue range of purple fringes in degrees, `START,END` (10 to 90 wide).
    #[arg(long, value_name = "START,END", default_value = "270,330", value_parser = parse_hue_range)]
    pub(in crate::cli) defringe_purple_hue: [f32; 2],

    /// Green defringe strength (0 to 1; 0 is off). Runs on the CPU.
    #[arg(long, default_value_t = 0.0)]
    pub(in crate::cli) defringe_green: f32,

    /// Hue range of green fringes in degrees, `START,END` (10 to 90 wide).
    #[arg(long, value_name = "START,END", default_value = "75,150", value_parser = parse_hue_range)]
    pub(in crate::cli) defringe_green_hue: [f32; 2],

    /// Chroma noise reduction strength (0 to 1; 0 is off). Runs on the CPU.
    #[arg(long, default_value_t = 0.0)]
    pub(in crate::cli) chroma_nr: f32,

    /// Luminance noise reduction strength (0 to 1; 0 is off). Runs on the CPU.
    #[arg(long, default_value_t = 0.0)]
    pub(in crate::cli) luma_nr: f32,
    /// Fine texture the luminance noise reduction keeps (0 to 1; higher keeps more).
    #[arg(long, default_value_t = 0.5)]
    pub(in crate::cli) luma_nr_detail: f32,
    /// Neural demosaic denoise strength (0 to 1; 1 is fully denoised, lower
    /// puts part of the removed noise back as grain). Only with `--demosaic neural`.
    #[arg(long, default_value_t = 1.0)]
    pub(in crate::cli) neural_denoise: f32,

    /// Enable source-resolution capture sharpening (eight RL iterations).
    #[arg(long)]
    pub(in crate::cli) capture_sharpening: bool,
    /// Capture sharpening blend (0 to 1).
    #[arg(long, default_value_t = 0.5)]
    pub(in crate::cli) capture_amount: f32,
    /// Capture Gaussian sigma in source pixels (0.3 to 1.2).
    #[arg(long, default_value_t = 0.6)]
    pub(in crate::cli) capture_radius: f32,
    /// Suppress sharpening in low-contrast/noisy areas (0 to 1).
    #[arg(long, default_value_t = 0.5)]
    pub(in crate::cli) capture_noise_protection: f32,

    /// Base rendering: Matched (tone and color fitted to the camera JPEG),
    /// Standard tone rendering, or Neutral identity rendering.
    #[arg(long, value_enum, default_value_t = CliRenderingProfile::Matched)]
    pub(in crate::cli) rendering_profile: CliRenderingProfile,

    /// Gamut handling into the output color space after rendering and
    /// creative edits.
    #[arg(long, value_enum, default_value_t = CliOutputGamut::Clip)]
    pub(in crate::cli) output_gamut: CliOutputGamut,

    /// Color space of the developed file; its ICC profile is embedded.
    #[arg(long, value_enum, default_value_t = CliColorSpace::Srgb)]
    pub(in crate::cli) color_space: CliColorSpace,

    /// Color execution backend for full-resolution export.
    #[arg(long, value_enum, default_value_t = ExportProcessor::Auto)]
    pub(in crate::cli) processor: ExportProcessor,

    /// Absolute camera-calibrated white-balance temperature in Kelvin
    /// (2000 to 25000). If omitted, the source's As Shot estimate is used.
    #[arg(long, allow_hyphen_values = true)]
    pub(in crate::cli) temperature: Option<f32>,

    /// Green/magenta tint offset from As Shot (-1 to +1); implies
    /// Temperature/Tint white balance.
    #[arg(long, default_value_t = TINT_RANGE.neutral, allow_hyphen_values = true)]
    pub(in crate::cli) tint: f32,

    /// RAW sensor crop policy, applied before normalization.
    #[arg(long, value_enum, default_value_t = CliCropPolicy::Recommended)]
    pub(in crate::cli) crop: CliCropPolicy,

    /// Demosaic algorithm (default: the one the edit of `--recipe` names, else amaze).
    #[arg(long, value_enum)]
    pub(in crate::cli) demosaic: Option<CliDemosaic>,

    #[command(flatten)]
    pub(in crate::cli) neural: NeuralArgs,

    /// Lens profile selection: off, auto (the corrections embedded in the
    /// file, else Lensfun), embedded, or a stable Lensfun profile ID.
    #[arg(long, default_value = "off")]
    pub(in crate::cli) lens_profile: String,

    /// Do not apply the selected profile's distortion correction.
    #[arg(long)]
    pub(in crate::cli) no_lens_distortion: bool,

    /// Do not apply the selected profile's vignetting correction.
    #[arg(long)]
    pub(in crate::cli) no_lens_vignetting: bool,

    /// Do not apply the selected profile's chromatic-aberration correction.
    #[arg(long)]
    pub(in crate::cli) no_lens_tca: bool,

    /// Replace the RAW orientation metadata with an explicit transform.
    #[arg(long, value_enum)]
    pub(in crate::cli) orientation: Option<CliOrientation>,

    /// JPEG quality from 1 (smallest) to 100 (highest); JPEG only.
    #[arg(
        long,
        value_name = "1-100",
        value_parser = clap::value_parser!(u8).range(i64::from(JPEG_QUALITY_MIN)..=i64::from(JPEG_QUALITY_MAX))
    )]
    pub(in crate::cli) jpeg_quality: Option<u8>,

    /// Write an HDR gain-map JPEG whose highlights reach this many stops above diffuse
    /// white on an HDR display; JPEG only. Pair it with `--color-space display-p3`.
    #[arg(
        long,
        value_name = "STOPS",
        value_parser = clap::value_parser!(u8).range(i64::from(HDR_HEADROOM_STOPS_MIN)..=i64::from(HDR_HEADROOM_STOPS_MAX))
    )]
    pub(in crate::cli) hdr_headroom: Option<u8>,

    /// Integer sample depth; PNG and TIFF only (default: 8).
    #[arg(long, value_enum, value_name = "8|16")]
    pub(in crate::cli) bit_depth: Option<CliBitDepth>,

    /// TIFF strip compression; TIFF only (default: deflate).
    #[arg(long, value_enum)]
    pub(in crate::cli) tiff_compression: Option<CliTiffCompression>,

    /// Resize so the longer edge has this many pixels (never upscales).
    #[arg(long, value_name = "PIXELS", conflicts_with = "fit", value_parser = clap::value_parser!(u32).range(1..))]
    pub(in crate::cli) long_edge: Option<u32>,

    /// Resize to fit inside a WxH bounding box (never upscales).
    #[arg(long, value_name = "WxH", value_parser = parse_fit_box)]
    pub(in crate::cli) fit: Option<(u32, u32)>,

    /// Sharpen after resizing: MEDIUM[:STRENGTH] with medium screen, matte
    /// or glossy and strength low, standard (default) or high.
    #[arg(long, value_name = "MEDIUM[:STRENGTH]", value_parser = parse_output_sharpening)]
    pub(in crate::cli) output_sharpen: Option<OutputSharpening>,

    /// Apply deterministic ordered dithering before integer quantization.
    #[arg(long)]
    pub(in crate::cli) dither: bool,

    /// Preserve selected safe capture EXIF fields or omit source metadata.
    #[arg(long, value_enum, default_value_t = CliMetadata::Safe)]
    pub(in crate::cli) metadata: CliMetadata,

    /// Replace an existing output file.
    #[arg(long)]
    pub(in crate::cli) force: bool,
}

/// Parse `START,END` degrees. Range checks are left to recipe validation.
fn parse_hue_range(value: &str) -> Result<[f32; 2], String> {
    parse_pair(value, "expected START,END in degrees")
}

fn parse_tone_point(value: &str) -> Result<[f32; 2], String> {
    parse_pair(value, "expected INPUT,OUTPUT from 0 to 1")
}

/// Two comma-separated numbers.
fn parse_pair(value: &str, expected: &str) -> Result<[f32; 2], String> {
    let (start, end) = value.split_once(',').ok_or_else(|| expected.to_owned())?;
    let parse = |text: &str| {
        text.trim()
            .parse::<f32>()
            .map_err(|error| error.to_string())
    };
    Ok([parse(start)?, parse(end)?])
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};

    use crate::cli::args::Cli;

    #[test]
    fn a_saved_recipe_is_not_mixed_with_edit_options_but_takes_plugins() {
        let parse = |extra: &[&str]| {
            let develop = ["rohditor-cli", "develop", "a.arw", "a.jpg"];
            Cli::try_parse_from([&develop[..], &["--recipe", "a.arw.rohdit"], extra].concat())
        };
        assert!(parse(&["--plugin", "p:gain=1", "--demosaic", "rcd"]).is_ok());
        for edit in [
            &["--exposure", "1"][..],
            &["--lut", "Film"],
            &["--rendering-profile", "neutral"],
            &["--no-lens-tca"],
        ] {
            assert!(parse(edit).is_err(), "{edit:?}");
        }
    }

    /// `--recipe` replaces the edit options, so one that did not conflict would be ignored. A new
    /// option either conflicts or, when it does not edit the recipe, is listed here.
    #[test]
    fn every_option_conflicts_with_a_saved_recipe_or_is_not_an_edit() {
        let not_edits = [
            "file",
            "output",
            "recipe",
            "plugin_edits",
            "plugins_dir",
            "output_gamut",
            "color_space",
            "processor",
            "crop",
            "demosaic",
            "model",
            "cpu",
            "jpeg_quality",
            "hdr_headroom",
            "bit_depth",
            "tiff_compression",
            "long_edge",
            "fit",
            "output_sharpen",
            "dither",
            "metadata",
            "force",
        ];
        let cli = Cli::command();
        let develop = cli.find_subcommand("develop").expect("develop command");
        let recipe = (develop.get_arguments())
            .find(|argument| argument.get_id() == "recipe")
            .expect("--recipe");
        let conflicts = develop.get_arg_conflicts_with(recipe);
        for argument in develop.get_arguments() {
            let id = argument.get_id();
            let conflicts = conflicts.iter().any(|other| other.get_id() == id);
            let not_edit = not_edits.iter().any(|other| id == other);
            assert!(conflicts != not_edit, "classify the option {id}");
        }
    }
}
