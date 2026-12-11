//! Raw `serde` deserialization and validation for `.dtmodel` `config.json`.

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{
    BayerContract, BayerEdgePad, BayerOrientation, BayerVariant, InteractiveMaskArch,
    InteractiveMaskSpec, LinearColorSpace, LinearDenoiseContract, LinearVariant,
    MAX_MANIFEST_BYTES, ModelCard, ModelManifest, ModelTask, OutputScale, RawDenoiseSpec,
    UpscaleSpec, UpscaleVariant, WhiteBalanceNorm,
};
use crate::{NeuralError, SIZE_MULTIPLE};

const OVERLAP_PACKED_MIN: usize = 32;
const OVERLAP_UPSCALE: usize = 16;
const DEFAULT_LINEAR_TARGET_MEAN: f32 = 0.30;
const MAX_ID_LEN: usize = 128;

#[derive(Deserialize)]
struct RawManifest {
    id: String,
    name: String,
    description: String,
    task: String,
    #[serde(default = "default_arch")]
    arch: String,
    backend: String,
    version: String,
    #[serde(default)]
    tiling: bool,
    #[serde(default)]
    model_card: Option<RawModelCard>,
    #[serde(default)]
    attributes: Option<RawAttributes>,
}

fn default_arch() -> String {
    "generic".to_owned()
}

#[derive(Default, Deserialize)]
struct RawModelCard {
    long_description: Option<String>,
    scope: Option<String>,
    author: Option<String>,
    source: Option<String>,
    paper: Option<String>,
    license: Option<String>,
    training_data: Option<String>,
    training_data_license: Option<String>,
    notes: Option<String>,
}

#[derive(Default, Deserialize)]
struct RawAttributes {
    input_sizes: Option<Vec<usize>>,
    model_bayer: Option<RawBayerAttributes>,
    model_linear: Option<RawLinearAttributes>,
    model_x2: Option<RawUpscaleVariant>,
    model_x4: Option<RawUpscaleVariant>,
}

#[derive(Deserialize)]
struct RawBayerAttributes {
    input_sizes: Option<Vec<usize>>,
    input_kind: Option<String>,
    bayer_orientation: Option<String>,
    edge_pad: Option<String>,
    wb_norm: Option<String>,
    output_scale: Option<String>,
}

#[derive(Deserialize)]
struct RawLinearAttributes {
    input_sizes: Option<Vec<usize>>,
    input_kind: Option<String>,
    input_colorspace: Option<String>,
    wb_norm: Option<String>,
    output_scale: Option<String>,
    #[serde(default, deserialize_with = "deserialize_present_json")]
    target_mean: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct RawUpscaleVariant {
    input_sizes: Option<Vec<usize>>,
}

/// Preserves an explicit JSON `null` (`Some(Value::Null)`) distinctly from an
/// absent key (`None` via `#[serde(default)]`).
fn deserialize_present_json<'de, D>(deserializer: D) -> Result<Option<serde_json::Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde_json::Value::deserialize(deserializer).map(Some)
}

pub(super) fn parse(bytes: &[u8], source: &str) -> Result<ModelManifest, NeuralError> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(NeuralError::invalid_manifest(
            source,
            format!("manifest exceeds the {MAX_MANIFEST_BYTES}-byte limit"),
        ));
    }
    let raw: RawManifest = serde_json::from_slice(bytes)
        .map_err(|error| NeuralError::invalid_manifest(source, error.to_string()))?;

    validate_id(&raw.id, source)?;
    require_non_empty(&raw.name, "name", source)?;
    require_non_empty(&raw.description, "description", source)?;
    require_non_empty(&raw.version, "version", source)?;

    if raw.backend != "onnx" {
        return Err(NeuralError::unsupported_model(
            &raw.id,
            format!(
                "backend '{}' is not supported (expected 'onnx')",
                raw.backend
            ),
        ));
    }

    let attributes = raw.attributes.unwrap_or_default();
    let task = match raw.task.as_str() {
        "rawdenoise" => parse_rawdenoise(&raw.id, raw.tiling, &attributes, source)?,
        "upscale" => parse_upscale(raw.tiling, &attributes, source)?,
        "mask" => parse_mask(&raw.id, &raw.arch)?,
        other => {
            return Err(NeuralError::unsupported_model(
                &raw.id,
                format!("task '{other}' is not supported by Rohditor"),
            ));
        }
    };

    let card = raw.model_card.unwrap_or_default();
    Ok(ModelManifest {
        id: raw.id,
        name: raw.name,
        description: raw.description,
        arch: raw.arch,
        version: raw.version,
        tiling: raw.tiling,
        task,
        card: ModelCard {
            long_description: card.long_description,
            scope: card.scope,
            author: card.author,
            source: card.source,
            paper: card.paper,
            license: card.license,
            training_data: card.training_data,
            training_data_license: card.training_data_license,
            notes: card.notes,
        },
        manifest_sha256: Sha256::digest(bytes).into(),
    })
}

