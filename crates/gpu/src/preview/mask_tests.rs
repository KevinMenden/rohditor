//! CPU/GPU mask parity on the fit preview, and what masks cost per slider move.
use std::time::Instant;

use crate::GpuPreviewError;
use crate::masks::test_recipes::{
    self, brush, component, layer, linear, luminance, mask_recipes, with_unique_ids,
};
use crate::preview::frame::GpuPreviewFrame;
use crate::preview::processor::GpuPreviewProcessor;
use crate::preview::test_support::{
    gpu_test_guard, gpu_test_processor, gpu_test_processor_with_hardware_requirement,
    neutral_recipe, synthetic_frame,
};
use crate::preview::upload::pack_rgba32f;
use crate::preview::upload::{GpuPreviewSource, GpuPreviewUpload};
use crate::test_support::Comparison;
use crate::test_support::tolerances::{DISPLAY, MASK_WORKING_LINEAR};
use rohditor_core::{CancellationToken, OutputGeometry, OutputPolicy};
use rohditor_core::{CpuPipeline, PreviewOptions, apply_adjustments, sample_color_range};
use rohditor_edit::EditRecipe;
use rohditor_edit::{
    ColorSample, LocalSettings, MAX_MASK_COMPONENTS, MAX_MASK_LAYERS, MaskLayer, MaskMode,
    NormalizedCropRect,
};
use rohditor_image::LinearRgbImage;
use rohditor_image::{LinearRgbSpace, Orientation};

const WIDTH: usize = 211;
const HEIGHT: usize = 137;

/// Hue runs across the frame and brightness down it, into over-range values at the bottom, so
/// range masks select a shape that is neither symmetric nor aligned with the gradients.
fn fixture(width: usize, height: usize) -> Vec<f32> {
    let mut pixels = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        let level = 1.6 * ((y as f32 + 0.5) / height as f32).powi(2);
        for x in 0..width {
            let hue = 6.0 * (x as f32 + 0.5) / width as f32;
            for phase in [0.0, 4.0, 2.0] {
                let wave = ((hue + phase) % 6.0 - 3.0).abs() - 1.0;
                pixels.push(level * (0.15 + 0.85 * wave.clamp(0.0, 1.0)));
            }
        }
    }
    pixels
}

pub(crate) fn upload_fixture(
    processor: &GpuPreviewProcessor,
    width: usize,
    height: usize,
) -> GpuPreviewSource {
    let base = CpuPipeline::default()
        .prepare_preview_base(
            &synthetic_frame(Orientation::Normal),
            &neutral_recipe(),
            PreviewOptions::default(),
            &rohditor_core::CancellationToken::new(),
        )
        .expect("fixture base");
    let mut upload = GpuPreviewUpload::from_demosaiced_base(&base).expect("fixture upload");
    upload.width = width as u32;
    upload.height = height as u32;
    upload.texels = pack_rgba32f(
        &fixture(width, height),
        width,
        height,
        width * 3,
        &CancellationToken::new(),
    )
    .expect("fixture packs");
    processor.upload_prepared(upload).expect("fixture uploads")
}

pub(crate) fn fixture_image(width: usize, height: usize) -> LinearRgbImage<f32> {
    LinearRgbImage::new(
        width,
        height,
        width * 3,
        LinearRgbSpace::Rec2020D65,
        fixture(width, height),
    )
    .expect("fixture image")
}

fn fixture_sample(recipe: &EditRecipe) -> ColorSample {
    sample_color_range(
        &fixture_image(WIDTH, HEIGHT),
        Orientation::Normal,
        recipe,
        (0.4, 0.55),
    )
    .expect("the fixture has color there")
}

fn global_edits() -> EditRecipe {
    let mut recipe = neutral_recipe();
    recipe.light.exposure_ev = -0.3;
    recipe.light.contrast = 0.2;
    recipe.light.tone_curve = rohditor_edit::ToneCurve::through(&[[0.65, 0.72]]);
    recipe.color.saturation = 1.2;
    recipe.color.grading.shadows = [0.1, 0.0, -0.1];
    recipe
}

const CROPS: [Option<NormalizedCropRect>; 3] = [
    None,
    Some(NormalizedCropRect {
        left: 0.1,
        top: 0.2,
        right: 0.75,
        bottom: 0.9,
    }),
    Some(NormalizedCropRect {
        left: 0.55,
        top: 0.0,
        right: 1.0,
        bottom: 0.4,
    }),
];

