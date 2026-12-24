use std::hint::black_box;
use std::sync::Arc;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use rayon::prelude::*;
use rohditor_core::{
    CancellationToken, CpuPipeline, CpuPreviewWorkspace, DisplayOutput, HeadroomMap, LutSet,
    OutputGeometry, OutputPolicy, PluginSet, PluginStageCache, PreviewOptions, RawCropPolicy,
    apply_adjustments, apply_adjustments_extended, normalize_raw_preview, render_display,
    render_display_srgb8, render_extended_linear_with_geometry, render_mask_proxy,
};
use rohditor_edit::{
    AiMaskKind, BrushMask, BrushStroke, ColorRange, ColorSample, EditRecipe, LinearGradient,
    LocalSettings, LuminanceRange, LutLook, MaskComponent, MaskLayer, MaskMode, MaskPoint,
    MaskShape, PluginEdit, PluginParamValue, PresenceAdjustments, RenderingProfileSelection,
    ToneCurve,
};
use rohditor_image::{LinearRgbImage, LinearRgbSpace, Orientation, RgbPrimaries};
use rohditor_lut::CubeLut;
use rohditor_neural::MaskMap;
use rohditor_plugin::PluginHost;

mod common;

use common::must;

const SENSOR_WIDTH: usize = 6_048;
const SENSOR_HEIGHT: usize = 4_024;
const PREVIEW_WIDTH: usize = 2_560;
const PREVIEW_HEIGHT: usize = 1_703;

fn benchmark_normalization(criterion: &mut Criterion) {
    let frame = common::raw_frame(SENSOR_WIDTH, SENSOR_HEIGHT);
    let mut group = criterion.benchmark_group("normalization");
    group.throughput(Throughput::Elements(
        (PREVIEW_WIDTH * PREVIEW_HEIGHT) as u64,
    ));
    group.bench_function("6048x4024_to_2560_long_edge", |bencher| {
        bencher.iter(|| {
            must(normalize_raw_preview(
                black_box(&frame),
                RawCropPolicy::Recommended,
                PREVIEW_WIDTH,
            ))
        });
    });
    group.finish();
}

fn benchmark_adjustments(criterion: &mut Criterion) {
    let image = representative_linear_image();
    let mut group = criterion.benchmark_group("adjustments");
    group.throughput(Throughput::Elements(
        (PREVIEW_WIDTH * PREVIEW_HEIGHT) as u64,
    ));
    let recipes = [
        ("standard_2560x1703", EditRecipe::default()),
        ("neutral_2560x1703", neutral_recipe()),
        ("fused_global_2560x1703", {
            let mut recipe = neutral_recipe();
            recipe.light.exposure_ev = 0.7;
            recipe.light.contrast = 0.25;
            recipe.color.saturation = 1.2;
            recipe
        }),
        ("tonal_curve_2560x1703", {
            let mut recipe = neutral_recipe();
            recipe.light.highlights = -0.4;
            recipe.light.shadows = 0.35;
            recipe.light.tone_curve = ToneCurve::through(&[[0.25, 0.3], [0.6, 0.62], [0.9, 0.86]]);
            recipe
        }),
        ("channel_curves_2560x1703", {
            let mut recipe = neutral_recipe();
            recipe.light.channel_curves.red = ToneCurve::through(&[[0.3, 0.35], [0.8, 0.82]]);
            recipe.light.channel_curves.blue = ToneCurve::through(&[[0.4, 0.34]]);
            recipe
        }),
        ("hsl_2560x1703", {
            let mut recipe = neutral_recipe();
            recipe.color.hsl.channels[0].hue = 0.2;
            recipe.color.hsl.channels[3].saturation = -0.3;
            recipe.color.hsl.channels[5].luminance = 0.2;
            recipe
        }),
        ("black_and_white_2560x1703", {
            let mut recipe = neutral_recipe();
            recipe.color.black_and_white.enabled = true;
            recipe.color.black_and_white.mixer[1] = 0.3;
            recipe.color.black_and_white.mixer[5] = -0.6;
            recipe
        }),
        ("grading_2560x1703", {
            let mut recipe = neutral_recipe();
            recipe.color.grading.shadows = [0.4, -0.1, 0.2];
            recipe.color.grading.midtones = [-0.2, 0.25, 0.1];
            recipe.color.grading.highlights = [0.1, 0.2, -0.3];
            recipe
        }),
    ];
    for (name, recipe) in recipes {
        group.bench_function(name, |bencher| {
            bencher.iter_batched(
                || image.clone(),
                |mut working| {
                    must(apply_adjustments(&mut working, black_box(&recipe)));
                    black_box(working)
                },
                BatchSize::LargeInput,
            );
        });
    }
    group.finish();
}

