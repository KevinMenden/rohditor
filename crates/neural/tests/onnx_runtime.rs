//! The ONNX Runtime backends against PyTorch, on the tiny fixture model from
//! `ml/rohditor_ml/train/fixture.py` (random weights, the v1 layout), and the
//! real model when it is available. GPU and real-model tests are ignored.
#![cfg(feature = "onnx-runtime")]

use std::path::{Path, PathBuf};

use rohditor_image::{BayerPattern, LinearRgbSpace, MosaicImage};
use rohditor_neural::{
    Backend, CONFIG_FILE_NAME, ModelFile, ModelId, NeuralDemosaicer, NeuralError, OrtRunner,
    PACKAGE_CONTRACT_VERSION, TileRunner, TileTensor, Tiling,
};

fn data(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

/// Minimal little-endian float32 C-order `.npy` reader (format 1.0).
fn read_npy(path: &Path) -> (Vec<usize>, Vec<f32>) {
    let bytes = std::fs::read(path).expect("read npy");
    assert_eq!(&bytes[..6], b"\x93NUMPY");
    let header_len = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
    let header = std::str::from_utf8(&bytes[10..10 + header_len]).expect("ascii header");
    assert!(header.contains("'descr': '<f4'") && header.contains("'fortran_order': False"));
    let shape_text = header
        .split("'shape': (")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .expect("shape");
    let shape = shape_text
        .split(',')
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().parse().expect("dimension"))
        .collect();
    let values = bytes[10 + header_len..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect();
    (shape, values)
}

fn tiny_model(backend: Backend) -> (OrtRunner, ModelId) {
    let model = ModelFile::read(&data("tiny.onnx")).expect("fixture model");
    let runner = OrtRunner::new(&model, backend).expect("session");
    assert_eq!(runner.backend(), backend);
    (runner, model.id())
}

#[test]
fn onnx_runtime_on_the_cpu_matches_pytorch_on_the_fixture() {
    matches_pytorch_on_the_fixture(Backend::Cpu);
}

#[test]
#[ignore = "needs a GPU for ONNX Runtime's WebGPU provider"]
fn onnx_runtime_on_the_gpu_matches_pytorch_on_the_fixture() {
    matches_pytorch_on_the_fixture(Backend::Gpu);
}

/// The smoke test CI also runs outside cargo on every platform, so that the
/// binary must find Dawn's library itself (rpath, or next to the `.exe`).
/// Without a usable adapter the CPU is the expected result, and the
/// subscriber prints why the GPU was not used.
#[test]
fn onnx_runtime_prefers_the_gpu_and_falls_back_to_the_cpu() {
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_test_writer()
        .try_init();
    let model = ModelFile::read(&data("tiny.onnx")).expect("fixture model");
    let runner = OrtRunner::preferring_gpu(&model).expect("a GPU or CPU session");
    eprintln!("neural smoke test ran on: {}", runner.backend());
    check_against_pytorch(&runner, runner.backend());
}

#[test]
fn from_file_matches_pytorch_on_the_fixture() {
    let runner = OrtRunner::from_file(&data("tiny.onnx"), Backend::Cpu).expect("from_file session");
    assert_eq!(runner.backend(), Backend::Cpu);
    check_against_pytorch(&runner, Backend::Cpu);
}

#[test]
fn from_file_reports_missing_file() {
    let missing = Path::new("/nonexistent/model.onnx");
    assert!(matches!(
        OrtRunner::from_file(missing, Backend::Cpu),
        Err(NeuralError::ModelMissing { .. })
    ));
    assert!(matches!(
        OrtRunner::preferring_gpu_from_file(missing),
        Err(NeuralError::ModelMissing { .. })
    ));
}

fn matches_pytorch_on_the_fixture(backend: Backend) {
    let (runner, _) = tiny_model(backend);
    check_against_pytorch(&runner, backend);
}

fn check_against_pytorch(runner: &OrtRunner, backend: Backend) {
    let (input_shape, input) = read_npy(&data("tiny_input.npy"));
    let (expected_shape, expected) = read_npy(&data("tiny_expected.npy"));
    let tensor = TileTensor::new(input_shape[1], input_shape[2], input_shape[3], input)
        .expect("input tensor");
    let output = runner.run_tile(&tensor).expect("inference");
    assert_eq!(output.shape().to_vec(), expected_shape);
    let worst = output
        .data()
        .iter()
        .zip(&expected)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    eprintln!("{backend} vs PyTorch: max |diff| {worst:.2e}");
    assert!(
        worst < 1e-4,
        "ONNX Runtime ({backend}) differs from PyTorch by {worst}"
    );
}

/// A smooth asymmetric scene with deterministic noise.
fn scene(width: usize, height: usize, pattern: BayerPattern) -> MosaicImage<f32> {
    let mut state = 0x9e37_79b9_u32;
    let data = (0..width * height)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let (x, y) = (i % width, i / width);
            let base = 0.15 + 0.4 * (x as f32 / width as f32) + 0.25 * (y as f32 / height as f32);
            base * [0.45, 1.0, 0.6][pattern.color_at(x, y).channel_index()]
                + 0.01 * (state as f32 / u32::MAX as f32 - 0.5)
        })
        .collect();
    MosaicImage::new(width, height, width, pattern, data).expect("mosaic")
}

