//! Manifest parsing and package layout for `.dtmodel` ONNX bundles.
//!
//! A darktable-compatible model package is an extracted directory containing
//! `config.json` and one or more `.onnx` files. This module turns `config.json`
//! into typed inference contracts and verifies that every referenced ONNX file
//! exists inside the package directory without leaving it.

mod dtmodel;
#[cfg(test)]
mod tests;

use std::ffi::OsStr;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use crate::NeuralError;
use crate::model::{ModelId, hash_file};
use crate::upscale::UpscaleFactor;

/// Upper bound on `config.json` size so malformed inputs cannot exhaust memory.
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

/// File name of the manifest inside an extracted `.dtmodel` directory.
pub const CONFIG_FILE_NAME: &str = "config.json";

/// Descriptive metadata carried in a model package's `model_card`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelCard {
    pub long_description: Option<String>,
    pub scope: Option<String>,
    pub author: Option<String>,
    pub source: Option<String>,
    pub paper: Option<String>,
    pub license: Option<String>,
    pub training_data: Option<String>,
    pub training_data_license: Option<String>,
    pub notes: Option<String>,
}

/// White balance applied to the input before inference and inverted afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhiteBalanceNorm {
    /// Leave channels at raw sensor / input balance.
    None,
    /// Normalize with as-shot white-balance multipliers (green = 1).
    AsShot,
    /// Normalize with D65 daylight multipliers from camera color metadata.
    Daylight,
}

/// How the 4-channel packed Bayer mosaic maps the 2x2 CFA block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BayerOrientation {
    /// Shift origin to the red photosite so channels are always `[R, G1, G2, B]`.
    ForceRggb,
    /// Pack 2x2 blocks in the sensor's native CFA order without shifting.
    Native,
}

/// How boundary tiles reflect samples outside the Bayer frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BayerEdgePad {
    /// Mirror inside the RGGB-aligned cropped rectangle (preserves CFA parity).
    MirrorCropped,
    /// Mirror against the full sensor rectangle.
    Mirror,
}

/// Output intensity scaling expected after inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputScale {
    /// Rescale each tile output so its mean matches its input mean.
    MatchGain,
    /// Use network output values at face value.
    Absolute,
}

/// Color space expected by a linear post-demosaic raw-denoise model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinearColorSpace {
    /// Linear Rec.2020 (Rohditor's Working space).
    LinRec2020,
    /// Camera-native linear RGB.
    CameraNative,
    /// Linear sRGB.
    LinearSrgb,
}

/// Contract for a `bayer_v1` 4-channel packed Bayer raw-denoise/demosaic model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BayerContract {
    pub tile_size: usize,
    pub orientation: BayerOrientation,
    pub edge_pad: BayerEdgePad,
    pub wb_norm: WhiteBalanceNorm,
    pub output_scale: OutputScale,
}

/// Contract for a `linear_v1` 3-channel linear-RGB raw-denoise model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinearDenoiseContract {
    pub tile_size: usize,
    pub color_space: LinearColorSpace,
    pub wb_norm: WhiteBalanceNorm,
    pub output_scale: OutputScale,
    /// Optional target scene mean used to boost dark inputs before inference.
    pub target_mean: Option<f32>,
}

/// Bayer model entry inside a `rawdenoise` package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BayerVariant {
    pub file: String,
    pub contract: BayerContract,
}

/// Linear-RGB model entry inside a `rawdenoise` package.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearVariant {
    pub file: String,
    pub contract: LinearDenoiseContract,
}

/// Variants declared by a `rawdenoise` package (`model_bayer` and/or `model_linear`).
#[derive(Debug, Clone, PartialEq)]
pub struct RawDenoiseSpec {
    pub bayer: Option<BayerVariant>,
    pub linear: Option<LinearVariant>,
}

/// One scale variant (`2x` or `4x`) inside an `upscale` package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpscaleVariant {
    pub file: String,
    pub scale: u8,
    pub tile_size: usize,
}

/// Variants declared by an `upscale` package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpscaleSpec {
    pub variants: Vec<UpscaleVariant>,
}

impl UpscaleSpec {
    /// The variant matching `factor`, if declared by this manifest.
    #[must_use]
    pub fn variant(&self, factor: UpscaleFactor) -> Option<&UpscaleVariant> {
        let scale = factor.scale_u8();
        self.variants.iter().find(|variant| variant.scale == scale)
    }

    /// Whether this manifest declares a variant for `factor`.
    #[must_use]
    pub fn supports(&self, factor: UpscaleFactor) -> bool {
        self.variant(factor).is_some()
    }
}

/// Supported split encoder/decoder interactive mask architectures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractiveMaskArch {
    Sam2,
    SegNext,
}

/// Split encoder/decoder contract for an interactive `mask` package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InteractiveMaskSpec {
    pub arch: InteractiveMaskArch,
    pub encoder_file: String,
    pub decoder_file: String,
}

/// Supported model package task categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskKind {
    RawDenoise,
    Upscale,
    InteractiveMask,
}

impl fmt::Display for TaskKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::RawDenoise => "rawdenoise",
            Self::Upscale => "upscale",
            Self::InteractiveMask => "mask",
        })
    }
}

/// Validated task-specific execution contract from a package manifest.
#[derive(Debug, Clone, PartialEq)]
pub enum ModelTask {
    RawDenoise(RawDenoiseSpec),
    Upscale(UpscaleSpec),
    InteractiveMask(InteractiveMaskSpec),
}

