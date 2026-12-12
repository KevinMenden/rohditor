//! 24 MP neural demosaic through ONNX Runtime, on the GPU (WebGPU) and the CPU,
//! and the denoise-strength step that runs on its result.
//!
//! The model is not in git: point `ROHDITOR_NEURAL_MODEL` at a `model.onnx`
//! with an absolute path (benches run in the crate directory), otherwise the
//! network benchmark is skipped.
//!
//!     ROHDITOR_NEURAL_MODEL=$PWD/ml/runs/shippable/export/model.onnx \
//!         cargo bench -p rohditor-neural

use criterion::{Criterion, criterion_group, criterion_main};
use rohditor_image::{
    BayerPattern, DisplayColorSpace, DisplayRgbImage, LinearRgbImage, LinearRgbSpace, MosaicImage,
};
use rohditor_neural::{
    Backend, BayerContract, BayerEdgePad, BayerOrientation, Grain, InteractiveSegmenter, ModelId,
    NeuralDemosaicer, NeuralError, OutputScale, PACKAGE_CONTRACT_VERSION, PromptPoint,
    SessionRunner, Tensor, TileRunner, TileTensor, UpscaleFactor, Upscaler, WhiteBalanceNorm,
};

const WIDTH: usize = 6000;
const HEIGHT: usize = 4000;

fn mosaic() -> MosaicImage<f32> {
    // Deterministic texture with some noise-like variation.
    let mut state = 0x1234_5678_u32;
    let data = (0..WIDTH * HEIGHT)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let (x, y) = (i % WIDTH, i / WIDTH);
            0.1 + 0.3 * ((x as f32 * 0.01).sin() * (y as f32 * 0.013).cos()).abs()
                + (state as f32 / u32::MAX as f32) * 0.02
        })
        .collect();
    MosaicImage::new(WIDTH, HEIGHT, WIDTH, BayerPattern::Rggb, data).expect("mosaic")
}

fn bench(c: &mut Criterion) {
    let Some(path) = std::env::var_os("ROHDITOR_NEURAL_MODEL") else {
        eprintln!("ROHDITOR_NEURAL_MODEL is not set; skipping the neural benchmark");
        return;
    };
    let mosaic = mosaic();
    let mut group = c.benchmark_group("neural");
    group.sample_size(10);
    for (name, backend) in [
        ("gpu_ort_24mp", Backend::Gpu),
        ("cpu_ort_24mp", Backend::Cpu),
    ] {
        // `Gpu` falls back to the CPU; the log says which one ran.
        let demosaicer = NeuralDemosaicer::load(path.as_ref(), backend).expect("load the model");
        group.bench_function(name, |b| {
            b.iter(|| {
                demosaicer
                    .reconstruct(&mosaic, [2.0, 1.0, 1.5], &|| false)
                    .expect("reconstruct")
            });
        });
    }
    group.finish();
}

/// Host overhead for `bayer_v1` at 24 MP (512x512 packed tiles, `match_gain`,
/// overlap ramp accumulation) using an in-process stub runner.
fn bench_bayer_v1_host(c: &mut Criterion) {
    struct FlatRunner;
    impl TileRunner for FlatRunner {
        fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
            let (w, h) = (2 * input.width(), 2 * input.height());
            TileTensor::new(3, h, w, vec![0.25_f32; 3 * w * h])
        }
    }

    let mosaic = MosaicImage::new(
        WIDTH,
        HEIGHT,
        WIDTH,
        BayerPattern::Grbg,
        mosaic().into_data(),
    )
    .expect("grbg mosaic");
    let demosaicer = NeuralDemosaicer::with_bayer_contract(
        Box::new(FlatRunner),
        ModelId {
            contract_version: PACKAGE_CONTRACT_VERSION,
            sha256: [0; 32],
        },
        BayerContract {
            tile_size: 512,
            orientation: BayerOrientation::ForceRggb,
            edge_pad: BayerEdgePad::MirrorCropped,
            wb_norm: WhiteBalanceNorm::None,
            output_scale: OutputScale::MatchGain,
        },
    );
    let mut group = c.benchmark_group("bayer_v1_host");
    group.sample_size(10);
    group.bench_function("pack_match_gain_blend_24mp", |b| {
        b.iter(|| {
            demosaicer
                .reconstruct(&mosaic, [2.0, 1.0, 1.5], &|| false)
                .expect("reconstruct")
        });
    });
    group.finish();
}