/// Mask layers through the whole adjustment stage at fit-preview size and 24 MP. Every layer
/// carries both scene-referred (exposure, temperature) and display-referred (tone, saturation)
/// terms, the most expensive case.
fn benchmark_local_adjustments(criterion: &mut Criterion) {
    const MEGAPIXEL_24: (usize, usize) = (6_000, 4_000);
    let frames = [
        ("2560x1703", PREVIEW_WIDTH, PREVIEW_HEIGHT),
        ("24MP", MEGAPIXEL_24.0, MEGAPIXEL_24.1),
    ];
    for (size, width, height) in frames {
        let image = flat_linear_image(width, height);
        let mut group = criterion.benchmark_group(format!("local_adjustments_{size}"));
        group.throughput(Throughput::Elements((width * height) as u64));
        if width > PREVIEW_WIDTH {
            group.sample_size(10);
        }
        let mut cases: Vec<(String, EditRecipe)> = [0, 1, 4, 16]
            .into_iter()
            .map(|count| (format!("{count}_gradients"), gradient_layers(count)))
            .collect();
        cases.push(("1_brush".to_owned(), brush_layer()));
        // A range measures the reference (global exposure and base rendering) of every pixel.
        cases.push((
            "1_gradient_x_luminance".to_owned(),
            gradient_with_range(MaskShape::Luminance(LuminanceRange {
                low: 0.2,
                high: 0.8,
                feather_low: 0.1,
                feather_high: 0.1,
            })),
        ));
        cases.push((
            "1_gradient_x_color_3".to_owned(),
            gradient_with_range(MaskShape::Color(ColorRange {
                samples: (0..3)
                    .map(|i| ColorSample {
                        lightness: 0.4 + 0.15 * i as f32,
                        a: 0.05 * i as f32,
                        b: 0.05,
                    })
                    .collect(),
                tolerance: 0.4,
            })),
        ));
        // Local texture, clarity and dehaze: the presence filters run once for the whole frame,
        // and each layer only adds its share to the per-pixel amounts. The global case is the
        // cost of the filters alone.
        let mut global_presence = neutral_recipe();
        global_presence.presence = presence_settings().presence;
        cases.push(("global_presence".to_owned(), global_presence));
        for count in [1, 3] {
            let mut recipe = gradient_layers(count);
            for layer in &mut recipe.local.layers {
                layer.settings = presence_settings();
            }
            cases.push((format!("{count}_gradients_presence"), recipe));
        }
        for (name, recipe) in cases {
            group.bench_function(name, |bencher| {
                bencher.iter_batched(
                    || image.clone(),
                    |mut working| {
                        must(apply_adjustments(&mut working, black_box(&recipe)));
                        black_box(working)
                    },
                    BatchSize::LargeInput,
                );
            });
        }
        group.finish();
    }
}