fn validate_id(id: &str, source: &str) -> Result<(), NeuralError> {
    if id.is_empty() || id.len() > MAX_ID_LEN {
        return Err(NeuralError::invalid_manifest(
            source,
            format!("model id must be 1..={MAX_ID_LEN} characters"),
        ));
    }
    if id.contains("..") {
        return Err(NeuralError::invalid_manifest(
            source,
            "model id must not contain '..'",
        ));
    }
    let mut bytes = id.bytes();
    let first_ok = bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let rest_ok = bytes
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'));
    if !first_ok || !rest_ok {
        return Err(NeuralError::invalid_manifest(
            source,
            format!(
                "invalid model id '{id}': must start with [a-z0-9] and contain only [a-z0-9._-]"
            ),
        ));
    }
    Ok(())
}

fn require_non_empty(value: &str, field: &str, source: &str) -> Result<(), NeuralError> {
    if value.trim().is_empty() {
        return Err(NeuralError::invalid_manifest(
            source,
            format!("manifest field '{field}' must not be empty"),
        ));
    }
    Ok(())
}

fn resolve_tile_size(
    variant_sizes: Option<&[usize]>,
    top_sizes: Option<&[usize]>,
    label: &str,
    source: &str,
) -> Result<usize, NeuralError> {
    let size = variant_sizes
        .and_then(|sizes| sizes.first().copied())
        .or_else(|| top_sizes.and_then(|sizes| sizes.first().copied()))
        .ok_or_else(|| {
            NeuralError::invalid_manifest(source, format!("{label} is missing input_sizes"))
        })?;
    Ok(size)
}

fn parse_rawdenoise(
    model_id: &str,
    tiling: bool,
    attributes: &RawAttributes,
    source: &str,
) -> Result<ModelTask, NeuralError> {
    if !tiling {
        return Err(NeuralError::invalid_manifest(
            source,
            "rawdenoise manifests must enable tiling",
        ));
    }
    let top_sizes = attributes.input_sizes.as_deref();
    let bayer = attributes
        .model_bayer
        .as_ref()
        .map(|raw| parse_bayer_variant(model_id, raw, top_sizes, source))
        .transpose()?;
    let linear = attributes
        .model_linear
        .as_ref()
        .map(|raw| parse_linear_variant(model_id, raw, top_sizes, source))
        .transpose()?;

    if bayer.is_none() && linear.is_none() {
        return Err(NeuralError::invalid_manifest(
            source,
            "rawdenoise manifest declares neither model_bayer nor model_linear",
        ));
    }
    Ok(ModelTask::RawDenoise(RawDenoiseSpec { bayer, linear }))
}

