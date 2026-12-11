//! Tests for `.dtmodel` manifest parsing and package opening.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::model::{ModelFile, PACKAGE_CONTRACT_VERSION};

static SCRATCH_SEQ: AtomicU64 = AtomicU64::new(0);

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let seq = SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "rohditor-neural-manifest-{label}-{}-{seq}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&path));
        std::fs::create_dir_all(&path).expect("create scratch dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

const RAWDENOISE_NIND_JSON: &str = r#"{
    "id": "rawdenoise-nind",
    "name": "raw denoise nind",
    "description": "UtNet2 raw denoiser trained on RawNIND (Bayer + linear Rec.2020 variants)",
    "task": "rawdenoise",
    "arch": "utnet2",
    "backend": "onnx",
    "version": "1.0",
    "tiling": true,
    "model_card": {
        "long_description": "UtNet2 raw denoisers trained on RawNIND",
        "scope": "raw and linear-RGB image denoising",
        "author": "Benoit Brummer (UCLouvain)",
        "source": "https://github.com/trougnouf/rawnind_jddc",
        "paper": "https://arxiv.org/abs/2501.08924",
        "license": "GPL-3.0",
        "training_data": "RawNIND",
        "training_data_license": "CC BY 4.0 / CC0",
        "notes": "all components publicly available under open licenses"
    },
    "attributes": {
        "input_sizes": [512],
        "model_bayer": {
            "input_kind": "bayer_v1",
            "bayer_orientation": "force_rggb",
            "edge_pad": "mirror_cropped",
            "wb_norm": "none",
            "output_scale": "match_gain"
        },
        "model_linear": {
            "input_kind": "linear_v1",
            "input_colorspace": "lin_rec2020",
            "wb_norm": "none",
            "output_scale": "match_gain",
            "target_mean": null
        }
    },
    "cpu_only": {
        "model_bayer": ["coreml"]
    },
    "coreml_format": "mlprogram"
}"#;

const RAWDENOISE_OKEINLA_JSON: &str = r#"{
    "id": "rawdenoise-okeinla",
    "name": "raw denoise okeinla",
    "description": "Bayer RAW denoising and demosaicing with NAFNet",
    "task": "rawdenoise",
    "arch": "nafnet",
    "backend": "onnx",
    "version": "1.0",
    "tiling": true,
    "attributes": {
        "input_sizes": [512],
        "model_bayer": {
            "input_kind": "bayer_v1",
            "bayer_orientation": "force_rggb",
            "edge_pad": "mirror_cropped",
            "wb_norm": "none",
            "output_scale": "match_gain"
        }
    }
}"#;

const UPSCALE_REALPLKSR_JSON: &str = r#"{
    "id": "upscale-realplksr",
    "name": "upscale realplksr",
    "description": "RealPLKSR 2x and 4x super-resolution",
    "task": "upscale",
    "arch": "plksr",
    "backend": "onnx",
    "version": "1.0",
    "tiling": true,
    "coreml_format": "mlprogram",
    "attributes": {
        "model_x2": { "input_sizes": [512] },
        "model_x4": { "input_sizes": [256] }
    }
}"#;

const UPSCALE_BSRGAN_JSON: &str = r#"{
    "id": "upscale-bsrgan",
    "name": "upscale bsrgan",
    "description": "BSRGAN 2x and 4x blind super-resolution",
    "task": "upscale",
    "arch": "bsrgan",
    "backend": "onnx",
    "version": "1.0",
    "tiling": true,
    "attributes": {
        "model_x2": { "input_sizes": [512] },
        "model_x4": { "input_sizes": [256] }
    }
}"#;

const MASK_SAM21_JSON: &str = r#"{
    "id": "mask-object-sam21-small",
    "name": "mask sam2.1 hiera small",
    "description": "Segment Anything 2.1 (Hiera Small) for interactive masking",
    "task": "mask",
    "arch": "sam2",
    "backend": "onnx",
    "version": "1.0",
    "tiling": false
}"#;