/// A LUT runs only in the render paths of the pipeline, so both cases include the output
/// conversion; their difference is the cost of the LUT.
fn benchmark_lut(criterion: &mut Criterion) {
    let frame = common::raw_frame(PREVIEW_WIDTH, PREVIEW_HEIGHT);
    let size = 33;
    let mut cube = format!("LUT_3D_SIZE {size}\n");
    for index in 0..size * size * size {
        let [r, g, b] = [index % size, index / size % size, index / (size * size)]
            .map(|step| step as f32 / (size - 1) as f32);
        cube.push_str(&format!("{} {} {}\n", r.sqrt(), g * 0.9, b * b));
    }
    let content_hash = "0".repeat(64);
    let luts = LutSet::default().with_lut(
        content_hash.clone(),
        Arc::new(must(CubeLut::parse(cube.as_bytes()))),
    );
    let pipeline = CpuPipeline::default().with_luts(luts);
    let token = CancellationToken::new();
    let without = neutral_recipe();
    let mut with = without.clone();
    with.lut = Some(LutLook {
        name: "Bench".to_owned(),
        content_hash,
        amount: 0.8,
    });
    let options = PreviewOptions::default();
    let base = must(pipeline.prepare_preview_base(&frame, &without, options, &token));
    let mut workspace = CpuPreviewWorkspace::default();
    let mut group = criterion.benchmark_group("lut");
    group.throughput(Throughput::Elements(
        (PREVIEW_WIDTH * PREVIEW_HEIGHT) as u64,
    ));
    for (name, recipe) in [
        ("without_2560x1703", without),
        ("33_points_2560x1703", with),
    ] {
        group.bench_function(name, |bencher| {
            bencher.iter(|| {
                must(pipeline.render_preview_from_base(
                    &base,
                    black_box(&recipe),
                    options.render.output_policy,
                    &mut workspace,
                    &token,
                ))
            });
        });
    }
    group.finish();
}

/// Moving the slider of the last of three plugins, with and without the frames a preview keeps
/// ([`PluginStageCache`]), under a recipe with masks and color work before the plugins.
fn benchmark_plugin_slider(criterion: &mut Criterion) {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../plugin/tests/fixtures/test-plugin"
    );
    let plugin = must(must(PluginHost::new(None)).load(fixture.as_ref()));
    let plugins = PluginSet::default().with_plugin(Arc::new(plugin));
    let frame = common::raw_frame(PREVIEW_WIDTH, PREVIEW_HEIGHT);
    let token = CancellationToken::new();
    let options = PreviewOptions::default();
    let mut recipe = gradient_layers(3);
    recipe.plugins = (0..3)
        .map(|index| PluginEdit {
            instance_id: index.to_string(),
            plugin_id: "test.fixture".to_owned(),
            contribution: "gain".to_owned(),
            plugin_version: "0.1.0".to_owned(),
            enabled: true,
            params: [("gain".to_owned(), PluginParamValue::Number(1.0))].into(),
        })
        .collect();
    let mut group = criterion.benchmark_group("plugin_slider");
    group.throughput(Throughput::Elements(
        (PREVIEW_WIDTH * PREVIEW_HEIGHT) as u64,
    ));
    for (speed, plugins) in [
        ("exact", plugins.clone()),
        ("dragging", plugins.for_dragging()),
    ] {
        let pipeline = CpuPipeline::default().with_plugins(plugins);
        let base = must(pipeline.prepare_preview_base(&frame, &recipe, options, &token));
        // From the base each time, as after a change before the plugins, which fills the cache
        // again, and from the kept frames.
        for name in ["from_base", "filling_the_cache", "from_kept_frames"] {
            let mut workspace = CpuPreviewWorkspace::default();
            let mut cache = PluginStageCache::default();
            let mut gain = 1.0;
            group.bench_function(format!("{speed}_{name}_2560x1703"), |bencher| {
                bencher.iter(|| {
                    gain = if gain > 1.5 { 1.0 } else { gain + 0.01 };
                    let params = &mut recipe.plugins[2].params;
                    params.insert("gain".to_owned(), PluginParamValue::Number(gain));
                    let policy = options.render.output_policy;
                    if name == "from_base" {
                        return must(pipeline.render_preview_from_base(
                            &base,
                            black_box(&recipe),
                            policy,
                            &mut workspace,
                            &token,
                        ));
                    }
                    if name == "filling_the_cache" {
                        cache = PluginStageCache::default();
                    }
                    must(pipeline.render_preview_with_plugin_cache(
                        &base,
                        black_box(&recipe),
                        policy,
                        &mut workspace,
                        &mut cache,
                        &token,
                    ))
                });
            });
        }
    }
    group.finish();
}

