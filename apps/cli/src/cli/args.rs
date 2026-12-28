//! The clap definitions: the `Cli` parser, its `Command` subcommands and their value parsers.

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use rohditor_core::{OutputMedium, OutputSharpening, OutputSharpeningStrength};
use rohditor_edit::NoiseReduction;

use super::command::CommandArguments;
use super::detail_compare::DetailStage;
use super::develop::DevelopArguments;
use super::export::ExportArguments;
use super::index::IndexCommand;
use super::lut::LutCommand;
use super::merge::MergeArguments;
use super::model::{ModelCommand, NeuralArgs};
use super::plugin::PluginCommand;
use super::smart_preview::SmartPreviewArguments;
use super::values::CliDemosaic;

#[derive(Debug, Parser)]
#[command(
    name = "rohditor-cli",
    version,
    about = "Headless tools for Rohditor RAW files"
)]
pub(super) struct Cli {
    #[command(subcommand)]
    pub(super) command: Command,
}

// Parsed once at startup; boxing the large `Develop` arguments would only add noise.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand)]
pub(super) enum Command {
    /// Inspect normalized metadata and, by default, decode the sensor mosaic.
    Inspect {
        /// RAW file to inspect. Detection uses file contents, not this extension.
        #[arg(value_name = "FILE")]
        file: PathBuf,

        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,

        /// Skip full sensor decoding and only probe metadata.
        #[arg(long)]
        metadata_only: bool,
    },

    /// Extract the embedded loading preview without developing the RAW mosaic.
    ExtractPreview {
        /// RAW file containing the preview.
        #[arg(value_name = "FILE")]
        file: PathBuf,

        /// JPEG destination (`.jpg` or `.jpeg`).
        #[arg(value_name = "OUTPUT")]
        output: PathBuf,

        /// Replace an existing output file.
        #[arg(long)]
        force: bool,
    },

    /// Develop the RAW mosaic and transactionally export an sRGB JPEG or PNG.
    Develop(DevelopArguments),

    /// Develop and export many RAW files at once with their saved recipes.
    Export(ExportArguments),

    /// Merge several photos of the same scene into one new DNG.
    Merge(MergeArguments),

    /// Run a command of a plugin on photos and save its changes as their edits.
    #[command(name = "command")]
    RunPlugin(CommandArguments),

    /// Write the smart previews of a folder, which the phone app edits instead of the RAW files.
    SmartPreview(SmartPreviewArguments),

    /// Emit named 100% and 200% neutral crops for Phase 9 quality review.
    QualityCrops {
        /// JSON manifest containing private source names and crop coordinates.
        #[arg(value_name = "MANIFEST")]
        manifest: PathBuf,

        /// Directory containing the private RAW sources named by the manifest.
        #[arg(value_name = "CORPUS_DIR")]
        corpus: PathBuf,

        /// Destination directory for generated PNGs and report.json.
        #[arg(value_name = "OUTPUT_DIR")]
        output: PathBuf,

        /// CPU demosaic algorithm under review.
        #[arg(long, value_enum, default_value_t = CliDemosaic::Amaze)]
        demosaic: CliDemosaic,

        /// Replace existing generated crops and report.json.
        #[arg(long)]
        force: bool,
    },