const MASK_SEGNEXT_JSON: &str = r#"{
    "id": "mask-object-segnext-b2hq",
    "name": "mask segnext vitb-sax2 hq",
    "description": "SegNext ViT-B SAx2 HQ fine-tuned for interactive masking",
    "task": "mask",
    "arch": "segnext",
    "backend": "onnx",
    "version": "1.0",
    "tiling": false
}"#;

#[test]
fn parses_rawdenoise_nind_with_bayer_and_linear_variants() {
    let manifest = ModelManifest::parse_dtmodel(RAWDENOISE_NIND_JSON.as_bytes()).expect("nind");
    assert_eq!(manifest.id, "rawdenoise-nind");
    assert_eq!(manifest.task.kind(), TaskKind::RawDenoise);
    assert_eq!(
        manifest.task.onnx_files(),
        vec!["model_bayer.onnx", "model_linear.onnx"]
    );
    assert_eq!(manifest.card.license.as_deref(), Some("GPL-3.0"));
    assert_eq!(
        manifest.card.author.as_deref(),
        Some("Benoit Brummer (UCLouvain)")
    );
    assert_eq!(
        manifest.task,
        ModelTask::RawDenoise(RawDenoiseSpec {
            bayer: Some(BayerVariant {
                file: "model_bayer.onnx".to_owned(),
                contract: BayerContract {
                    tile_size: 512,
                    orientation: BayerOrientation::ForceRggb,
                    edge_pad: BayerEdgePad::MirrorCropped,
                    wb_norm: WhiteBalanceNorm::None,
                    output_scale: OutputScale::MatchGain,
                },
            }),
            linear: Some(LinearVariant {
                file: "model_linear.onnx".to_owned(),
                contract: LinearDenoiseContract {
                    tile_size: 512,
                    color_space: LinearColorSpace::LinRec2020,
                    wb_norm: WhiteBalanceNorm::None,
                    output_scale: OutputScale::MatchGain,
                    target_mean: None,
                },
            }),
        })
    );
}

#[test]
fn parses_rawdenoise_okeinla_bayer_only() {
    let manifest =
        ModelManifest::parse_dtmodel(RAWDENOISE_OKEINLA_JSON.as_bytes()).expect("okeinla");
    assert_eq!(manifest.id, "rawdenoise-okeinla");
    assert_eq!(manifest.task.onnx_files(), vec!["model_bayer.onnx"]);
    let ModelTask::RawDenoise(spec) = manifest.task else {
        panic!("expected rawdenoise");
    };
    assert!(spec.bayer.is_some());
    assert!(spec.linear.is_none());
}

#[test]
fn parses_upscale_packages_with_per_stem_tile_sizes() {
    for json in [UPSCALE_REALPLKSR_JSON, UPSCALE_BSRGAN_JSON] {
        let manifest = ModelManifest::parse_dtmodel(json.as_bytes()).expect("upscale");
        assert_eq!(manifest.task.kind(), TaskKind::Upscale);
        assert_eq!(
            manifest.task.onnx_files(),
            vec!["model_x2.onnx", "model_x4.onnx"]
        );
        assert_eq!(
            manifest.task,
            ModelTask::Upscale(UpscaleSpec {
                variants: vec![
                    UpscaleVariant {
                        file: "model_x2.onnx".to_owned(),
                        scale: 2,
                        tile_size: 512,
                    },
                    UpscaleVariant {
                        file: "model_x4.onnx".to_owned(),
                        scale: 4,
                        tile_size: 256,
                    },
                ],
            })
        );
    }
}