/// sRGB code differences between a GPU frame and the CPU image, which is compared through the
/// same orientation and crop so a mask must stay attached to the content.
fn display_difference(
    processor: &GpuPreviewProcessor,
    frame: &GpuPreviewFrame,
    cpu: &LinearRgbImage<f32>,
    recipe: &EditRecipe,
) -> Comparison {
    let orientation = recipe
        .geometry
        .orientation_override
        .unwrap_or(Orientation::Normal);
    let geometry =
        OutputGeometry::new(cpu.width(), cpu.height(), orientation, recipe.geometry.crop)
            .expect("fixture geometry");
    let display =
        rohditor_core::render_display_srgb8(cpu, Orientation::Normal, OutputPolicy::ClipToSrgb)
            .expect("CPU display");
    let gpu = processor.readback_display(frame).expect("GPU readback");
    let (width, height) = geometry.output_dimensions();
    assert_eq!((gpu.width as usize, gpu.height as usize), (width, height));
    // The CPU reference in output coordinates.
    let expected: Vec<u8> = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let (sx, sy) = geometry.developed_pixel(x, y);
            let start = (sy * cpu.width() + sx) * 3;
            display.data()[start..start + 3].to_vec()
        })
        .collect();
    Comparison::display(&gpu, &expected)
}