impl ModelTask {
    /// Coarse task category of this manifest.
    #[must_use]
    pub const fn kind(&self) -> TaskKind {
        match self {
            Self::RawDenoise(_) => TaskKind::RawDenoise,
            Self::Upscale(_) => TaskKind::Upscale,
            Self::InteractiveMask(_) => TaskKind::InteractiveMask,
        }
    }

    /// Relative ONNX filenames referenced by this contract.
    #[must_use]
    pub fn onnx_files(&self) -> Vec<&str> {
        match self {
            Self::RawDenoise(spec) => {
                let mut files = Vec::new();
                if let Some(bayer) = &spec.bayer {
                    files.push(bayer.file.as_str());
                }
                if let Some(linear) = &spec.linear {
                    files.push(linear.file.as_str());
                }
                files
            }
            Self::Upscale(spec) => spec
                .variants
                .iter()
                .map(|variant| variant.file.as_str())
                .collect(),
            Self::InteractiveMask(spec) => {
                vec![spec.encoder_file.as_str(), spec.decoder_file.as_str()]
            }
        }
    }
}

/// Validated `config.json` manifest from a `.dtmodel` package.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelManifest {
    pub id: String,
    pub name: String,
    pub description: String,
    pub arch: String,
    pub version: String,
    pub tiling: bool,
    pub task: ModelTask,
    pub card: ModelCard,
    /// SHA-256 of the raw `config.json` bytes, included in [`ModelId`].
    pub manifest_sha256: [u8; 32],
}

impl ModelManifest {
    /// Parse and validate `.dtmodel` `config.json` bytes in memory.
    pub fn parse_dtmodel(bytes: &[u8]) -> Result<Self, NeuralError> {
        dtmodel::parse(bytes, "<memory>")
    }

    /// Read and validate a `.dtmodel` `config.json` file from disk.
    pub fn read_dtmodel(path: &Path) -> Result<Self, NeuralError> {
        let display = path.display().to_string();
        let metadata = std::fs::metadata(path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => NeuralError::ModelMissing {
                path: display.clone(),
            },
            _ => NeuralError::ModelUnreadable {
                path: display.clone(),
                reason: error.to_string(),
            },
        })?;
        if !metadata.is_file() {
            return Err(NeuralError::ModelUnreadable {
                path: display,
                reason: "manifest path is not a regular file".to_owned(),
            });
        }
        if metadata.len() > MAX_MANIFEST_BYTES as u64 {
            return Err(NeuralError::invalid_manifest(
                display,
                format!("manifest exceeds the {MAX_MANIFEST_BYTES}-byte limit"),
            ));
        }
        let bytes = std::fs::read(path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => NeuralError::ModelMissing {
                path: display.clone(),
            },
            _ => NeuralError::ModelUnreadable {
                path: display.clone(),
                reason: error.to_string(),
            },
        })?;
        dtmodel::parse(&bytes, &display)
    }
}

/// An opened, validated `.dtmodel` directory on disk.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelPackage {
    root: PathBuf,
    manifest: ModelManifest,
}

impl ModelPackage {
    /// Open `dir`, parse `config.json`, and verify every referenced ONNX file
    /// exists as a regular file inside `dir`.
    pub fn open(dir: &Path) -> Result<Self, NeuralError> {
        let config_path = dir.join(CONFIG_FILE_NAME);
        let config_display = config_path.display().to_string();
        let manifest = ModelManifest::read_dtmodel(&config_path)?;
        for file in manifest.task.onnx_files() {
            validate_safe_filename(file)
                .map_err(|reason| NeuralError::invalid_manifest(&config_display, reason))?;
            let onnx_path = dir.join(file);
            let metadata = std::fs::metadata(&onnx_path).map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => NeuralError::ModelMissing {
                    path: onnx_path.display().to_string(),
                },
                _ => NeuralError::ModelUnreadable {
                    path: onnx_path.display().to_string(),
                    reason: error.to_string(),
                },
            })?;
            if !metadata.is_file() {
                return Err(NeuralError::invalid_manifest(
                    &config_display,
                    format!("referenced ONNX path '{file}' is not a regular file"),
                ));
            }
        }
        Ok(Self {
            root: dir.to_path_buf(),
            manifest,
        })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn manifest(&self) -> &ModelManifest {
        &self.manifest
    }

    /// Safely resolve a single-component ONNX filename inside the package root.
    pub fn file_path(&self, filename: &str) -> Result<PathBuf, NeuralError> {
        validate_safe_filename(filename).map_err(NeuralError::invalid_input)?;
        Ok(self.root.join(filename))
    }

    /// Compute the cache [`ModelId`] covering both `config.json` and the named
    /// ONNX component files.
    pub fn model_id(&self, filenames: &[&str]) -> Result<ModelId, NeuralError> {
        if filenames.is_empty() {
            return Err(NeuralError::invalid_input(
                "computing a package ModelId requires at least one ONNX component",
            ));
        }
        let mut components = Vec::with_capacity(filenames.len());
        for &name in filenames {
            let path = self.file_path(name)?;
            let hash = hash_file(&path)?;
            components.push((name, hash));
        }
        Ok(ModelId::from_package(
            self.manifest.manifest_sha256,
            &components,
        ))
    }
}

fn validate_safe_filename(name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err(format!("invalid package filename '{name}'"));
    }
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(part)), None) if part == OsStr::new(name) => Ok(()),
        _ => Err(format!("invalid package filename '{name}'")),
    }
}