/// 24 MP `bayer_v1` inference through ONNX Runtime when `ROHDITOR_BAYER_PACKAGE`
/// points to an extracted `.dtmodel` directory (such as `rawdenoise-okeinla` or
/// `rawdenoise-nind`).
fn bench_bayer_v1_package(c: &mut Criterion) {
    let Some(path) = std::env::var_os("ROHDITOR_BAYER_PACKAGE") else {
        eprintln!("ROHDITOR_BAYER_PACKAGE is not set; skipping the bayer_v1 package benchmark");
        return;
    };
    let mosaic = mosaic();
    let mut group = c.benchmark_group("bayer_v1_package");
    group.sample_size(10);
    for (name, backend) in [
        ("gpu_ort_24mp", Backend::Gpu),
        ("cpu_ort_24mp", Backend::Cpu),
    ] {
        let demosaicer =
            NeuralDemosaicer::load_package(path.as_ref(), backend).expect("load bayer_v1 package");
        group.bench_function(name, |b| {
            b.iter(|| {
                demosaicer
                    .reconstruct(&mosaic, [2.0, 1.0, 1.5], &|| false)
                    .expect("reconstruct")
            });
        });
    }
    group.finish();
}

/// Measuring the grain once per neural pass, and adding it back on every
/// strength change, on a flat stand-in for the network's output.
fn bench_grain(c: &mut Criterion) {
    let mosaic = mosaic();
    let denoised = LinearRgbImage::new(
        WIDTH,
        HEIGHT,
        3 * WIDTH,
        LinearRgbSpace::CameraNative,
        vec![0.25; 3 * WIDTH * HEIGHT],
    )
    .expect("image");
    let grain = Grain::measure(&mosaic, &denoised).expect("grain");
    let mut group = c.benchmark_group("grain");
    group.sample_size(10);
    group.bench_function("measure_24mp", |b| {
        b.iter(|| Grain::measure(&mosaic, &denoised).expect("grain"));
    });
    group.bench_function("add_24mp", |b| {
        b.iter_batched_ref(
            || denoised.clone(),
            |image| grain.add_to(image, 0.5).expect("add"),
            criterion::BatchSize::LargeInput,
        );
    });
    group.finish();
}

/// Host overhead for AI upscaling (mirror tile packing + overlap-trimmed
/// stitching) on a 1920x1280 sRGB frame using an in-process stub runner.
fn bench_upscale_host(c: &mut Criterion) {
    struct FlatUpscaleRunner(usize);
    impl TileRunner for FlatUpscaleRunner {
        fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
            let (h, w) = (input.height() * self.0, input.width() * self.0);
            TileTensor::new(3, h, w, vec![0.25_f32; 3 * w * h])
        }
    }

    let (w, h) = (1920, 1280);
    let image = DisplayRgbImage::new(
        w,
        h,
        w * 3,
        DisplayColorSpace::SRGB,
        vec![0.4_f32; w * h * 3],
    )
    .expect("srgb image");
    let id = ModelId {
        contract_version: PACKAGE_CONTRACT_VERSION,
        sha256: [0; 32],
    };
    let x2 = Upscaler::new(Box::new(FlatUpscaleRunner(2)), id, UpscaleFactor::X2, 512)
        .expect("upscaler 2x");
    let x4 = Upscaler::new(Box::new(FlatUpscaleRunner(4)), id, UpscaleFactor::X4, 256)
        .expect("upscaler 4x");

    let mut group = c.benchmark_group("upscale_host");
    group.sample_size(10);
    group.bench_function("pack_stitch_2x_1920x1280", |b| {
        b.iter(|| x2.upscale(&image, &|| false).expect("upscale 2x"));
    });
    group.bench_function("pack_stitch_4x_1920x1280", |b| {
        b.iter(|| x4.upscale(&image, &|| false).expect("upscale 4x"));
    });
    group.finish();
}

/// Real upscale inference through ONNX Runtime when `ROHDITOR_UPSCALE_PACKAGE`
/// points to an extracted `.dtmodel` directory (such as `upscale-realplksr` or
/// `upscale-bsrgan`).
fn bench_upscale_package(c: &mut Criterion) {
    let Some(path) = std::env::var_os("ROHDITOR_UPSCALE_PACKAGE") else {
        eprintln!("ROHDITOR_UPSCALE_PACKAGE is not set; skipping the upscale package benchmark");
        return;
    };
    let (w, h) = (1920, 1280);
    let image = DisplayRgbImage::new(
        w,
        h,
        w * 3,
        DisplayColorSpace::SRGB,
        vec![0.4_f32; w * h * 3],
    )
    .expect("srgb image");
    let mut group = c.benchmark_group("upscale_package");
    group.sample_size(10);
    for (name, backend) in [("gpu_ort_2x", Backend::Gpu), ("cpu_ort_2x", Backend::Cpu)] {
        let upscaler = Upscaler::load_package(path.as_ref(), UpscaleFactor::X2, backend)
            .expect("load upscale package");
        group.bench_function(name, |b| {
            b.iter(|| upscaler.upscale(&image, &|| false).expect("upscale"));
        });
    }
    group.finish();
}

