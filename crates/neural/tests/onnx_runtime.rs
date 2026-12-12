//! The ONNX Runtime backends against PyTorch, on the tiny fixture model from
//! `ml/rohditor_ml/train/fixture.py` (random weights, the v1 layout), and the
//! real model when it is available. GPU and real-model tests are ignored.
#![cfg(feature = "onnx-runtime")]

use std::path::{Path, PathBuf};

use rohditor_image::{
    BayerPattern, DisplayColorSpace, DisplayRgbImage, LinearRgbSpace, MosaicImage,
};
use rohditor_neural::{
    Backend, CONFIG_FILE_NAME, ModelFile, ModelId, NeuralDemosaicer, NeuralError, OrtRunner,
    PACKAGE_CONTRACT_VERSION, TileRunner, TileTensor, Tiling, UpscaleFactor, Upscaler,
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

#[test]
fn upscale_package_loads_and_upscales_2x_and_4x_through_onnx_runtime() {
    let dir = ScratchDir::new("upscale-ort");
    let config = r#"{
        "id": "upscale-resize-fixture",
        "name": "upscale resize fixture",
        "description": "synthetic nearest-neighbor resize fixture",
        "task": "upscale",
        "arch": "realplksr",
        "backend": "onnx",
        "version": "1.0",
        "tiling": true,
        "attributes": {
            "model_x2": { "input_sizes": [64] },
            "model_x4": { "input_sizes": [48] }
        }
    }"#;
    std::fs::write(dir.0.join(CONFIG_FILE_NAME), config).expect("config");
    std::fs::write(dir.0.join("model_x2.onnx"), resize_onnx(64, 2)).expect("model_x2.onnx");
    std::fs::write(dir.0.join("model_x4.onnx"), resize_onnx(48, 4)).expect("model_x4.onnx");

    let run = |width: usize, height: usize, factor: UpscaleFactor| {
        let upscaler =
            Upscaler::load_package(&dir.0, factor, Backend::Cpu).expect("load_package upscale");
        assert_eq!(
            upscaler.model_id().contract_version,
            PACKAGE_CONTRACT_VERSION
        );
        let data: Vec<f32> = (0..height)
            .flat_map(|y| {
                (0..width).flat_map(move |x| {
                    [
                        ((x * 11 + y * 3) % 97) as f32 / 96.0,
                        ((x * 7 + y * 13 + 19) % 97) as f32 / 96.0,
                        ((x * 17 + y * 5 + 31) % 97) as f32 / 96.0,
                    ]
                })
            })
            .collect();
        let src = DisplayRgbImage::new(width, height, width * 3, DisplayColorSpace::SRGB, data)
            .expect("src image");
        let dst = upscaler.upscale(&src, &|| false).expect("upscale");
        let scale = factor.scale();
        assert_eq!((dst.width(), dst.height()), (width * scale, height * scale));
        assert_eq!(dst.color_space(), DisplayColorSpace::SRGB);
        for y in 0..height {
            for x in 0..width {
                let s = src.pixel(x, y).expect("src px");
                for dy in 0..scale {
                    for dx in 0..scale {
                        let d = dst.pixel(x * scale + dx, y * scale + dy).expect("dst px");
                        for c in 0..3 {
                            assert!(
                                (d[c] - s[c]).abs() < 1e-6,
                                "{factor} at ({x},{y})+({dx},{dy}) c={c}: {} vs {}",
                                d[c],
                                s[c]
                            );
                        }
                    }
                }
            }
        }
    };

    run(95, 67, UpscaleFactor::X2);
    run(53, 39, UpscaleFactor::X4);

    // A 2x-only package rejects requests for 4x, and rawdenoise packages are rejected.
    let only_x2_dir = ScratchDir::new("upscale-only-x2");
    let only_x2_config = r#"{
        "id": "upscale-only-x2",
        "name": "upscale only x2",
        "description": "2x only",
        "task": "upscale",
        "backend": "onnx",
        "version": "1.0",
        "tiling": true,
        "attributes": { "model_x2": { "input_sizes": [64] } }
    }"#;
    std::fs::write(only_x2_dir.0.join(CONFIG_FILE_NAME), only_x2_config).expect("config");
    std::fs::write(only_x2_dir.0.join("model_x2.onnx"), resize_onnx(64, 2)).expect("model_x2.onnx");
    assert!(matches!(
        Upscaler::load_package(&only_x2_dir.0, UpscaleFactor::X4, Backend::Cpu),
        Err(NeuralError::UnsupportedModel { .. })
    ));

    let raw_dir = ScratchDir::new("upscale-rejects-raw");
    let raw_config = r#"{
        "id": "raw-not-upscale",
        "name": "raw",
        "description": "not an upscale model",
        "task": "rawdenoise",
        "backend": "onnx",
        "version": "1.0",
        "tiling": true,
        "attributes": {
            "input_sizes": [128],
            "model_bayer": { "input_kind": "bayer_v1" }
        }
    }"#;
    std::fs::write(raw_dir.0.join(CONFIG_FILE_NAME), raw_config).expect("raw config");
    std::fs::copy(data("tiny.onnx"), raw_dir.0.join("model_bayer.onnx")).expect("tiny.onnx");
    assert!(matches!(
        Upscaler::load_package(&raw_dir.0, UpscaleFactor::X2, Backend::Cpu),
        Err(NeuralError::UnsupportedModel { .. })
    ));
}