#[test]
fn parses_upscale_falling_back_to_top_level_input_sizes() {
    let json = r#"{
        "id": "upscale-single",
        "name": "single variant",
        "description": "falls back to top-level input_sizes",
        "task": "upscale",
        "backend": "onnx",
        "version": "1.0",
        "tiling": true,
        "attributes": {
            "input_sizes": [512],
            "model_x2": {}
        }
    }"#;
    let manifest = ModelManifest::parse_dtmodel(json.as_bytes()).expect("upscale fallback");
    assert_eq!(
        manifest.task,
        ModelTask::Upscale(UpscaleSpec {
            variants: vec![UpscaleVariant {
                file: "model_x2.onnx".to_owned(),
                scale: 2,
                tile_size: 512,
            }],
        })
    );
}

#[test]
fn parses_sam2_and_segnext_mask_packages() {
    let sam = ModelManifest::parse_dtmodel(MASK_SAM21_JSON.as_bytes()).expect("sam2");
    assert_eq!(sam.task.kind(), TaskKind::InteractiveMask);
    assert_eq!(sam.task.onnx_files(), vec!["encoder.onnx", "decoder.onnx"]);
    assert_eq!(
        sam.task,
        ModelTask::InteractiveMask(InteractiveMaskSpec {
            arch: InteractiveMaskArch::Sam2,
            encoder_file: "encoder.onnx".to_owned(),
            decoder_file: "decoder.onnx".to_owned(),
        })
    );

    let segnext = ModelManifest::parse_dtmodel(MASK_SEGNEXT_JSON.as_bytes()).expect("segnext");
    assert_eq!(
        segnext.task,
        ModelTask::InteractiveMask(InteractiveMaskSpec {
            arch: InteractiveMaskArch::SegNext,
            encoder_file: "encoder.onnx".to_owned(),
            decoder_file: "decoder.onnx".to_owned(),
        })
    );
}

#[test]
fn rejects_unsupported_tasks_and_backends() {
    let denoise = r#"{
        "id": "denoise-nafnet",
        "name": "denoise nafnet small",
        "description": "NAFNet denoiser",
        "task": "denoise",
        "arch": "nafnet",
        "backend": "onnx",
        "version": "1.0",
        "tiling": true
    }"#;
    assert!(matches!(
        ModelManifest::parse_dtmodel(denoise.as_bytes()),
        Err(NeuralError::UnsupportedModel { .. })
    ));

    let embedding = r#"{
        "id": "embedding-openclip-rn101-yfcc15m",
        "name": "openclip",
        "description": "OpenCLIP image encoder",
        "task": "embedding",
        "backend": "onnx",
        "version": "0.1"
    }"#;
    assert!(matches!(
        ModelManifest::parse_dtmodel(embedding.as_bytes()),
        Err(NeuralError::UnsupportedModel { .. })
    ));

    let bad_mask_arch = r#"{
        "id": "mask-other",
        "name": "other",
        "description": "unsupported mask",
        "task": "mask",
        "arch": "birefnet",
        "backend": "onnx",
        "version": "1.0"
    }"#;
    assert!(matches!(
        ModelManifest::parse_dtmodel(bad_mask_arch.as_bytes()),
        Err(NeuralError::UnsupportedModel { .. })
    ));

    let bad_backend = RAWDENOISE_OKEINLA_JSON.replace(r#""onnx""#, r#""coreml""#);
    assert!(matches!(
        ModelManifest::parse_dtmodel(bad_backend.as_bytes()),
        Err(NeuralError::UnsupportedModel { .. })
    ));

    let bad_kind = RAWDENOISE_OKEINLA_JSON.replace("bayer_v1", "bayer_v2");
    assert!(matches!(
        ModelManifest::parse_dtmodel(bad_kind.as_bytes()),
        Err(NeuralError::UnsupportedModel { .. })
    ));
}