fn local_settings() -> LocalSettings {
    LocalSettings {
        exposure_ev: 0.4,
        temperature: 0.2,
        contrast: 0.3,
        shadows: 0.25,
        saturation: 0.2,
        ..LocalSettings::default()
    }
}

/// Texture, clarity and dehaze together, the most expensive presence case.
fn presence_settings() -> LocalSettings {
    LocalSettings {
        presence: PresenceAdjustments {
            texture: 0.3,
            clarity: 0.4,
            dehaze: 0.3,
        },
        ..LocalSettings::default()
    }
}

fn layer(id: u32, shape: MaskShape) -> MaskLayer {
    MaskLayer {
        refine: Default::default(),
        id,
        name: String::new(),
        enabled: true,
        opacity: 0.9,
        components: vec![MaskComponent {
            mode: MaskMode::Add,
            invert: false,
            shape,
        }],
        settings: local_settings(),
    }
}

fn point(x: f32, y: f32) -> MaskPoint {
    MaskPoint { x, y }
}

/// `count` overlapping linear gradients at different angles, so most pixels see several layers.
fn gradient_layers(count: u32) -> EditRecipe {
    let mut recipe = neutral_recipe();
    for id in 0..count {
        let t = id as f32 / count.max(1) as f32;
        recipe.local.layers.push(layer(
            id,
            MaskShape::Linear(LinearGradient {
                start: point(0.1 + 0.3 * t, 0.2),
                end: point(0.6 + 0.3 * t, 0.9 - 0.4 * t),
            }),
        ));
    }
    recipe
}

/// One gradient layer refined (intersected) by a range component, the typical use of a range.
fn gradient_with_range(range: MaskShape) -> EditRecipe {
    let mut recipe = gradient_layers(1);
    recipe.local.layers[0].components.push(MaskComponent {
        mode: MaskMode::Intersect,
        invert: false,
        shape: range,
    });
    recipe
}

/// 50 wavy strokes of 200 points, as in the mask crate's benchmark.
fn brush_layer() -> EditRecipe {
    let strokes = (0..50)
        .map(|s| {
            let phase = s as f32 * 0.7;
            let (x0, y0) = (
                0.1 + 0.8 * ((s * 37) % 50) as f32 / 50.0,
                0.1 + 0.8 * ((s * 11) % 50) as f32 / 50.0,
            );
            BrushStroke {
                points: (0..200)
                    .map(|i| {
                        let t = i as f32 / 199.0;
                        point(
                            x0 + 0.25 * (t - 0.5) * phase.cos(),
                            y0 + 0.25 * (t - 0.5) * phase.sin() + 0.03 * (t * 12.0 + phase).sin(),
                        )
                    })
                    .collect(),
                radius: 0.02,
                feather: 0.5,
                flow: 0.6,
                erase: false,
            }
        })
        .collect();
    let mut recipe = neutral_recipe();
    recipe
        .local
        .layers
        .push(layer(0, MaskShape::Brush(BrushMask { strokes })));
    recipe
}

fn neutral_recipe() -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
    recipe
}

fn benchmark_output_conversion(criterion: &mut Criterion) {
    let image = representative_linear_image();
    let mut group = criterion.benchmark_group("output_conversion");
    group.throughput(Throughput::Elements(
        (PREVIEW_WIDTH * PREVIEW_HEIGHT) as u64,
    ));
    group.bench_function("rec2020_to_srgb8_2560x1703", |bencher| {
        bencher.iter(|| {
            must(render_display_srgb8(
                black_box(&image),
                Orientation::Normal,
                OutputPolicy::ClipToSrgb,
            ))
        });
    });
    group.finish();
}