    /// Score a detail stage (default: no-op baseline) on the synthetic
    /// ground-truth scenes at several noise levels, and print a score table.
    DetailCompare {
        /// Stage to evaluate.
        #[arg(long, value_enum, default_value_t = DetailStage::Noop)]
        stage: DetailStage,

        /// Stage strength in 0..=1, for stages that have one.
        #[arg(long, default_value_t = 0.5)]
        strength: f32,

        /// Texture preservation in 0..=1, for stages that have one.
        #[arg(long, default_value_t = 0.5)]
        detail: f32,

        /// Median passes of the false-color stages (0 to 5).
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(0..=5))]
        steps: u8,

        /// Demosaic the synthetic scenes go through before the stage.
        #[arg(long, value_enum, default_value_t = CliDemosaic::Bilinear)]
        demosaic: CliDemosaic,

        /// Also score every readable RAW file in this directory.
        #[arg(long, value_name = "RAW_DIR")]
        raw_dir: Option<PathBuf>,
    },

    /// Render a grid of detail settings (noise reduction, false color,
    /// defringe, capture sharpening) on the quality-crop manifest, and write
    /// 1:1 before/after sheets with the noise profile and timings per file.
    DetailCorpus {
        /// JSON manifest containing private source names and crop coordinates.
        #[arg(value_name = "MANIFEST")]
        manifest: PathBuf,

        /// Directory containing the private RAW sources named by the manifest.
        #[arg(value_name = "CORPUS_DIR")]
        corpus: PathBuf,

        /// Destination directory for the sheet PNGs and report.json.
        #[arg(value_name = "OUTPUT_DIR")]
        output: PathBuf,

        /// CPU demosaic algorithm used for every preset.
        #[arg(long, value_enum, default_value_t = CliDemosaic::Amaze)]
        demosaic: CliDemosaic,

        /// Replace existing generated files and report.json.
        #[arg(long)]
        force: bool,
    },

    /// Render every highlight method on the quality-crop manifest and report
    /// reconstruction counts, scratch bytes, wall time, and differences from Clip.
    HighlightCompare {
        /// JSON manifest containing private source names and crop coordinates.
        #[arg(value_name = "MANIFEST")]
        manifest: PathBuf,

        /// Directory containing the private RAW sources named by the manifest.
        #[arg(value_name = "CORPUS_DIR")]
        corpus: PathBuf,

        /// Destination directory for per-method crop PNGs and report.json.
        #[arg(value_name = "OUTPUT_DIR")]
        output: PathBuf,

        /// CPU demosaic algorithm used for every method.
        #[arg(long, value_enum, default_value_t = CliDemosaic::Amaze)]
        demosaic: CliDemosaic,

        /// Exposure in EV applied to every method. A negative value shows what
        /// a method leaves above display white.
        #[arg(
            long,
            value_name = "EV",
            default_value_t = 0.0,
            allow_negative_numbers = true
        )]
        exposure: f32,

        /// Also write each method's full-resolution PNG export.
        #[arg(long)]
        full_exports: bool,

        /// Replace existing generated files and report.json.
        #[arg(long)]
        force: bool,
    },

    /// Compare Neutral, Standard and camera-matched renderings with each RAW's
    /// embedded camera JPEG and report the tone and color error.
    LookReport {
        /// RAW files to measure. Each must contain an embedded JPEG preview.
        #[arg(value_name = "FILE", required = true)]
        files: Vec<PathBuf>,

        /// Render with this DCP camera profile instead of the built-in matrices.
        #[arg(long, value_name = "DCP")]
        camera_profile: Option<PathBuf>,

        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Run the RAW format qualification checklist (`crates/raw/QUALIFICATION.md`)
    /// on a set of files: a pass/fail report plus images for visual review.
    QualifyFormat {
        /// RAW files to qualify, ideally several bodies and shooting modes.
        #[arg(value_name = "FILE", required = true)]
        files: Vec<PathBuf>,

        /// Directory for `report.md`, `report.json` and the review images.
        #[arg(long, value_name = "DIR")]
        output: PathBuf,

        /// Replace an existing report and images.
        #[arg(long)]
        force: bool,
    },

    /// Compare Rohditor's decoded sensor mosaic with LibRaw unprocessed_raw PGM output.
    VerifyLibraw {
        /// RAW source decoded by Rohditor/rawler.
        #[arg(value_name = "FILE")]
        file: PathBuf,

        /// 16-bit PGM emitted by LibRaw's unprocessed_raw sample tool.
        #[arg(value_name = "LIBRAW_PGM")]
        libraw_pgm: PathBuf,

        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,

        /// Largest accepted per-sample decoder difference in digital numbers.
        #[arg(long, default_value_t = 8)]
        max_error: u16,

        /// Largest accepted aggregate decoder RMSE in digital numbers.
        #[arg(long, default_value_t = 1.1)]
        max_rmse: f64,
    },

    /// Demosaic contract-scaled `.npy` mosaics ([H, W] or [N, H, W]) with
    /// optional noise reduction: the neural-demosaic evaluation baseline.
    DemosaicNpy {
        /// RGGB mosaic in the scaling of `ml/contract.json`, not white balanced.
        #[arg(value_name = "MOSAIC_NPY")]
        input: PathBuf,

        /// As-shot white-balance gains, `[3]` or `[N, 3]` float32 `.npy`.
        #[arg(long, value_name = "GAINS_NPY")]
        wb: PathBuf,

        /// Output `.npy`: balanced linear RGB, `[3, H, W]` or `[N, 3, H, W]`.
        #[arg(long, short)]
        output: PathBuf,

        /// Demosaic algorithm. `neural` runs the network alone (contract
        /// tiling, no highlight fallback), as the evaluation compares it.
        #[arg(long, value_enum, default_value_t = CliDemosaic::Rcd)]
        demosaic: CliDemosaic,

        #[command(flatten)]
        neural: NeuralArgs,

        /// Chroma noise-reduction strength in [0, 1]; 0 is off.
        #[arg(long, default_value_t = 0.0)]
        chroma: f32,

        /// Luminance noise-reduction strength in [0, 1]; 0 is off.
        #[arg(long, default_value_t = 0.0)]
        luminance: f32,

        /// Texture preservation of luminance noise reduction in [0, 1].
        #[arg(long, default_value_t = NoiseReduction::default().luminance_detail)]
        luminance_detail: f32,

        /// Replace an existing output file.
        #[arg(long)]
        force: bool,
    },

    /// Write the neural demosaic's packed, balanced input for a RAW file
    /// (`[1, 4, H/2, W/2]` `.npy`), for the Python parity test.
    NeuralInputNpy {
        #[arg(value_name = "FILE")]
        file: PathBuf,

        #[arg(long, short)]
        output: PathBuf,

        /// Replace an existing output file.
        #[arg(long)]
        force: bool,
    },

    /// Import or list the 3D LUTs (`.cube` files) that edits can use.
    Lut {
        #[command(subcommand)]
        command: LutCommand,
    },

    /// Install or check the neural demosaic model.
    Model {
        #[command(subcommand)]
        command: ModelCommand,
    },

    /// List the installed plugins.
    Plugin {
        #[command(subcommand)]
        command: PluginCommand,
    },

    /// Rebuild, scan, query, or inspect the SQLite catalog index.
    Index {
        #[command(subcommand)]
        command: IndexCommand,
    },

    /// Serve Rohditor's tools to an AI agent over MCP (stdio): list photos, read their
    /// metadata, render previews and measure them, read and change their edits, copy settings
    /// between them, apply the user's presets and export them. Edits are saved to the photos'
    /// sidecars; RAW files are never written.
    Mcp {
        /// A folder the agent may read, edit and export photos in; repeat for more. Paths
        /// outside these folders are refused. Defaults to the current folder.
        #[arg(long = "root", value_name = "FOLDER")]
        roots: Vec<PathBuf>,
        /// Let the agent export when its client cannot ask you to confirm (it does not support
        /// MCP elicitation). A client that can ask still asks.
        #[arg(long)]
        allow_export: bool,
    },
}