#[test]
fn validates_ids_tile_sizes_and_enums() {
    for bad_id in ["", "../escape", "foo/bar", "Upper", "a..b", " leading"] {
        let json = MASK_SAM21_JSON.replace("mask-object-sam21-small", bad_id);
        assert!(
            matches!(
                ModelManifest::parse_dtmodel(json.as_bytes()),
                Err(NeuralError::InvalidManifest { .. })
            ),
            "expected InvalidManifest for id {bad_id:?}"
        );
    }

    for bad_tile in [0, 64, 513] {
        let json = RAWDENOISE_OKEINLA_JSON.replace("[512]", &format!("[{bad_tile}]"));
        assert!(
            matches!(
                ModelManifest::parse_dtmodel(json.as_bytes()),
                Err(NeuralError::InvalidManifest { .. })
            ),
            "expected InvalidManifest for rawdenoise tile {bad_tile}"
        );
    }

    for bad_upscale_tile in [32, 255] {
        let json = UPSCALE_BSRGAN_JSON.replace("[256]", &format!("[{bad_upscale_tile}]"));
        assert!(
            matches!(
                ModelManifest::parse_dtmodel(json.as_bytes()),
                Err(NeuralError::InvalidManifest { .. })
            ),
            "expected InvalidManifest for upscale tile {bad_upscale_tile}"
        );
    }

    let bad_wb = RAWDENOISE_OKEINLA_JSON.replace(r#""wb_norm": "none""#, r#""wb_norm": "custom""#);
    assert!(matches!(
        ModelManifest::parse_dtmodel(bad_wb.as_bytes()),
        Err(NeuralError::InvalidManifest { .. })
    ));

    let no_variants = r#"{
        "id": "rawdenoise-empty",
        "name": "empty",
        "description": "missing variants",
        "task": "rawdenoise",
        "backend": "onnx",
        "version": "1.0",
        "tiling": true,
        "attributes": { "input_sizes": [512] }
    }"#;
    assert!(matches!(
        ModelManifest::parse_dtmodel(no_variants.as_bytes()),
        Err(NeuralError::InvalidManifest { .. })
    ));

    assert!(matches!(
        ModelManifest::parse_dtmodel(b"{not valid json"),
        Err(NeuralError::InvalidManifest { .. })
    ));
}