fn max_difference(a: &[f32], b: &[f32]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f32::max)
}

#[test]
fn tiles_run_through_onnx_runtime_and_stitch() {
    let tiled = |tiling: Tiling| {
        let (runner, id) = tiny_model(Backend::Cpu);
        NeuralDemosaicer::new(Box::new(runner), id).with_tiling(tiling)
    };
    let mosaic = scene(150, 90, BayerPattern::Grbg);
    let whole = tiled(Tiling::new(512, 32).expect("tiling"))
        .reconstruct(&mosaic, [2.1, 1.0, 1.5], &|| false)
        .expect("whole");
    let stitched = tiled(Tiling::new(64, 32).expect("tiling"))
        .reconstruct(&mosaic, [2.1, 1.0, 1.5], &|| false)
        .expect("tiles");
    let difference = max_difference(whole.data(), stitched.data());
    eprintln!("fixture tiles vs one pass: {difference:.2e}");
    assert!(difference < 1e-5, "stitched tiles differ by {difference}");
}

fn real_model() -> Option<PathBuf> {
    let path = std::env::var_os("ROHDITOR_NEURAL_MODEL").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ml/runs/shippable/export/model.onnx"),
        PathBuf::from,
    );
    path.exists().then_some(path)
}

/// With the real model, contract tiles (1024 + 128 halo) must equal one
/// whole-image pass: the halo covers the receptive field.
#[test]
#[ignore = "needs the model (ROHDITOR_NEURAL_MODEL or ml/runs/shippable/export)"]
fn real_model_tiles_match_one_big_tile() {
    let Some(path) = real_model() else {
        eprintln!("model not found; skipping");
        return;
    };
    let mosaic = scene(2100, 1300, BayerPattern::Rggb);
    let run = |tiling: Tiling| {
        NeuralDemosaicer::load(&path, Backend::Gpu)
            .expect("load")
            .with_tiling(tiling)
            .reconstruct(&mosaic, [2.0, 1.0, 1.6], &|| false)
            .expect("reconstruct")
    };
    let whole = run(Tiling::new(2048, 128).expect("tiling"));
    let tiled = run(Tiling::CONTRACT);
    let difference = max_difference(whole.data(), tiled.data());
    eprintln!("contract tiles vs one pass: max |diff| {difference:.2e}");
    assert!(difference < 1e-5, "stitched tiles differ by {difference}");
}

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "rohditor-neural-ort-{label}-{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&path));
        std::fs::create_dir_all(&path).expect("create scratch dir");
        Self(path)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