#[test]
#[ignore = "requires a GPU adapter; mask parity on the fit preview"]
fn fit_preview_masks_match_cpu_with_orientation_and_crop() {
    let _guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let source = upload_fixture(&processor, WIDTH, HEIGHT);
    for (base_name, base) in [("neutral", neutral_recipe()), ("edited", global_edits())] {
        let mut unmasked = fixture_image(WIDTH, HEIGHT);
        apply_adjustments(&mut unmasked, &base).expect("CPU reference");
        for (name, mut recipe) in mask_recipes(&base, fixture_sample(&base)) {
            let mut cpu = fixture_image(WIDTH, HEIGHT);
            apply_adjustments(&mut cpu, &recipe).expect("CPU reference");
            // A mask that selects nothing would pass parity without testing anything.
            let changed = cpu
                .data()
                .as_chunks::<3>()
                .0
                .iter()
                .zip(unmasked.data().as_chunks::<3>().0)
                .filter(|(a, b)| a != b)
                .count();
            let total = WIDTH * HEIGHT;
            assert!(
                changed > total / 50,
                "{base_name} {name} changes only {changed} of {total} pixels"
            );
            let mut worst = (0.0_f64, 0.0_f64);
            for orientation in [
                Orientation::Normal,
                Orientation::Rotate90,
                Orientation::Rotate180,
                Orientation::Transverse,
                Orientation::HorizontalFlip,
            ] {
                recipe.geometry.orientation_override = Some(orientation);
                for crop in CROPS {
                    recipe.geometry.crop = crop;
                    let frame = processor
                        .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
                        .expect("GPU render");
                    let comparison = display_difference(&processor, &frame, &cpu, &recipe);
                    worst = (
                        worst.0.max(comparison.max()),
                        worst.1.max(comparison.mean()),
                    );
                    comparison.assert_within(
                        format!("{base_name} {name} {orientation:?} {crop:?}"),
                        &DISPLAY,
                    );
                }
            }
            eprintln!(
                "fit {base_name} {name}: max {} codes, worst-crop mean {:.4}, {changed}/{total} pixels masked",
                worst.0, worst.1
            );
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter; compares linear output before 8-bit encoding"]
fn fit_preview_masks_match_cpu_in_linear_light() {
    let _guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let source = upload_fixture(&processor, WIDTH, HEIGHT);
    let base = global_edits();
    for (name, recipe) in mask_recipes(&base, fixture_sample(&base)) {
        let mut cpu = fixture_image(WIDTH, HEIGHT);
        apply_adjustments(&mut cpu, &recipe).expect("CPU reference");
        let frame = processor
            .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
            .expect("GPU render");
        let linear = crate::preview::test_support::read_working(&processor, &frame);
        let comparison =
            Comparison::new(&linear, cpu.data(), MASK_WORKING_LINEAR.measure).located(WIDTH, 3);
        eprintln!("{}", comparison.report(format_args!("linear {name}")));
        comparison.assert_within(format!("linear {name}"), &MASK_WORKING_LINEAR);
    }
}

/// Non-neutral masks at the recipe limits: the tables and shader loops must reach every slot.
#[test]
#[ignore = "requires a GPU adapter; parity at the mask layer and component limits"]
fn the_recipe_limits_fit_the_tables_and_match_cpu() {
    let _guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let source = upload_fixture(&processor, WIDTH, HEIGHT);
    let mut recipe = neutral_recipe();
    let layers: Vec<MaskLayer> = (0..MAX_MASK_LAYERS)
        .map(|index| {
            let mut components =
                vec![component(MaskMode::Add, false, linear()); MAX_MASK_COMPONENTS - 1];
            // Only the very last component of each layer narrows it, and only the last layer
            // has a brush, so a truncated loop shows.
            components.push(component(
                MaskMode::Intersect,
                index % 2 == 0,
                if index + 1 == MAX_MASK_LAYERS {
                    brush(0.0)
                } else {
                    luminance()
                },
            ));
            layer(
                components,
                LocalSettings {
                    exposure_ev: 0.05,
                    contrast: 0.02 * (index as f32 + 1.0) / MAX_MASK_LAYERS as f32,
                    ..LocalSettings::default()
                },
            )
        })
        .collect();
    recipe.local.layers = with_unique_ids(layers);
    let mut cpu = fixture_image(WIDTH, HEIGHT);
    apply_adjustments(&mut cpu, &recipe).expect("CPU reference");
    let frame = processor
        .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
        .expect("GPU render");
    let comparison = display_difference(&processor, &frame, &cpu, &recipe);
    eprintln!("{}", comparison.report("32 layers x 16 components"));
    comparison.assert_within("32 layers x 16 components", &DISPLAY);
}

/// Coverage planes follow the strokes across renders, and go away with the last brush.
#[test]
#[ignore = "requires a GPU adapter; brush planes are reused and replaced correctly"]
fn fit_coverage_follows_stroke_changes_between_renders() {
    let _guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let source = upload_fixture(&processor, WIDTH, HEIGHT);
    let exposure = LocalSettings {
        exposure_ev: 1.0,
        ..LocalSettings::default()
    };
    let masked = |shape, settings| {
        let mut recipe = neutral_recipe();
        recipe.local.layers = vec![layer(
            vec![component(MaskMode::Add, false, shape)],
            settings,
        )];
        recipe
    };
    let painted = |offset: f32, settings| masked(brush(offset), settings);
    // A stroke over the others, while it is painted.
    let painting = |points: usize, erase| {
        let mut shape = brush(0.1);
        if let rohditor_edit::MaskShape::Brush(brush) = &mut shape {
            let path = [(0.9, 0.2), (0.7, 0.4), (0.75, 0.7), (0.3, 0.75)];
            brush.strokes.push(rohditor_edit::BrushStroke {
                points: path[..points]
                    .iter()
                    .map(|&(x, y)| rohditor_edit::MaskPoint { x, y })
                    .collect(),
                radius: 0.06,
                feather: 0.4,
                flow: 0.6,
                erase,
            });
        }
        masked(shape, exposure)
    };
    let mut reusable = None;
    for recipe in [
        painted(0.0, exposure),
        // A slider move reuses the plane; the stale reservation of staging settles.
        painted(
            0.0,
            LocalSettings {
                exposure_ev: -1.0,
                ..exposure
            },
        ),
        // A new stroke position must replace it.
        painted(0.2, exposure),
        // Back to no masks, then a brush again.
        neutral_recipe(),
        painted(0.1, exposure),
        // Only a part of the plane changes from here on.
        painting(1, false),
        painting(2, false),
        painting(3, false),
        painting(4, false),
        painting(4, true),
        painting(3, true),
        painted(0.1, exposure),
    ] {
        let mut cpu = fixture_image(WIDTH, HEIGHT);
        apply_adjustments(&mut cpu, &recipe).expect("CPU reference");
        let frame = processor
            .render(&source, &recipe, OutputPolicy::ClipToSrgb, reusable.take())
            .expect("GPU render");
        display_difference(&processor, &frame, &cpu, &recipe)
            .assert_within("brush planes", &DISPLAY);
        reusable = Some(frame);
    }
}

/// A failed update must not leave a plane holding strokes the cache does not list.
#[test]
#[ignore = "requires a GPU adapter; a degenerate brush leaves the planes consistent"]
fn a_failed_coverage_update_leaves_no_stale_plane_behind() {
    let _guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let source = upload_fixture(&processor, WIDTH, HEIGHT);
    let exposure = LocalSettings {
        exposure_ev: 1.0,
        ..LocalSettings::default()
    };
    let painted = |first: f32, second: rohditor_edit::MaskShape| {
        let mut recipe = neutral_recipe();
        recipe.local.layers = with_unique_ids(vec![
            layer(
                vec![component(MaskMode::Add, false, brush(first))],
                exposure,
            ),
            layer(vec![component(MaskMode::Add, false, second)], exposure),
        ]);
        recipe
    };
    let render =
        |recipe: &EditRecipe| processor.render(&source, recipe, OutputPolicy::ClipToSrgb, None);
    let good = painted(0.0, brush(0.1));
    render(&good).expect("GPU render");

    // Validation accepts this zigzag, but at the 0.25 pixel dab spacing it needs more dabs than
    // a brush may place, so it fails while its plane is being prepared. The first brush changed
    // in the same render, so its plane comes first.
    let mut dense = rohditor_edit::BrushMask::default();
    dense.strokes.push(rohditor_edit::BrushStroke {
        points: (0..2000)
            .map(|index| rohditor_edit::MaskPoint {
                x: if index % 2 == 0 { -1.0 } else { 2.0 },
                y: 0.5,
            })
            .collect(),
        radius: 0.0005,
        feather: 0.5,
        flow: 1.0,
        erase: false,
    });
    let failing = painted(0.2, rohditor_edit::MaskShape::Brush(dense));
    match render(&failing) {
        Err(GpuPreviewError::InvalidInput { .. }) => {
            // The original recipe must still show its own strokes on both planes.
            let frame = render(&good).expect("GPU render");
            let mut cpu = fixture_image(WIDTH, HEIGHT);
            apply_adjustments(&mut cpu, &good).expect("CPU reference");
            display_difference(&processor, &frame, &cpu, &good)
                .assert_within("after a failed brush update", &DISPLAY);
        }
        other => panic!(
            "the fixture must reach the dab limit to test this path: {:?}",
            other.map(|_| ())
        ),
    }
}

fn percentile(samples: &mut [f64], fraction: f64) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[((samples.len() - 1) as f64 * fraction).round() as usize]
}

fn latency_layers(count: usize, brush_every: usize) -> EditRecipe {
    let mut recipe = neutral_recipe();
    recipe.local.layers = with_unique_ids(
        (0..count)
            .map(|index| {
                let shape = if brush_every != 0 && index % brush_every == 0 {
                    brush(index as f32 / 200.0)
                } else {
                    test_recipes::radial()
                };
                layer(
                    vec![
                        component(MaskMode::Add, false, shape),
                        component(MaskMode::Intersect, false, luminance()),
                    ],
                    LocalSettings {
                        exposure_ev: 0.1,
                        contrast: 0.1,
                        saturation: 0.1,
                        ..LocalSettings::default()
                    },
                )
            })
            .collect(),
    );
    recipe
}

/// A later point on the last stroke of the last brush layer, as painting adds.
fn extend_last_stroke(recipe: &mut EditRecipe, step: usize) {
    let shape = recipe.local.layers.iter_mut().rev().find_map(|layer| {
        layer
            .components
            .iter_mut()
            .find_map(|component| match &mut component.shape {
                rohditor_edit::MaskShape::Brush(brush) => Some(brush),
                _ => None,
            })
    });
    let stroke = shape
        .and_then(|brush| brush.strokes.first_mut())
        .expect("a painted layer");
    for index in 0..=step {
        let t = index as f32 / 60.0;
        stroke.points.push(rohditor_edit::MaskPoint {
            x: 0.1 + 0.8 * t,
            y: 0.9 - 0.3 * t,
        });
    }
}

/// Slider-to-result time with a neutral baseline (#36), on a default-size fit preview: from the
/// edit until the display pixels exist, on both sides. Each move changes one slider of the last
/// layer, or the strokes when `paint` is set. Excludes source preparation and presentation,
/// which masks do not change.
#[test]
#[ignore = "requires a hardware GPU adapter; prints fit-preview slider latency, GPU vs CPU"]
fn hardware_mask_slider_latency_on_the_fit_preview() {
    let _guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor_with_hardware_requirement(true) else {
        return;
    };
    const FIT: (usize, usize) = (2560, 1707);
    const MOVES: usize = 30;
    let source = upload_fixture(&processor, FIT.0, FIT.1);
    let cpu_input = fixture_image(FIT.0, FIT.1);
    let report = |name: &str, recipe: EditRecipe, paint: bool| {
        let moved = |step: usize| {
            let mut recipe = recipe.clone();
            if paint {
                extend_last_stroke(&mut recipe, step);
            } else {
                let value = 0.2 + 0.01 * step as f32;
                match recipe.local.layers.last_mut() {
                    Some(layer) => layer.settings.contrast = value,
                    None => recipe.light.contrast = value,
                }
            }
            recipe
        };
        // The first render builds the textures and every brush plane.
        let started = Instant::now();
        let mut reusable = Some(
            processor
                .render(&source, &moved(0), OutputPolicy::ClipToSrgb, None)
                .expect("GPU render"),
        );
        processor.wait_for_queue().expect("queue");
        let first = started.elapsed().as_secs_f64() * 1e3;
        let mut gpu_times = Vec::new();
        for step in 1..=MOVES {
            let recipe = moved(step);
            let started = Instant::now();
            let frame = processor
                .render(&source, &recipe, OutputPolicy::ClipToSrgb, reusable.take())
                .expect("GPU render");
            processor.wait_for_queue().expect("queue");
            gpu_times.push(started.elapsed().as_secs_f64() * 1e3);
            reusable = Some(frame);
        }
        let mut cpu_times = Vec::new();
        for step in 1..=5 {
            let recipe = moved(step);
            let mut image = cpu_input.clone();
            let started = Instant::now();
            apply_adjustments(&mut image, &recipe).expect("CPU reference");
            rohditor_core::render_display_srgb8(
                &image,
                Orientation::Normal,
                OutputPolicy::ClipToSrgb,
            )
            .expect("CPU display");
            cpu_times.push(started.elapsed().as_secs_f64() * 1e3);
        }
        eprintln!(
            "{name}: GPU p50 {:.1} ms, p95 {:.1} ms, max {:.1} ms, first {first:.1} ms; CPU p50 {:.1} ms",
            percentile(&mut gpu_times, 0.5),
            percentile(&mut gpu_times, 0.95),
            percentile(&mut gpu_times, 1.0),
            percentile(&mut cpu_times, 0.5),
        );
    };
    report("no masks (baseline)", neutral_recipe(), false);
    for count in [1, 8, 32] {
        report(
            &format!("{count} radial+luminance layers"),
            latency_layers(count, 0),
            false,
        );
    }
    report(
        "8 brush layers, moving a slider",
        latency_layers(8, 1),
        false,
    );
    report(
        "32 layers with 8 brushes, moving a slider",
        latency_layers(32, 4),
        false,
    );
    report("1 brush layer, painting", latency_layers(1, 1), true);
    report("8 brush layers, painting one", latency_layers(8, 1), true);
}

/// Sharp vertical guide edge across a smooth color ramp, so soft masks visibly snap to the edge
/// and range masks select non-uniform regions.
fn edge_fixture(width: usize, height: usize) -> Vec<f32> {
    let mut pixels = Vec::with_capacity(width * height * 3);
    let edge = width / 2;
    for y in 0..height {
        let v = (y as f32 + 0.5) / height as f32;
        for x in 0..width {
            let base = if x < edge { 0.08 } else { 0.72 };
            let r = base * (0.8 + 0.3 * v);
            let g = base * (0.95 - 0.1 * v);
            let b = base * (0.7 + 0.4 * (x as f32 / width as f32));
            pixels.extend_from_slice(&[r, g, b]);
        }
    }
    pixels
}

fn upload_edge_fixture(
    processor: &GpuPreviewProcessor,
    width: usize,
    height: usize,
) -> (GpuPreviewSource, LinearRgbImage<f32>) {
    let base = CpuPipeline::default()
        .prepare_preview_base(
            &synthetic_frame(Orientation::Normal),
            &neutral_recipe(),
            PreviewOptions::default(),
            &CancellationToken::new(),
        )
        .expect("fixture base");
    let mut upload = GpuPreviewUpload::from_demosaiced_base(&base).expect("fixture upload");
    let pixels = edge_fixture(width, height);
    upload.width = width as u32;
    upload.height = height as u32;
    upload.texels = pack_rgba32f(&pixels, width, height, width * 3, &CancellationToken::new())
        .expect("fixture packs");
    let source = processor.upload_prepared(upload).expect("fixture uploads");
    let image = LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::Rec2020D65, pixels)
        .expect("fixture image");
    (source, image)
}

fn refined_recipe(base: &EditRecipe, sample: ColorSample) -> Vec<(&'static str, EditRecipe)> {
    let refine = |radius, strength| rohditor_edit::EdgeRefinement { radius, strength };
    let settings = LocalSettings {
        exposure_ev: 1.1,
        contrast: 0.2,
        saturation: 0.25,
        ..LocalSettings::default()
    };
    let with_layers = |mut layers: Vec<MaskLayer>| {
        let mut r = base.clone();
        r.local.layers = with_unique_ids(std::mem::take(&mut layers));
        r
    };

    let mut soft_linear = layer(vec![component(MaskMode::Add, false, linear())], settings);
    soft_linear.refine = refine(0.05, 0.9);
    soft_linear.opacity = 0.85;

    let mut radial_layer = layer(
        vec![component(
            MaskMode::Add,
            false,
            rohditor_edit::MaskShape::Radial(rohditor_edit::RadialGradient {
                center: rohditor_edit::MaskPoint { x: 0.5, y: 0.5 },
                radius_x: 0.35,
                radius_y: 0.35,
                angle_degrees: 0.0,
                feather: 0.6,
            }),
        )],
        settings,
    );
    radial_layer.refine = refine(0.04, 0.8);

    let mut brush_layer = layer(vec![component(MaskMode::Add, false, brush(0.05))], settings);
    brush_layer.refine = refine(0.045, 1.0);

    let mut raster_layer = layer(
        vec![component(
            MaskMode::Add,
            false,
            rohditor_edit::MaskShape::Raster(
                rohditor_edit::RasterMask::new(
                    8,
                    8,
                    (0..64)
                        .map(|i| ((i % 8) * 36).min(255) as u8)
                        .collect::<Vec<u8>>(),
                )
                .expect("raster fixture"),
            ),
        )],
        settings,
    );
    raster_layer.refine = refine(0.04, 0.9);

    let mut lum_layer = layer(vec![component(MaskMode::Add, false, luminance())], settings);
    lum_layer.refine = refine(0.035, 0.85);

    let mut color_layer = layer(
        vec![component(
            MaskMode::Add,
            false,
            rohditor_edit::MaskShape::Color(rohditor_edit::ColorRange {
                samples: vec![sample],
                tolerance: 0.45,
            }),
        )],
        settings,
    );
    color_layer.refine = refine(0.035, 0.8);

    let mut same_radius_a = soft_linear.clone();
    same_radius_a.refine = refine(0.04, 0.75);
    let mut same_radius_b = brush_layer.clone();
    same_radius_b.refine = refine(0.04, 0.9);
    let unrefined = layer(vec![component(MaskMode::Add, false, linear())], settings);

    let mut with_presence = soft_linear.clone();
    with_presence.settings.presence.clarity = 0.4;
    with_presence.settings.presence.texture = 0.3;
    with_presence.settings.presence.dehaze = 0.25;

    vec![
        ("linear refined", with_layers(vec![soft_linear.clone()])),
        ("radial refined", with_layers(vec![radial_layer])),
        ("brush refined", with_layers(vec![brush_layer.clone()])),
        ("raster refined", with_layers(vec![raster_layer])),
        ("luminance refined", with_layers(vec![lum_layer])),
        ("color refined", with_layers(vec![color_layer])),
        (
            "mixed same radius + unrefined",
            with_layers(vec![same_radius_a, unrefined.clone(), same_radius_b]),
        ),
        (
            "mixed different radii + unrefined",
            with_layers(vec![soft_linear, unrefined, brush_layer]),
        ),
        ("refined with presence", with_layers(vec![with_presence])),
    ]
}

#[test]
#[ignore = "requires a GPU adapter; checks refined-mask CPU/GPU parity on fit previews"]
fn refined_masks_match_cpu_on_fit_preview() {
    let _guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let (source, cpu_input) = upload_edge_fixture(&processor, WIDTH, HEIGHT);
    let base = global_edits();
    let sample = sample_color_range(&cpu_input, Orientation::Normal, &base, (0.6, 0.4))
        .expect("edge fixture has color");
    let cases = refined_recipe(&base, sample);
    let mut reusable = None;

    for (name, recipe) in cases {
        let mut unrefined_recipe = recipe.clone();
        for layer in &mut unrefined_recipe.local.layers {
            layer.refine = rohditor_edit::EdgeRefinement::default();
        }
        let mut cpu_unrefined = cpu_input.clone();
        apply_adjustments(&mut cpu_unrefined, &unrefined_recipe).expect("CPU unrefined");
        let cpu_unrefined_display = rohditor_core::render_display_srgb8(
            &cpu_unrefined,
            Orientation::Normal,
            OutputPolicy::ClipToSrgb,
        )
        .expect("CPU unrefined display");

        for crop in CROPS {
            let mut r = recipe.clone();
            r.geometry.crop = crop;
            let mut cpu_adjusted = cpu_input.clone();
            apply_adjustments(&mut cpu_adjusted, &r).expect("CPU refined");
            let cpu_display = rohditor_core::render_display_srgb8(
                &cpu_adjusted,
                Orientation::Normal,
                OutputPolicy::ClipToSrgb,
            )
            .expect("CPU display");
            let geometry =
                OutputGeometry::new(WIDTH, HEIGHT, Orientation::Normal, crop).expect("test crop");
            let (out_w, out_h) = geometry.output_dimensions();
            let frame = processor
                .render(&source, &r, OutputPolicy::ClipToSrgb, reusable.take())
                .expect("GPU refined render");
            let readback = processor.readback_display(&frame).expect("GPU readback");
            reusable = Some(frame);
            assert_eq!(
                (readback.width as usize, readback.height as usize),
                (out_w, out_h)
            );
            let expected: Vec<u8> = (0..out_h)
                .flat_map(|y| (0..out_w).map(move |x| (x, y)))
                .flat_map(|(x, y)| {
                    let (sx, sy) = geometry.developed_pixel(x, y);
                    let start = (sy * cpu_display.width() + sx) * 3;
                    cpu_display.data()[start..start + 3].to_vec()
                })
                .collect();

            let display_cmp = Comparison::display(&readback, &expected);
            display_cmp.assert_within(format_args!("{name} crop={crop:?} display"), &DISPLAY);

            if crop.is_none() {
                // Verify refinement visibly changed at least some pixels vs unrefined.
                let diff = Comparison::new(
                    cpu_display.data(),
                    cpu_unrefined_display.data(),
                    crate::test_support::Measure::Absolute,
                );
                assert!(
                    diff.max() >= 1.0,
                    "{name} refinement must visibly change the output (max diff {})",
                    diff.max()
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter; checks fit-preview cache reuse for refined masks"]
fn refined_mask_cache_reuses_planes_when_sliders_move() {
    let _guard = gpu_test_guard();
    let Some(processor) = gpu_test_processor() else {
        return;
    };
    let (source, _) = upload_edge_fixture(&processor, WIDTH, HEIGHT);
    let mut recipe = global_edits();
    let mut refined = layer(
        vec![component(MaskMode::Add, false, linear())],
        LocalSettings {
            exposure_ev: 0.8,
            ..LocalSettings::default()
        },
    );
    refined.refine = rohditor_edit::EdgeRefinement {
        radius: 0.05,
        strength: 0.7,
    };
    recipe.local.layers = with_unique_ids(vec![refined]);

    let count = || {
        processor
            .refined_masks
            .fit_recomputed_slices
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    let before = count();
    let frame = processor
        .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
        .expect("first render");
    let after_first = count();
    assert_eq!(after_first - before, 1, "first render computes 1 slice");

    // Moving global exposure or layer opacity must reuse the cached refined plane.
    recipe.light.exposure_ev += 0.5;
    recipe.local.layers[0].opacity = 0.4;
    let frame = processor
        .render(&source, &recipe, OutputPolicy::ClipToSrgb, Some(frame))
        .expect("exposure/opacity render");
    assert_eq!(
        count(),
        after_first,
        "exposure and opacity changes must reuse cached refined plane"
    );

    // Changing refinement radius must recompute.
    recipe.local.layers[0].refine.radius = 0.03;
    let _frame = processor
        .render(&source, &recipe, OutputPolicy::ClipToSrgb, Some(frame))
        .expect("radius change render");
    assert_eq!(
        count(),
        after_first + 1,
        "radius change must recompute refined plane"
    );
}