/// The SDR and extended-range (HDR) renditions side by side at 24 MP: the adjustment stage with
/// every per-pixel stage active, and the output conversion of each rendition.
fn benchmark_hdr_rendition(criterion: &mut Criterion) {
    const MEGAPIXEL_24: (usize, usize) = (6_000, 4_000);
    const HEADROOM: f32 = 8.0;
    let (width, height) = MEGAPIXEL_24;
    let image = scene_ramp_image(width, height);
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 0.5;
    recipe.light.contrast = 0.2;
    recipe.light.whites = -0.4;
    recipe.light.tone_curve = ToneCurve::through(&[[0.8, 0.83]]);
    recipe.color.saturation = 1.15;
    recipe.color.grading.highlights = [0.1, 0.0, -0.1];

    let mut group = criterion.benchmark_group("hdr_rendition");
    group.sample_size(10);
    group.throughput(Throughput::Elements((width * height) as u64));
    group.bench_function("adjustments_sdr_6000x4000", |bencher| {
        bencher.iter_batched(
            || image.clone(),
            |mut working| {
                must(apply_adjustments(&mut working, black_box(&recipe)));
                black_box(working)
            },
            BatchSize::LargeInput,
        );
    });
    group.bench_function("adjustments_extended_6000x4000", |bencher| {
        bencher.iter_batched(
            || image.clone(),
            |mut working| {
                must(apply_adjustments_extended(
                    &mut working,
                    black_box(&recipe),
                    HEADROOM,
                ));
                black_box(working)
            },
            BatchSize::LargeInput,
        );
    });
    let mut adjusted = image.clone();
    must(apply_adjustments_extended(&mut adjusted, &recipe, HEADROOM));
    let geometry = must(OutputGeometry::new(
        width,
        height,
        Orientation::Normal,
        None,
    ));
    group.bench_function("output_srgb8_6000x4000", |bencher| {
        bencher.iter(|| {
            must(render_display::<u8>(
                black_box(&adjusted),
                &DisplayOutput::srgb(geometry, OutputPolicy::ChromaCompressToSrgb),
                &CancellationToken::new(),
            ))
            .0
        });
    });
    group.bench_function("output_extended_p3_6000x4000", |bencher| {
        bencher.iter(|| {
            must(render_extended_linear_with_geometry(
                black_box(&adjusted),
                geometry,
                RgbPrimaries::DisplayP3,
                HEADROOM,
                OutputPolicy::ChromaCompressToSrgb,
                &CancellationToken::new(),
            ))
        });
    });

    let mut preview_adjusted = scene_ramp_image(PREVIEW_WIDTH, PREVIEW_HEIGHT);
    must(apply_adjustments_extended(
        &mut preview_adjusted,
        &recipe,
        HEADROOM,
    ));
    let preview_geometry = must(OutputGeometry::new(
        PREVIEW_WIDTH,
        PREVIEW_HEIGHT,
        Orientation::Normal,
        None,
    ));
    let (preview_extended, _) = must(render_extended_linear_with_geometry(
        &preview_adjusted,
        preview_geometry,
        RgbPrimaries::Srgb,
        HEADROOM,
        OutputPolicy::ChromaCompressToSrgb,
        &CancellationToken::new(),
    ));
    group.throughput(Throughput::Elements(
        (PREVIEW_WIDTH * PREVIEW_HEIGHT) as u64,
    ));
    group.bench_function("headroom_map_2560x1703", |bencher| {
        bencher.iter(|| HeadroomMap::from_extended_linear(black_box(&preview_extended)));
    });
    group.finish();
}

/// Slightly colored horizontal ramp from 8 stops below to 6 stops above middle gray, so a
/// large share of the pixels takes the HDR shoulder.
fn scene_ramp_image(width: usize, height: usize) -> LinearRgbImage<f32> {
    let row_stride = width * 3;
    let mut data = vec![0.0; row_stride * height];
    for row in data.chunks_exact_mut(row_stride) {
        for (x, pixel) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let level = 0.18 * (14.0 * x as f32 / width as f32 - 8.0).exp2();
            pixel.copy_from_slice(&[level * 1.1, level, level * 0.85]);
        }
    }
    must(LinearRgbImage::new(
        width,
        height,
        row_stride,
        LinearRgbSpace::Rec2020D65,
        data,
    ))
}

fn representative_linear_image() -> LinearRgbImage<f32> {
    flat_linear_image(PREVIEW_WIDTH, PREVIEW_HEIGHT)
}