/// Parse `WxH` (e.g. `2048x1365`) with both sides at least one pixel.
pub(super) fn parse_fit_box(value: &str) -> Result<(u32, u32), String> {
    let (width, height) = value
        .split_once(['x', 'X'])
        .ok_or_else(|| "expected WIDTHxHEIGHT, e.g. 2048x1365".to_owned())?;
    let parse = |part: &str| {
        part.trim()
            .parse::<u32>()
            .ok()
            .filter(|&pixels| pixels > 0)
            .ok_or_else(|| format!("{part:?} is not a positive pixel count"))
    };
    Ok((parse(width)?, parse(height)?))
}

/// Parse `MEDIUM[:STRENGTH]`, e.g. `screen` or `glossy:high`.
pub(super) fn parse_output_sharpening(value: &str) -> Result<OutputSharpening, String> {
    let (medium, strength) = value.split_once(':').unwrap_or((value, "standard"));
    let medium = match medium.to_ascii_lowercase().as_str() {
        "screen" => OutputMedium::Screen,
        "matte" => OutputMedium::Matte,
        "glossy" => OutputMedium::Glossy,
        other => return Err(format!("{other:?} is not screen, matte or glossy")),
    };
    let strength = match strength.to_ascii_lowercase().as_str() {
        "low" => OutputSharpeningStrength::Low,
        "standard" => OutputSharpeningStrength::Standard,
        "high" => OutputSharpeningStrength::High,
        other => return Err(format!("{other:?} is not low, standard or high")),
    };
    Ok(OutputSharpening { medium, strength })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use clap::Parser;
    use rohditor_core::{OutputMedium, OutputSharpening, OutputSharpeningStrength};
    use rohditor_demosaic::DemosaicAlgorithm;

    use super::*;
    use crate::cli::values::{CliHighlightMethod, CliOutputGamut, CliRenderingProfile};

    #[test]
    fn develop_accepts_the_stable_mhc_cli_value() {
        let parsed = Cli::try_parse_from([
            "rohditor-cli",
            "develop",
            "input.arw",
            "output.jpg",
            "--demosaic",
            "mhc",
        ])
        .expect("mhc is a supported development algorithm");
        let Command::Develop(DevelopArguments { demosaic, .. }) = parsed.command else {
            panic!("expected develop command");
        };
        assert!(matches!(demosaic, Some(CliDemosaic::MalvarHeCutler)));

        let rcd = Cli::try_parse_from([
            "rohditor-cli",
            "develop",
            "input.arw",
            "output.jpg",
            "--demosaic",
            "rcd",
        ])
        .expect("rcd is a supported development algorithm");
        let Command::Develop(DevelopArguments { demosaic, .. }) = rcd.command else {
            panic!("expected develop command");
        };
        assert!(matches!(demosaic, Some(CliDemosaic::Rcd)));
        assert_eq!(
            demosaic.map(DemosaicAlgorithm::from),
            Some(DemosaicAlgorithm::Rcd)
        );

        let amaze = Cli::try_parse_from([
            "rohditor-cli",
            "develop",
            "input.arw",
            "output.jpg",
            "--demosaic",
            "amaze",
        ])
        .expect("amaze is a supported development algorithm");
        let Command::Develop(DevelopArguments { demosaic, .. }) = amaze.command else {
            panic!("expected develop command");
        };
        assert!(matches!(demosaic, Some(CliDemosaic::Amaze)));
        assert_eq!(
            demosaic.map(DemosaicAlgorithm::from),
            Some(DemosaicAlgorithm::Amaze)
        );

        let defaulted = Cli::try_parse_from(["rohditor-cli", "develop", "input.arw", "output.jpg"])
            .expect("development defaults parse");
        let Command::Develop(DevelopArguments {
            demosaic,
            highlight_reconstruction,
            ..
        }) = defaulted.command
        else {
            panic!("expected develop command");
        };
        // Left to the edit, or else the default.
        assert!(demosaic.is_none());
        assert!(matches!(
            highlight_reconstruction,
            CliHighlightMethod::Opposed
        ));
    }

    #[test]
    fn develop_carries_a_camera_profile_path_without_installing_it() {
        let parsed = Cli::try_parse_from([
            "rohditor-cli",
            "develop",
            "input.arw",
            "output.jpg",
            "--camera-profile",
            "studio.dcp",
        ])
        .expect("camera profile option should parse");
        let Command::Develop(DevelopArguments { camera_profile, .. }) = parsed.command else {
            panic!("expected develop command");
        };
        assert_eq!(camera_profile, Some(PathBuf::from("studio.dcp")));
    }

    #[test]
    fn develop_parses_capture_controls_and_defaults_off() {
        let defaults = Cli::try_parse_from(["rohditor-cli", "develop", "photo.ARW", "out.png"])
            .expect("default CLI");
        let Command::Develop(DevelopArguments {
            capture_sharpening, ..
        }) = defaults.command
        else {
            panic!("develop command");
        };
        assert!(!capture_sharpening);
        let parsed = Cli::try_parse_from([
            "rohditor-cli",
            "develop",
            "photo.ARW",
            "out.png",
            "--capture-sharpening",
            "--capture-amount",
            "0.7",
            "--capture-radius",
            "0.8",
            "--capture-noise-protection",
            "0.3",
        ])
        .expect("capture CLI");
        let Command::Develop(DevelopArguments {
            capture_sharpening,
            capture_amount,
            capture_radius,
            capture_noise_protection,
            ..
        }) = parsed.command
        else {
            panic!("develop command");
        };
        assert!(capture_sharpening);
        assert_eq!(
            (capture_amount, capture_radius, capture_noise_protection),
            (0.7, 0.8, 0.3)
        );
    }

    #[test]
    fn develop_parses_rendering_profile_and_defaults_to_matched() {
        let defaulted = Cli::try_parse_from(["rohditor-cli", "develop", "input.arw", "output.jpg"])
            .expect("default rendering should parse");
        let Command::Develop(DevelopArguments {
            rendering_profile, ..
        }) = defaulted.command
        else {
            panic!("expected develop command");
        };
        assert!(matches!(rendering_profile, CliRenderingProfile::Matched));

        let neutral = Cli::try_parse_from([
            "rohditor-cli",
            "develop",
            "input.arw",
            "output.jpg",
            "--rendering-profile",
            "neutral",
        ])
        .expect("neutral rendering should parse");
        let Command::Develop(DevelopArguments {
            rendering_profile, ..
        }) = neutral.command
        else {
            panic!("expected develop command");
        };
        assert!(matches!(rendering_profile, CliRenderingProfile::Neutral));
    }

    #[test]
    fn develop_parses_output_gamut_and_defaults_to_clip() {
        let defaulted = Cli::try_parse_from(["rohditor-cli", "develop", "input.arw", "output.jpg"])
            .expect("default output gamut should parse");
        let Command::Develop(DevelopArguments { output_gamut, .. }) = defaulted.command else {
            panic!("expected develop command");
        };
        assert!(matches!(output_gamut, CliOutputGamut::Clip));

        let compressed = Cli::try_parse_from([
            "rohditor-cli",
            "develop",
            "input.arw",
            "output.jpg",
            "--output-gamut",
            "chroma-compress",
        ])
        .expect("chroma compression should parse");
        let Command::Develop(DevelopArguments { output_gamut, .. }) = compressed.command else {
            panic!("expected develop command");
        };
        assert!(matches!(output_gamut, CliOutputGamut::ChromaCompress));
    }

    #[test]
    fn quality_crops_default_to_amaze() {
        let parsed = Cli::try_parse_from([
            "rohditor-cli",
            "quality-crops",
            "crops.json",
            "private",
            "generated",
        ])
        .expect("quality crop command parses");
        let Command::QualityCrops { demosaic, .. } = parsed.command else {
            panic!("expected quality-crops command");
        };
        assert!(matches!(demosaic, CliDemosaic::Amaze));
    }

    #[test]
    fn output_sharpening_argument_defaults_to_standard_strength() {
        assert_eq!(
            parse_output_sharpening("Screen"),
            Ok(OutputSharpening {
                medium: OutputMedium::Screen,
                strength: OutputSharpeningStrength::Standard,
            })
        );
        assert_eq!(
            parse_output_sharpening("glossy:high"),
            Ok(OutputSharpening {
                medium: OutputMedium::Glossy,
                strength: OutputSharpeningStrength::High,
            })
        );
        assert!(parse_output_sharpening("paper").is_err());
        assert!(parse_output_sharpening("screen:max").is_err());
    }
}
