//! The ONNX Runtime backends against PyTorch, on the tiny fixture model from
//! `ml/rohditor_ml/train/fixture.py` (random weights, the v1 layout), and the
//! real model when it is available. GPU and real-model tests are ignored.
#![cfg(feature = "onnx-runtime")]

use std::path::{Path, PathBuf};

use rohditor_image::{
    BayerPattern, DisplayColorSpace, DisplayRgbImage, LinearRgbSpace, MosaicImage,
};
use rohditor_neural::{
    Backend, BackendChoice, CONFIG_FILE_NAME, InteractiveSegmenter, ModelFile, ModelId,
    ModelSource, NeuralDemosaicer, NeuralError, OrtRunner, OrtSession, PACKAGE_CONTRACT_VERSION,
    PromptPoint, SessionRunner, Tensor, TileRunner, TileTensor, Tiling, UpscaleFactor, Upscaler,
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
    let runner = OrtRunner::open(
        ModelSource::Bytes(model.bytes()),
        BackendChoice::Exactly(backend),
        None,
    )
    .expect("session");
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
    let runner = OrtRunner::open(
        ModelSource::Bytes(model.bytes()),
        BackendChoice::PreferGpu,
        None,
    )
    .expect("a GPU or CPU session");
    eprintln!("neural smoke test ran on: {}", runner.backend());
    check_against_pytorch(&runner, runner.backend());
}

#[test]
fn from_file_matches_pytorch_on_the_fixture() {
    let path = data("tiny.onnx");
    let runner = OrtRunner::open(
        ModelSource::File(&path),
        BackendChoice::Exactly(Backend::Cpu),
        None,
    )
    .expect("from_file session");
    assert_eq!(runner.backend(), Backend::Cpu);
    check_against_pytorch(&runner, Backend::Cpu);
}

#[test]
fn from_file_reports_missing_file() {
    let missing = Path::new("/nonexistent/model.onnx");
    assert!(matches!(
        OrtRunner::open(
            ModelSource::File(missing),
            BackendChoice::Exactly(Backend::Cpu),
            None,
        ),
        Err(NeuralError::ModelMissing { .. })
    ));
    assert!(matches!(
        OrtRunner::open(ModelSource::File(missing), BackendChoice::PreferGpu, None),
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

#[derive(Clone, Copy)]
enum OnnxDim<'a> {
    Fixed(usize),
    Dynamic(&'a str),
}

enum OnnxInitData<'a> {
    Float(&'a [f32]),
    Int64(&'a [i64]),
}

struct OnnxInit<'a> {
    name: &'a str,
    dims: &'a [usize],
    data: OnnxInitData<'a>,
}

struct OnnxAttr<'a> {
    name: &'a str,
    int_val: i64,
}

struct OnnxNode<'a> {
    inputs: &'a [&'a str],
    outputs: &'a [&'a str],
    op_type: &'a str,
    attrs: &'a [OnnxAttr<'a>],
}