#[test]
fn bayer_v1_package_loads_and_reconstructs_through_onnx_runtime() {
    let dir = ScratchDir::new("bayer-package");
    let config = r#"{
        "id": "tiny-bayer-v1",
        "name": "tiny bayer",
        "description": "fixture model packaged as bayer_v1",
        "task": "rawdenoise",
        "arch": "unet",
        "backend": "onnx",
        "version": "1.0",
        "tiling": true,
        "attributes": {
            "input_sizes": [128],
            "model_bayer": {
                "input_kind": "bayer_v1",
                "bayer_orientation": "force_rggb",
                "edge_pad": "mirror_cropped",
                "wb_norm": "none",
                "output_scale": "match_gain"
            }
        }
    }"#;
    std::fs::write(dir.0.join(CONFIG_FILE_NAME), config).expect("config");
    std::fs::copy(data("tiny.onnx"), dir.0.join("model_bayer.onnx")).expect("copy tiny.onnx");

    let demosaicer =
        NeuralDemosaicer::load_package(&dir.0, Backend::Cpu).expect("load_package bayer_v1");
    assert_eq!(
        demosaicer.model_id().contract_version,
        PACKAGE_CONTRACT_VERSION
    );

    // 290x195 under 128-packed tiles (overlap 32 -> step 64 packed = 128 sensor px)
    // exercises a 3x2 grid of fixed-size ONNX tiles with overlap blending.
    let mosaic = scene(290, 195, BayerPattern::Grbg);
    let rgb = demosaicer
        .reconstruct(&mosaic, [2.0, 1.0, 1.5], &|| false)
        .expect("reconstruct bayer_v1");
    assert_eq!((rgb.width(), rgb.height()), (290, 195));
    assert_eq!(rgb.space(), LinearRgbSpace::CameraNative);
    assert!(rgb.data().iter().all(|value| value.is_finite()));

    // Non-rawdenoise packages are rejected cleanly.
    let upscale_dir = ScratchDir::new("upscale-package");
    let upscale_config = r#"{
        "id": "upscale-fixture",
        "name": "upscale fixture",
        "description": "not a rawdenoise package",
        "task": "upscale",
        "backend": "onnx",
        "version": "1.0",
        "tiling": true,
        "attributes": {
            "model_x2": { "input_sizes": [128] }
        }
    }"#;
    std::fs::write(upscale_dir.0.join(CONFIG_FILE_NAME), upscale_config).expect("upscale config");
    std::fs::copy(data("tiny.onnx"), upscale_dir.0.join("model_x2.onnx")).expect("copy model_x2");
    assert!(matches!(
        NeuralDemosaicer::load_package(&upscale_dir.0, Backend::Cpu),
        Err(NeuralError::UnsupportedModel { .. })
    ));
}

#[test]
#[ignore = "needs a rawdenoise .dtmodel package (ROHDITOR_BAYER_PACKAGE)"]
fn real_bayer_v1_package_reconstructs_seamlessly() {
    let Some(dir) = std::env::var_os("ROHDITOR_BAYER_PACKAGE").map(PathBuf::from) else {
        eprintln!("ROHDITOR_BAYER_PACKAGE is not set; skipping");
        return;
    };
    if !dir.is_dir() {
        eprintln!(
            "ROHDITOR_BAYER_PACKAGE {} not found; skipping",
            dir.display()
        );
        return;
    }
    let demosaicer = NeuralDemosaicer::load_package(&dir, Backend::Gpu).expect("load_package");
    let mosaic = scene(2100, 1300, BayerPattern::Rggb);
    let input_mean: f64 =
        mosaic.data().iter().map(|&v| f64::from(v)).sum::<f64>() / mosaic.data().len() as f64;
    let rgb = demosaicer
        .reconstruct(&mosaic, [2.0, 1.0, 1.6], &|| false)
        .expect("reconstruct");
    assert_eq!((rgb.width(), rgb.height()), (2100, 1300));
    assert_eq!(rgb.space(), LinearRgbSpace::CameraNative);
    assert!(rgb.data().iter().all(|v| v.is_finite()));
    let output_mean: f64 =
        rgb.data().iter().map(|&v| f64::from(v)).sum::<f64>() / rgb.data().len() as f64;
    assert!(
        output_mean >= 0.25 * input_mean && output_mean <= 4.0 * input_mean,
        "output mean {output_mean} drifted far from input mean {input_mean}"
    );
}