#[test]
fn target_mean_distinguishes_absent_null_numeric_and_invalid() {
    let base_with = |target_line: &str| {
        format!(
            r#"{{
                "id": "rawdenoise-lin",
                "name": "linear",
                "description": "linear",
                "task": "rawdenoise",
                "backend": "onnx",
                "version": "1.0",
                "tiling": true,
                "attributes": {{
                    "input_sizes": [512],
                    "model_linear": {{
                        "input_kind": "linear_v1"
                        {target_line}
                    }}
                }}
            }}"#
        )
    };
    let target_of = |json: String| -> Option<f32> {
        let manifest = ModelManifest::parse_dtmodel(json.as_bytes()).expect("valid linear");
        let ModelTask::RawDenoise(spec) = manifest.task else {
            panic!("expected rawdenoise");
        };
        spec.linear.expect("linear").contract.target_mean
    };

    assert_eq!(target_of(base_with("")), Some(0.30));
    assert_eq!(target_of(base_with(r#", "target_mean": null"#)), None);
    assert_eq!(target_of(base_with(r#", "target_mean": "none""#)), None);
    assert_eq!(target_of(base_with(r#", "target_mean": 0.25"#)), Some(0.25));
    assert_eq!(
        target_of(base_with(r#", "target_mean": "0.25""#)),
        Some(0.25)
    );

    for bad in [
        r#", "target_mean": -0.1"#,
        r#", "target_mean": 0.0"#,
        r#", "target_mean": "bad""#,
    ] {
        assert!(matches!(
            ModelManifest::parse_dtmodel(base_with(bad).as_bytes()),
            Err(NeuralError::InvalidManifest { .. })
        ));
    }
}

#[test]
fn opens_package_and_tracks_model_id_across_manifest_and_weight_edits() {
    let scratch = ScratchDir::new("open");
    std::fs::write(scratch.path().join(CONFIG_FILE_NAME), RAWDENOISE_NIND_JSON).expect("config");
    std::fs::write(scratch.path().join("model_bayer.onnx"), b"bayer-v1-bytes").expect("bayer");
    std::fs::write(scratch.path().join("model_linear.onnx"), b"linear-v1-bytes").expect("linear");

    let pkg = ModelPackage::open(scratch.path()).expect("open package");
    assert_eq!(pkg.root(), scratch.path());
    assert_eq!(pkg.manifest().id, "rawdenoise-nind");

    let id_v1 = pkg.model_id(&["model_bayer.onnx"]).expect("model_id");
    assert_eq!(id_v1.contract_version, PACKAGE_CONTRACT_VERSION);

    // Changing manifest invalidates ModelId even when ONNX bytes stay identical.
    let edited_manifest =
        RAWDENOISE_NIND_JSON.replace(r#""wb_norm": "none""#, r#""wb_norm": "daylight""#);
    std::fs::write(scratch.path().join(CONFIG_FILE_NAME), edited_manifest).expect("edit config");
    let pkg_manifest_edited = ModelPackage::open(scratch.path()).expect("reopen");
    let id_v2 = pkg_manifest_edited
        .model_id(&["model_bayer.onnx"])
        .expect("model_id 2");
    assert_ne!(id_v1, id_v2);

    // Changing ONNX bytes also invalidates ModelId.
    std::fs::write(scratch.path().join("model_bayer.onnx"), b"bayer-v2-bytes").expect("edit onnx");
    let id_v3 = pkg_manifest_edited
        .model_id(&["model_bayer.onnx"])
        .expect("model_id 3");
    assert_ne!(id_v2, id_v3);

    // Matches direct ModelId::from_package computation.
    let expected = ModelId::from_package(
        pkg_manifest_edited.manifest().manifest_sha256,
        &[(
            "model_bayer.onnx",
            ModelFile::from_bytes(b"bayer-v2-bytes".to_vec())
                .id()
                .sha256,
        )],
    );
    assert_eq!(id_v3, expected);
}

#[test]
fn package_open_and_file_path_reject_missing_directory_non_file_and_traversal() {
    let scratch = ScratchDir::new("errors");

    // Missing config.json -> ModelMissing.
    assert!(matches!(
        ModelPackage::open(scratch.path()),
        Err(NeuralError::ModelMissing { .. })
    ));

    // Missing referenced .onnx -> ModelMissing.
    std::fs::write(
        scratch.path().join(CONFIG_FILE_NAME),
        RAWDENOISE_OKEINLA_JSON,
    )
    .expect("config");
    assert!(matches!(
        ModelPackage::open(scratch.path()),
        Err(NeuralError::ModelMissing { .. })
    ));

    // Directory in place of model_bayer.onnx -> InvalidManifest.
    std::fs::create_dir(scratch.path().join("model_bayer.onnx")).expect("dir instead of file");
    assert!(matches!(
        ModelPackage::open(scratch.path()),
        Err(NeuralError::InvalidManifest { .. })
    ));

    // Replace directory with regular file -> opens cleanly, then rejects traversal in file_path.
    std::fs::remove_dir(scratch.path().join("model_bayer.onnx")).expect("rm dir");
    std::fs::write(scratch.path().join("model_bayer.onnx"), b"ok").expect("onnx");
    let pkg = ModelPackage::open(scratch.path()).expect("open");
    for bad in [
        "",
        "../secret.onnx",
        "sub/model.onnx",
        "sub\\model.onnx",
        ".",
    ] {
        assert!(
            matches!(pkg.file_path(bad), Err(NeuralError::InvalidInput { .. })),
            "expected InvalidInput for path {bad:?}"
        );
    }
    assert!(matches!(
        pkg.model_id(&[]),
        Err(NeuralError::InvalidInput { .. })
    ));
}