fn flat_linear_image(width: usize, height: usize) -> LinearRgbImage<f32> {
    let row_stride = width * 3;
    let data = vec![0.18; row_stride * height];
    must(LinearRgbImage::new(
        width,
        height,
        row_stride,
        LinearRgbSpace::Rec2020D65,
        data,
    ))
}

/// The proxy an AI mask is segmented from, and the way its answer comes back.
fn benchmark_mask_proxy(criterion: &mut Criterion) {
    const PROXY_EDGE: usize = 1_024;
    let base = representative_linear_image();
    let mut group = criterion.benchmark_group("mask_proxy");
    group.throughput(Throughput::Elements(
        (PREVIEW_WIDTH * PREVIEW_HEIGHT) as u64,
    ));
    group.bench_function("render_2560x1703_to_1024", |bencher| {
        bencher.iter(|| {
            must(render_mask_proxy(
                black_box(&base),
                Orientation::Rotate90,
                PROXY_EDGE,
                &CancellationToken::new(),
            ))
        });
    });
    // The answer for that proxy (rotated, so 683x1024): the scatter back to the developed frame.
    let proxy = must(render_mask_proxy(
        &base,
        Orientation::Rotate90,
        PROXY_EDGE,
        &CancellationToken::new(),
    ));
    let (width, height) = (proxy.image.width(), proxy.image.height());
    let map = must(MaskMap::new(width, height, vec![0.5; width * height]));
    group.throughput(Throughput::Elements((width * height) as u64));
    group.bench_function("raster_mask_683x1024", |bencher| {
        bencher.iter(|| must(black_box(&proxy).raster_mask(black_box(&map), AiMaskKind::Subject)));
    });
    group.finish();
}

/// The geometry seam at 48 MP: the output step's gather through the homography, for the
/// integer maps of orientation and crop, and the Catmull-Rom cost a fractional map
/// (straighten, perspective) will pay per output pixel.
fn benchmark_output_geometry(criterion: &mut Criterion) {
    const WIDTH: usize = 8_000;
    const HEIGHT: usize = 6_000;
    let image = flat_linear_image(WIDTH, HEIGHT);
    let mut group = criterion.benchmark_group("output_geometry");
    group.sample_size(10);
    group.throughput(Throughput::Elements((WIDTH * HEIGHT) as u64));
    for (name, orientation, crop) in [
        ("srgb8_8000x6000", Orientation::Normal, None),
        (
            "srgb8_rotate90_cropped_8000x6000",
            Orientation::Rotate90,
            Some(rohditor_edit::NormalizedCropRect {
                left: 0.05,
                top: 0.05,
                right: 0.95,
                bottom: 0.95,
            }),
        ),
    ] {
        let geometry = must(OutputGeometry::new(WIDTH, HEIGHT, orientation, crop));
        group.bench_function(name, |bencher| {
            bencher.iter(|| {
                must(render_display::<u8>(
                    black_box(&image),
                    &DisplayOutput::srgb(geometry, OutputPolicy::ClipToSrgb),
                    &CancellationToken::new(),
                ))
                .0
            });
        });
    }
    group.bench_function("catmull_rom_samples_8000x6000", |bencher| {
        bencher.iter(|| {
            (0..HEIGHT)
                .into_par_iter()
                .map(|y| {
                    let mut sum = 0.0_f32;
                    for x in 0..WIDTH {
                        // A slight shear, so every point falls between pixel centres.
                        let point = (x as f64 + 0.25, y as f64 + 0.001 * x as f64 + 0.25);
                        sum += rohditor_image::resample::sample_rgb(
                            image.data(),
                            image.row_stride(),
                            WIDTH,
                            HEIGHT,
                            point,
                        )[1];
                    }
                    sum
                })
                .sum::<f32>()
        });
    });
    group.finish();
}

criterion_group!(
    benches,
    benchmark_normalization,
    benchmark_adjustments,
    benchmark_lut,
    benchmark_plugin_slider,
    benchmark_local_adjustments,
    benchmark_output_conversion,
    benchmark_hdr_rendition,
    benchmark_mask_proxy,
    benchmark_output_geometry
);
criterion_main!(benches);