fn parse_bayer_variant(
    model_id: &str,
    raw: &RawBayerAttributes,
    top_sizes: Option<&[usize]>,
    source: &str,
) -> Result<BayerVariant, NeuralError> {
    match raw.input_kind.as_deref() {
        None => {
            return Err(NeuralError::invalid_manifest(
                source,
                "attributes.model_bayer is missing input_kind",
            ));
        }
        Some("bayer_v1") => {}
        Some(other) => {
            return Err(NeuralError::unsupported_model(
                model_id,
                format!("unsupported model_bayer input_kind '{other}'"),
            ));
        }
    }

    let tile_size =
        resolve_tile_size(raw.input_sizes.as_deref(), top_sizes, "model_bayer", source)?;
    if tile_size < 4 * OVERLAP_PACKED_MIN || !tile_size.is_multiple_of(SIZE_MULTIPLE) {
        return Err(NeuralError::invalid_manifest(
            source,
            format!(
                "model_bayer tile size {tile_size} must be >= {} and a multiple of {SIZE_MULTIPLE}",
                4 * OVERLAP_PACKED_MIN
            ),
        ));
    }

    let orientation = match raw.bayer_orientation.as_deref() {
        None | Some("force_rggb") => BayerOrientation::ForceRggb,
        Some("native") => BayerOrientation::Native,
        Some(other) => {
            return Err(NeuralError::invalid_manifest(
                source,
                format!("unknown bayer_orientation '{other}'"),
            ));
        }
    };

    let edge_pad = match raw.edge_pad.as_deref() {
        None | Some("mirror_cropped") => BayerEdgePad::MirrorCropped,
        Some("mirror") => BayerEdgePad::Mirror,
        Some(other) => {
            return Err(NeuralError::invalid_manifest(
                source,
                format!("unknown edge_pad '{other}'"),
            ));
        }
    };

    let wb_norm = parse_wb_norm(raw.wb_norm.as_deref(), WhiteBalanceNorm::Daylight, source)?;
    let output_scale = parse_output_scale(raw.output_scale.as_deref(), source)?;

    Ok(BayerVariant {
        file: "model_bayer.onnx".to_owned(),
        contract: BayerContract {
            tile_size,
            orientation,
            edge_pad,
            wb_norm,
            output_scale,
        },
    })
}

fn parse_linear_variant(
    model_id: &str,
    raw: &RawLinearAttributes,
    top_sizes: Option<&[usize]>,
    source: &str,
) -> Result<LinearVariant, NeuralError> {
    match raw.input_kind.as_deref() {
        None => {
            return Err(NeuralError::invalid_manifest(
                source,
                "attributes.model_linear is missing input_kind",
            ));
        }
        Some("linear_v1") => {}
        Some(other) => {
            return Err(NeuralError::unsupported_model(
                model_id,
                format!("unsupported model_linear input_kind '{other}'"),
            ));
        }
    }

    let tile_size = resolve_tile_size(
        raw.input_sizes.as_deref(),
        top_sizes,
        "model_linear",
        source,
    )?;
    if tile_size < 4 * OVERLAP_PACKED_MIN || !tile_size.is_multiple_of(SIZE_MULTIPLE) {
        return Err(NeuralError::invalid_manifest(
            source,
            format!(
                "model_linear tile size {tile_size} must be >= {} and a multiple of {SIZE_MULTIPLE}",
                4 * OVERLAP_PACKED_MIN
            ),
        ));
    }

    let color_space = match raw.input_colorspace.as_deref() {
        None | Some("lin_rec2020") => LinearColorSpace::LinRec2020,
        Some("camRGB") => LinearColorSpace::CameraNative,
        Some("srgb_linear") => LinearColorSpace::LinearSrgb,
        Some(other) => {
            return Err(NeuralError::invalid_manifest(
                source,
                format!("unknown input_colorspace '{other}'"),
            ));
        }
    };

    let wb_norm = parse_wb_norm(raw.wb_norm.as_deref(), WhiteBalanceNorm::AsShot, source)?;
    let output_scale = parse_output_scale(raw.output_scale.as_deref(), source)?;
    let target_mean = parse_target_mean(raw.target_mean.as_ref(), source)?;

    Ok(LinearVariant {
        file: "model_linear.onnx".to_owned(),
        contract: LinearDenoiseContract {
            tile_size,
            color_space,
            wb_norm,
            output_scale,
            target_mean,
        },
    })
}