/// Host preprocessing + postprocessing overhead for SAM 2.1 interactive
/// segmentation on a 1024x683 sRGB Proxy using stub session runners.
fn bench_interactive_host(c: &mut Criterion) {
    struct StubEncoder;
    impl SessionRunner for StubEncoder {
        fn run(&self, _: &[(&str, &Tensor)]) -> Result<Vec<(String, Tensor)>, NeuralError> {
            Ok(vec![
                (
                    "high_res_feats_0".to_owned(),
                    Tensor::new(vec![1, 1, 8, 8], vec![0.1; 64])?,
                ),
                (
                    "high_res_feats_1".to_owned(),
                    Tensor::new(vec![1, 1, 4, 4], vec![0.2; 16])?,
                ),
                (
                    "image_embed".to_owned(),
                    Tensor::new(vec![1, 1, 4, 4], vec![0.3; 16])?,
                ),
            ])
        }
    }

    struct StubDecoder;
    impl SessionRunner for StubDecoder {
        fn run(&self, _: &[(&str, &Tensor)]) -> Result<Vec<(String, Tensor)>, NeuralError> {
            Ok(vec![
                (
                    "masks".to_owned(),
                    Tensor::new(vec![1, 3, 256, 256], vec![1.0; 3 * 256 * 256])?,
                ),
                (
                    "iou_predictions".to_owned(),
                    Tensor::new(vec![1, 3], vec![0.2, 0.9, 0.5])?,
                ),
            ])
        }
    }

    let (w, h) = (1024, 683);
    let proxy = DisplayRgbImage::new(
        w,
        h,
        w * 3,
        DisplayColorSpace::SRGB,
        vec![128_u8; w * h * 3],
    )
    .expect("srgb proxy");
    let id = ModelId {
        contract_version: PACKAGE_CONTRACT_VERSION,
        sha256: [0; 32],
    };
    let segmenter = InteractiveSegmenter::new(Box::new(StubEncoder), Box::new(StubDecoder), id);
    let embedding = segmenter.encode(&proxy, &|| false).expect("encode");
    let prompt = [PromptPoint::foreground(0.5, 0.5)];

    let mut group = c.benchmark_group("interactive_host");
    group.sample_size(20);
    group.bench_function("encode_1024x683", |b| {
        b.iter(|| segmenter.encode(&proxy, &|| false).expect("encode"));
    });
    group.bench_function("decode_1024x683", |b| {
        b.iter(|| {
            segmenter
                .decode(&embedding, &prompt, None, &|| false)
                .expect("decode")
        });
    });
    group.finish();
}

/// Real SAM 2.1 encode/decode inference through ONNX Runtime when
/// `ROHDITOR_SAM2_PACKAGE` points to an extracted `.dtmodel` directory.
fn bench_interactive_package(c: &mut Criterion) {
    let Some(path) = std::env::var_os("ROHDITOR_SAM2_PACKAGE") else {
        eprintln!(
            "ROHDITOR_SAM2_PACKAGE is not set; skipping the SAM2 interactive package benchmark"
        );
        return;
    };
    let (w, h) = (1024, 683);
    let proxy = DisplayRgbImage::new(
        w,
        h,
        w * 3,
        DisplayColorSpace::SRGB,
        vec![128_u8; w * h * 3],
    )
    .expect("srgb proxy");
    let prompt = [PromptPoint::foreground(0.5, 0.5)];
    let mut group = c.benchmark_group("interactive_package");
    group.sample_size(10);
    for (name, backend) in [("gpu_ort", Backend::Gpu), ("cpu_ort", Backend::Cpu)] {
        let segmenter =
            InteractiveSegmenter::load_package(path.as_ref(), backend).expect("load sam2 package");
        let embedding = segmenter.encode(&proxy, &|| false).expect("encode");
        group.bench_function(format!("{name}_encode"), |b| {
            b.iter(|| segmenter.encode(&proxy, &|| false).expect("encode"));
        });
        group.bench_function(format!("{name}_decode"), |b| {
            b.iter(|| {
                segmenter
                    .decode(&embedding, &prompt, None, &|| false)
                    .expect("decode")
            });
        });
    }
    group.finish();
}

criterion_group!(
    benches,
    bench,
    bench_bayer_v1_host,
    bench_bayer_v1_package,
    bench_grain,
    bench_upscale_host,
    bench_upscale_package,
    bench_interactive_host,
    bench_interactive_package
);
criterion_main!(benches);