/// Build an opset-13 float/int64 ONNX graph with arbitrary named inputs, outputs,
/// fixed/symbolic dimensions, initializers, and nodes for ONNX Runtime tests.
fn build_onnx_graph(
    graph_name: &str,
    inputs: &[(&str, &[OnnxDim<'_>])],
    outputs: &[(&str, &[OnnxDim<'_>])],
    initializers: &[OnnxInit<'_>],
    nodes: &[OnnxNode<'_>],
) -> Vec<u8> {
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
    fn value_info(name: &str, dims: &[OnnxDim<'_>]) -> Vec<u8> {
        let mut shape = Vec::new();
        for dim in dims {
            let mut d = Vec::new();
            match *dim {
                OnnxDim::Fixed(v) => field_varint(&mut d, 1, v as u64),
                OnnxDim::Dynamic(param) => field_bytes(&mut d, 2, param.as_bytes()),
            }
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
    fn initializer(init: &OnnxInit<'_>) -> Vec<u8> {
        let mut tp = Vec::new();
        for &dim in init.dims {
            field_varint(&mut tp, 1, dim as u64);
        }
        let (data_type, raw): (u64, Vec<u8>) = match init.data {
            OnnxInitData::Float(values) => {
                (1, values.iter().flat_map(|v| v.to_le_bytes()).collect())
            }
            OnnxInitData::Int64(values) => {
                (7, values.iter().flat_map(|v| v.to_le_bytes()).collect())
            }
        };
        field_varint(&mut tp, 2, data_type);
        field_bytes(&mut tp, 8, init.name.as_bytes());
        field_bytes(&mut tp, 9, &raw);
        tp
    }
    fn node_proto(node: &OnnxNode<'_>) -> Vec<u8> {
        let mut np = Vec::new();
        for input in node.inputs {
            field_bytes(&mut np, 1, input.as_bytes());
        }
        for output in node.outputs {
            field_bytes(&mut np, 2, output.as_bytes());
        }
        field_bytes(&mut np, 4, node.op_type.as_bytes());
        for attr in node.attrs {
            let mut ap = Vec::new();
            field_bytes(&mut ap, 1, attr.name.as_bytes());
            field_varint(&mut ap, 3, attr.int_val as u64);
            field_varint(&mut ap, 20, 2); // AttributeProto.INT
            field_bytes(&mut np, 5, &ap);
        }
        np
    }

    let mut graph = Vec::new();
    for node in nodes {
        field_bytes(&mut graph, 1, &node_proto(node));
    }
    field_bytes(&mut graph, 2, graph_name.as_bytes());
    for init in initializers {
        field_bytes(&mut graph, 5, &initializer(init));
    }
    for (name, dims) in inputs {
        field_bytes(&mut graph, 11, &value_info(name, dims));
    }
    for (name, dims) in outputs {
        field_bytes(&mut graph, 12, &value_info(name, dims));
    }

    let mut opset = Vec::new();
    field_bytes(&mut opset, 1, b"");
    field_varint(&mut opset, 2, 13);

    let mut model = Vec::new();
    field_varint(&mut model, 1, 8); // ir_version
    field_bytes(&mut model, 7, &graph);
    field_bytes(&mut model, 8, &opset);
    model
}

fn synthetic_multi_tensor_onnx() -> Vec<u8> {
    let keepdims_one = [OnnxAttr {
        name: "keepdims",
        int_val: 1,
    }];
    build_onnx_graph(
        "multi_io",
        &[
            (
                "point_coords",
                &[
                    OnnxDim::Fixed(1),
                    OnnxDim::Dynamic("num_points"),
                    OnnxDim::Fixed(2),
                ],
            ),
            (
                "point_labels",
                &[OnnxDim::Fixed(1), OnnxDim::Dynamic("num_points")],
            ),
            ("has_mask_input", &[OnnxDim::Fixed(1)]),
            (
                "mask_input",
                &[
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(4),
                    OnnxDim::Fixed(4),
                ],
            ),
        ],
        &[
            (
                "coords_sum",
                &[OnnxDim::Fixed(1), OnnxDim::Fixed(1), OnnxDim::Fixed(2)],
            ),
            ("labels_sum", &[OnnxDim::Fixed(1), OnnxDim::Fixed(1)]),
            (
                "mask_scaled",
                &[
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(4),
                    OnnxDim::Fixed(4),
                ],
            ),
        ],
        &[OnnxInit {
            name: "axis1",
            dims: &[1],
            data: OnnxInitData::Int64(&[1]),
        }],
        &[
            OnnxNode {
                inputs: &["point_coords", "axis1"],
                outputs: &["coords_sum"],
                op_type: "ReduceSum",
                attrs: &keepdims_one,
            },
            OnnxNode {
                inputs: &["point_labels", "axis1"],
                outputs: &["labels_sum"],
                op_type: "ReduceSum",
                attrs: &keepdims_one,
            },
            OnnxNode {
                inputs: &["mask_input", "has_mask_input"],
                outputs: &["mask_scaled"],
                op_type: "Mul",
                attrs: &[],
            },
        ],
    )
}

#[test]
fn ort_session_runs_named_multi_tensor_inputs_and_outputs() {
    let bytes = synthetic_multi_tensor_onnx();
    let session = OrtSession::open(
        ModelSource::Bytes(&bytes),
        BackendChoice::Exactly(Backend::Cpu),
    )
    .expect("from_bytes");
    assert_eq!(session.backend(), Backend::Cpu);
    assert_eq!(
        session.input_names(),
        &[
            "point_coords",
            "point_labels",
            "has_mask_input",
            "mask_input"
        ]
    );
    assert_eq!(
        session.output_names(),
        &["coords_sum", "labels_sum", "mask_scaled"]
    );

    let missing = Path::new("/nonexistent/sam2_encoder.onnx");
    assert!(matches!(
        OrtSession::open(
            ModelSource::File(missing),
            BackendChoice::Exactly(Backend::Cpu),
        ),
        Err(NeuralError::ModelMissing { .. })
    ));
    assert!(matches!(
        OrtSession::open(ModelSource::File(missing), BackendChoice::PreferGpu),
        Err(NeuralError::ModelMissing { .. })
    ));

    // Empty inputs should be rejected cleanly before calling ORT.
    assert!(matches!(
        session.run(&[]),
        Err(NeuralError::InvalidInput { .. })
    ));

    // Supply N=2 points with inputs passed in shuffled order.
    let coords = Tensor::new(vec![1, 2, 2], vec![10.0, 20.0, 30.0, 40.0]).expect("coords");
    let labels = Tensor::new(vec![1, 2], vec![1.0, 0.0]).expect("labels");
    let has_mask = Tensor::new(vec![1], vec![2.0]).expect("has_mask");
    let mask = Tensor::new(vec![1, 1, 4, 4], vec![0.5; 16]).expect("mask");

    let outputs = session
        .run(&[
            ("mask_input", &mask),
            ("has_mask_input", &has_mask),
            ("point_labels", &labels),
            ("point_coords", &coords),
        ])
        .expect("run N=2");
    let find = |name: &str| {
        outputs
            .iter()
            .find(|(out_name, _)| out_name == name)
            .expect(name)
            .1
            .clone()
    };
    let coords_sum = find("coords_sum");
    assert_eq!(coords_sum.shape(), &[1, 1, 2]);
    assert_eq!(coords_sum.data(), &[40.0, 60.0]);
    let labels_sum = find("labels_sum");
    assert_eq!(labels_sum.shape(), &[1, 1]);
    assert_eq!(labels_sum.data(), &[1.0]);
    let mask_scaled = find("mask_scaled");
    assert_eq!(mask_scaled.shape(), &[1, 1, 4, 4]);
    assert!(mask_scaled.data().iter().all(|&v| (v - 1.0).abs() < 1e-6));

    // Dynamic num_points = 4 and file-backed load.
    let dir = ScratchDir::new("ort-session-file");
    let model_path = dir.0.join("multi.onnx");
    std::fs::write(&model_path, &bytes).expect("write onnx");
    let file_session = OrtSession::open(
        ModelSource::File(&model_path),
        BackendChoice::Exactly(Backend::Cpu),
    )
    .expect("from_file");
    let coords4 =
        Tensor::new(vec![1, 4, 2], vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]).expect("coords4");
    let labels4 = Tensor::new(vec![1, 4], vec![1.0, 0.0, 1.0, -1.0]).expect("labels4");
    let has_mask4 = Tensor::new(vec![1], vec![0.0]).expect("has_mask4");
    let outputs4 = file_session
        .run(&[
            ("point_coords", &coords4),
            ("point_labels", &labels4),
            ("has_mask_input", &has_mask4),
            ("mask_input", &mask),
        ])
        .expect("run N=4");
    let coords4_sum = &outputs4
        .iter()
        .find(|(name, _)| name == "coords_sum")
        .expect("coords_sum")
        .1;
    assert_eq!(coords4_sum.data(), &[16.0, 20.0]);
    let mask4_scaled = &outputs4
        .iter()
        .find(|(name, _)| name == "mask_scaled")
        .expect("mask_scaled")
        .1;
    assert!(mask4_scaled.data().iter().all(|&v| v == 0.0));
}

fn synthetic_sam2_encoder_onnx() -> Vec<u8> {
    let starts = [0_i64, 0, 0, 0];
    let end_hr0 = [1_i64, 1, 256, 256];
    let end_hr1 = [1_i64, 1, 128, 128];
    let end_embed = [1_i64, 1, 64, 64];
    build_onnx_graph(
        "sam2_encoder",
        &[(
            "image",
            &[
                OnnxDim::Fixed(1),
                OnnxDim::Fixed(3),
                OnnxDim::Fixed(1024),
                OnnxDim::Fixed(1024),
            ],
        )],
        &[
            (
                "high_res_feats_0",
                &[
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(256),
                    OnnxDim::Fixed(256),
                ],
            ),
            (
                "high_res_feats_1",
                &[
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(128),
                    OnnxDim::Fixed(128),
                ],
            ),
            (
                "image_embed",
                &[
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(64),
                    OnnxDim::Fixed(64),
                ],
            ),
        ],
        &[
            OnnxInit {
                name: "starts",
                dims: &[4],
                data: OnnxInitData::Int64(&starts),
            },
            OnnxInit {
                name: "end_hr0",
                dims: &[4],
                data: OnnxInitData::Int64(&end_hr0),
            },
            OnnxInit {
                name: "end_hr1",
                dims: &[4],
                data: OnnxInitData::Int64(&end_hr1),
            },
            OnnxInit {
                name: "end_embed",
                dims: &[4],
                data: OnnxInitData::Int64(&end_embed),
            },
        ],
        &[
            OnnxNode {
                inputs: &["image", "starts", "end_hr0"],
                outputs: &["high_res_feats_0"],
                op_type: "Slice",
                attrs: &[],
            },
            OnnxNode {
                inputs: &["image", "starts", "end_hr1"],
                outputs: &["high_res_feats_1"],
                op_type: "Slice",
                attrs: &[],
            },
            OnnxNode {
                inputs: &["image", "starts", "end_embed"],
                outputs: &["image_embed"],
                op_type: "Slice",
                attrs: &[],
            },
        ],
    )
}

fn synthetic_sam2_decoder_onnx() -> Vec<u8> {
    let keepdims_one = [OnnxAttr {
        name: "keepdims",
        int_val: 1,
    }];
    let plane = 256 * 256;
    let mut cand_bias = Vec::with_capacity(3 * plane);
    cand_bias.extend(std::iter::repeat_n(-2.0_f32, plane));
    cand_bias.extend(std::iter::repeat_n(1.5_f32, plane));
    cand_bias.extend(std::iter::repeat_n(-1.0_f32, plane));
    let iou_const = [0.25_f32, 0.92, 0.40];

    build_onnx_graph(
        "sam2_decoder",
        &[
            (
                "image_embed",
                &[
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(64),
                    OnnxDim::Fixed(64),
                ],
            ),
            (
                "high_res_feats_0",
                &[
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(256),
                    OnnxDim::Fixed(256),
                ],
            ),
            (
                "high_res_feats_1",
                &[
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(128),
                    OnnxDim::Fixed(128),
                ],
            ),
            (
                "point_coords",
                &[
                    OnnxDim::Fixed(1),
                    OnnxDim::Dynamic("num_points"),
                    OnnxDim::Fixed(2),
                ],
            ),
            (
                "point_labels",
                &[OnnxDim::Fixed(1), OnnxDim::Dynamic("num_points")],
            ),
            (
                "mask_input",
                &[
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(256),
                    OnnxDim::Fixed(256),
                ],
            ),
            ("has_mask_input", &[OnnxDim::Fixed(1)]),
        ],
        &[
            (
                "masks",
                &[
                    OnnxDim::Fixed(1),
                    OnnxDim::Fixed(3),
                    OnnxDim::Fixed(256),
                    OnnxDim::Fixed(256),
                ],
            ),
            ("iou_predictions", &[OnnxDim::Fixed(1), OnnxDim::Fixed(3)]),
        ],
        &[
            OnnxInit {
                name: "cand_bias",
                dims: &[1, 3, 256, 256],
                data: OnnxInitData::Float(&cand_bias),
            },
            OnnxInit {
                name: "iou_const",
                dims: &[1, 3],
                data: OnnxInitData::Float(&iou_const),
            },
            OnnxInit {
                name: "eps",
                dims: &[1],
                data: OnnxInitData::Float(&[1e-6]),
            },
            OnnxInit {
                name: "zero",
                dims: &[1],
                data: OnnxInitData::Float(&[0.0]),
            },
            OnnxInit {
                name: "axis1",
                dims: &[1],
                data: OnnxInitData::Int64(&[1]),
            },
        ],
        &[
            OnnxNode {
                inputs: &["image_embed"],
                outputs: &["sum_e"],
                op_type: "ReduceSum",
                attrs: &keepdims_one,
            },
            OnnxNode {
                inputs: &["high_res_feats_0"],
                outputs: &["sum_h0"],
                op_type: "ReduceSum",
                attrs: &keepdims_one,
            },
            OnnxNode {
                inputs: &["high_res_feats_1"],
                outputs: &["sum_h1"],
                op_type: "ReduceSum",
                attrs: &keepdims_one,
            },
            OnnxNode {
                inputs: &["point_coords"],
                outputs: &["sum_pc"],
                op_type: "ReduceSum",
                attrs: &keepdims_one,
            },
            OnnxNode {
                inputs: &["point_labels"],
                outputs: &["sum_pl"],
                op_type: "ReduceSum",
                attrs: &keepdims_one,
            },
            OnnxNode {
                inputs: &["sum_e", "sum_h0"],
                outputs: &["s01"],
                op_type: "Add",
                attrs: &[],
            },
            OnnxNode {
                inputs: &["s01", "sum_h1"],
                outputs: &["s012"],
                op_type: "Add",
                attrs: &[],
            },
            OnnxNode {
                inputs: &["s012", "sum_pc"],
                outputs: &["s0123"],
                op_type: "Add",
                attrs: &[],
            },
            OnnxNode {
                inputs: &["s0123", "sum_pl"],
                outputs: &["s_all"],
                op_type: "Add",
                attrs: &[],
            },
            OnnxNode {
                inputs: &["s_all", "eps"],
                outputs: &["feat_term"],
                op_type: "Mul",
                attrs: &[],
            },
            OnnxNode {
                inputs: &["mask_input", "has_mask_input"],
                outputs: &["refined"],
                op_type: "Mul",
                attrs: &[],
            },
            OnnxNode {
                inputs: &["refined", "feat_term"],
                outputs: &["signal"],
                op_type: "Add",
                attrs: &[],
            },
            OnnxNode {
                inputs: &["signal", "cand_bias"],
                outputs: &["masks"],
                op_type: "Add",
                attrs: &[],
            },
            OnnxNode {
                inputs: &["point_labels", "axis1"],
                outputs: &["lbl_axis1"],
                op_type: "ReduceSum",
                attrs: &keepdims_one,
            },
            OnnxNode {
                inputs: &["lbl_axis1", "zero"],
                outputs: &["iou_zero"],
                op_type: "Mul",
                attrs: &[],
            },
            OnnxNode {
                inputs: &["iou_zero", "iou_const"],
                outputs: &["iou_predictions"],
                op_type: "Add",
                attrs: &[],
            },
        ],
    )
}

#[test]
fn sam2_package_loads_and_runs_encode_and_decode_through_onnx_runtime() {
    let dir = ScratchDir::new("sam2-ort");
    let config = r#"{
        "id": "mask-object-sam21-fixture",
        "name": "mask sam2.1 fixture",
        "description": "synthetic split SAM 2.1 package",
        "task": "mask",
        "arch": "sam2",
        "backend": "onnx",
        "version": "1.0",
        "tiling": false
    }"#;
    std::fs::write(dir.0.join(CONFIG_FILE_NAME), config).expect("config");
    std::fs::write(dir.0.join("encoder.onnx"), synthetic_sam2_encoder_onnx())
        .expect("encoder.onnx");
    std::fs::write(dir.0.join("decoder.onnx"), synthetic_sam2_decoder_onnx())
        .expect("decoder.onnx");

    let segmenter = InteractiveSegmenter::load_package(&dir.0, Backend::Cpu).expect("load_package");
    assert_eq!(segmenter.input_size(), 1024);
    assert_eq!(segmenter.low_res_size(), 256);

    // Asymmetric 120x80 sRGB proxy.
    let (w, h) = (120, 80);
    let data: Vec<u8> = (0..w * h)
        .flat_map(|i| [(i % 255) as u8, ((i * 3) % 255) as u8, 128])
        .collect();
    let proxy =
        DisplayRgbImage::new(w, h, w * 3, DisplayColorSpace::SRGB, data).expect("srgb proxy");
    let embedding = segmenter.encode(&proxy, &|| false).expect("encode");
    assert_eq!((embedding.image_width(), embedding.image_height()), (w, h));
    assert_eq!(
        (embedding.scaled_width(), embedding.scaled_height()),
        (1024, 683)
    );

    // First foreground click without previous mask.
    let first = segmenter
        .decode(
            &embedding,
            &[PromptPoint::foreground(0.3, 0.4)],
            None,
            &|| false,
        )
        .expect("decode 1");
    assert_eq!(first.selected_candidate, 1);
    assert!((first.iou - 0.92).abs() < 1e-6);
    assert_eq!((first.mask.width(), first.mask.height()), (w, h));
    assert!(first.mask.data().iter().all(|&v| (0.0..=1.0).contains(&v)));
    let mean1 = first.mask.data().iter().sum::<f32>() / first.mask.data().len() as f32;
    assert!(
        mean1 > 0.75,
        "expected high probability for candidate 1, got {mean1}"
    );

    // Second pass refining with `first.low_res_mask` increases mask logits/probabilities.
    let second = segmenter
        .decode(
            &embedding,
            &[
                PromptPoint::foreground(0.3, 0.4),
                PromptPoint::background(0.8, 0.2),
            ],
            Some(&first.low_res_mask),
            &|| false,
        )
        .expect("decode 2");
    assert_eq!(second.selected_candidate, 1);
    let mean2 = second.mask.data().iter().sum::<f32>() / second.mask.data().len() as f32;
    assert!(
        mean2 > mean1 + 0.05,
        "expected refinement to raise probability ({mean1} -> {mean2})"
    );

    // Reject SegNext packages, non-mask packages, and SAM2 packages with wrong ONNX tensor names.
    let segnext_dir = ScratchDir::new("sam2-rejects-segnext");
    std::fs::write(
        segnext_dir.0.join(CONFIG_FILE_NAME),
        r#"{
            "id": "mask-object-segnext",
            "name": "segnext",
            "description": "segnext mask",
            "task": "mask",
            "arch": "segnext",
            "backend": "onnx",
            "version": "1.0"
        }"#,
    )
    .expect("segnext config");
    std::fs::write(segnext_dir.0.join("encoder.onnx"), b"stub").expect("enc");
    std::fs::write(segnext_dir.0.join("decoder.onnx"), b"stub").expect("dec");
    assert!(matches!(
        InteractiveSegmenter::load_package(&segnext_dir.0, Backend::Cpu),
        Err(NeuralError::UnsupportedModel { .. })
    ));

    let wrong_decoder_dir = ScratchDir::new("sam2-rejects-bad-decoder");
    std::fs::write(wrong_decoder_dir.0.join(CONFIG_FILE_NAME), config).expect("config");
    std::fs::write(
        wrong_decoder_dir.0.join("encoder.onnx"),
        synthetic_sam2_encoder_onnx(),
    )
    .expect("enc");
    std::fs::write(
        wrong_decoder_dir.0.join("decoder.onnx"),
        synthetic_multi_tensor_onnx(),
    )
    .expect("bad dec");
    assert!(matches!(
        InteractiveSegmenter::load_package(&wrong_decoder_dir.0, Backend::Cpu),
        Err(NeuralError::UnsupportedModel { .. })
    ));

    let upscale_dir = ScratchDir::new("sam2-rejects-upscale");
    std::fs::write(
        upscale_dir.0.join(CONFIG_FILE_NAME),
        r#"{
            "id": "upscale-not-mask",
            "name": "upscale",
            "description": "wrong task",
            "task": "upscale",
            "backend": "onnx",
            "version": "1.0",
            "tiling": true,
            "attributes": { "model_x2": { "input_sizes": [64] } }
        }"#,
    )
    .expect("upscale config");
    std::fs::write(upscale_dir.0.join("model_x2.onnx"), resize_onnx(64, 2)).expect("model");
    assert!(matches!(
        InteractiveSegmenter::load_package(&upscale_dir.0, Backend::Cpu),
        Err(NeuralError::UnsupportedModel { .. })
    ));
}