fn parse_wb_norm(
    raw: Option<&str>,
    default: WhiteBalanceNorm,
    source: &str,
) -> Result<WhiteBalanceNorm, NeuralError> {
    match raw {
        None => Ok(default),
        Some("daylight") => Ok(WhiteBalanceNorm::Daylight),
        Some("as_shot") => Ok(WhiteBalanceNorm::AsShot),
        Some("none") => Ok(WhiteBalanceNorm::None),
        Some(other) => Err(NeuralError::invalid_manifest(
            source,
            format!("unknown wb_norm '{other}'"),
        )),
    }
}

fn parse_output_scale(raw: Option<&str>, source: &str) -> Result<OutputScale, NeuralError> {
    match raw {
        None | Some("match_gain") => Ok(OutputScale::MatchGain),
        Some("absolute") => Ok(OutputScale::Absolute),
        Some(other) => Err(NeuralError::invalid_manifest(
            source,
            format!("unknown output_scale '{other}'"),
        )),
    }
}

fn parse_target_mean(
    raw: Option<&serde_json::Value>,
    source: &str,
) -> Result<Option<f32>, NeuralError> {
    match raw {
        None => Ok(Some(DEFAULT_LINEAR_TARGET_MEAN)),
        Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => {
            if s == "null" || s == "none" {
                Ok(None)
            } else {
                let value: f32 = s.parse().map_err(|_| {
                    NeuralError::invalid_manifest(source, format!("invalid target_mean '{s}'"))
                })?;
                validate_positive_finite(value, source).map(Some)
            }
        }
        Some(serde_json::Value::Number(num)) => {
            let value = num.as_f64().ok_or_else(|| {
                NeuralError::invalid_manifest(source, "target_mean is out of float range")
            })? as f32;
            validate_positive_finite(value, source).map(Some)
        }
        Some(_) => Err(NeuralError::invalid_manifest(
            source,
            "target_mean must be null, a positive number, or a numeric string",
        )),
    }
}

fn validate_positive_finite(value: f32, source: &str) -> Result<f32, NeuralError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(NeuralError::invalid_manifest(
            source,
            format!("target_mean {value} must be finite and positive"),
        ));
    }
    Ok(value)
}

fn parse_upscale(
    tiling: bool,
    attributes: &RawAttributes,
    source: &str,
) -> Result<ModelTask, NeuralError> {
    if !tiling {
        return Err(NeuralError::invalid_manifest(
            source,
            "upscale manifests must enable tiling",
        ));
    }
    let top_sizes = attributes.input_sizes.as_deref();
    let mut variants = Vec::new();
    for (entry, scale, file) in [
        (attributes.model_x2.as_ref(), 2_u8, "model_x2.onnx"),
        (attributes.model_x4.as_ref(), 4_u8, "model_x4.onnx"),
    ] {
        let Some(variant) = entry else {
            continue;
        };
        let label = format!("model_x{scale}");
        let tile_size =
            resolve_tile_size(variant.input_sizes.as_deref(), top_sizes, &label, source)?;
        if tile_size <= 2 * OVERLAP_UPSCALE || !tile_size.is_multiple_of(4) {
            return Err(NeuralError::invalid_manifest(
                source,
                format!(
                    "{label} tile size {tile_size} must be > {} and a multiple of 4",
                    2 * OVERLAP_UPSCALE
                ),
            ));
        }
        variants.push(UpscaleVariant {
            file: file.to_owned(),
            scale,
            tile_size,
        });
    }
    if variants.is_empty() {
        return Err(NeuralError::invalid_manifest(
            source,
            "upscale manifest declares neither model_x2 nor model_x4",
        ));
    }
    Ok(ModelTask::Upscale(UpscaleSpec { variants }))
}

fn parse_mask(model_id: &str, arch: &str) -> Result<ModelTask, NeuralError> {
    let arch = match arch {
        "sam2" => InteractiveMaskArch::Sam2,
        "segnext" => InteractiveMaskArch::SegNext,
        other => {
            return Err(NeuralError::unsupported_model(
                model_id,
                format!("mask architecture '{other}' is not supported"),
            ));
        }
    };
    Ok(ModelTask::InteractiveMask(InteractiveMaskSpec {
        arch,
        encoder_file: "encoder.onnx".to_owned(),
        decoder_file: "decoder.onnx".to_owned(),
    }))
}