/// Encode a minimal valid opset-13 ONNX `Resize` graph (`[1, 3, T, T] -> [1, 3, T*S, T*S]`)
/// with nearest-neighbor scaling so ORT package loading and execution can be tested end-to-end
/// without external model weights.
fn resize_onnx(tile_size: usize, scale: usize) -> Vec<u8> {
    fn varint(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
    }
    fn field_varint(out: &mut Vec<u8>, field: u32, v: u64) {
        varint(out, u64::from(field << 3));
        varint(out, v);
    }
    fn field_bytes(out: &mut Vec<u8>, field: u32, bytes: &[u8]) {
        varint(out, u64::from((field << 3) | 2));
        varint(out, bytes.len() as u64);
        out.extend_from_slice(bytes);
    }
    fn str_attr(name: &str, val: &[u8]) -> Vec<u8> {
        let mut attr = Vec::new();
        field_bytes(&mut attr, 1, name.as_bytes());
        field_bytes(&mut attr, 4, val);
        field_varint(&mut attr, 20, 3); // AttributeProto.STRING
        attr
    }
    fn value_info(name: &str, dims: [usize; 4]) -> Vec<u8> {
        let mut shape = Vec::new();
        for dim in dims {
            let mut d = Vec::new();
            field_varint(&mut d, 1, dim as u64);
            field_bytes(&mut shape, 1, &d);
        }
        let mut tt = Vec::new();
        field_varint(&mut tt, 1, 1); // FLOAT
        field_bytes(&mut tt, 2, &shape);
        let mut tp = Vec::new();
        field_bytes(&mut tp, 1, &tt);
        let mut vi = Vec::new();
        field_bytes(&mut vi, 1, name.as_bytes());
        field_bytes(&mut vi, 2, &tp);
        vi
    }

    let mut scales_init = Vec::new();
    field_varint(&mut scales_init, 1, 4); // dims: [4]
    field_varint(&mut scales_init, 2, 1); // data_type: FLOAT
    field_bytes(&mut scales_init, 8, b"scales");
    let raw: Vec<u8> = [1.0_f32, 1.0, scale as f32, scale as f32]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    field_bytes(&mut scales_init, 9, &raw);

    let mut node = Vec::new();
    field_bytes(&mut node, 1, b"x");
    field_bytes(&mut node, 1, b"");
    field_bytes(&mut node, 1, b"scales");
    field_bytes(&mut node, 2, b"y");
    field_bytes(&mut node, 4, b"Resize");
    field_bytes(&mut node, 5, &str_attr("mode", b"nearest"));
    field_bytes(&mut node, 5, &str_attr("nearest_mode", b"floor"));
    field_bytes(
        &mut node,
        5,
        &str_attr("coordinate_transformation_mode", b"asymmetric"),
    );

    let out_tile = tile_size * scale;
    let mut graph = Vec::new();
    field_bytes(&mut graph, 1, &node);
    field_bytes(&mut graph, 2, b"upscale");
    field_bytes(&mut graph, 5, &scales_init);
    field_bytes(
        &mut graph,
        11,
        &value_info("x", [1, 3, tile_size, tile_size]),
    );
    field_bytes(&mut graph, 12, &value_info("y", [1, 3, out_tile, out_tile]));

    let mut opset = Vec::new();
    field_bytes(&mut opset, 1, b"");
    field_varint(&mut opset, 2, 13);

    let mut model = Vec::new();
    field_varint(&mut model, 1, 8); // ir_version
    field_bytes(&mut model, 7, &graph);
    field_bytes(&mut model, 8, &opset);
    model
}
