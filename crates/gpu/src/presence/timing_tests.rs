//! Time and memory of texture, clarity and dehaze at the sizes the app uses them.

use std::time::Instant;

use rohditor_core::{
    CancellationToken, CpuPipeline, DitherMode, ExportColorSpace, OutputBitDepth, OutputPolicy,
    OutputSize, RenderOptions, apply_adjustments,
};
use rohditor_edit::EditRecipe;
use rohditor_image::Orientation;

use crate::export::tests::processor;
use crate::gpu_memory_reservations;
use crate::masks::test_recipes::colored_frame;
use crate::preview::processor::mask_tests::{fixture_image, upload_fixture};
use crate::preview::test_support::{gpu_test_guard, neutral_recipe};

/// Neutral, each slider alone and all three.
fn recipes() -> [(&'static str, EditRecipe); 5] {
    [
        ("none", [0.0, 0.0, 0.0]),
        ("texture", [0.5, 0.0, 0.0]),
        ("clarity", [0.0, 0.5, 0.0]),
        ("dehaze", [0.0, 0.0, 0.5]),
        ("all three", [0.5, 0.5, 0.5]),
    ]
    .map(|(name, [texture, clarity, dehaze])| {
        let mut recipe = neutral_recipe();
        recipe.presence.texture = texture;
        recipe.presence.clarity = clarity;
        recipe.presence.dehaze = dehaze;
        (name, recipe)
    })
}

/// A slider move on a default-size fit preview, until the display pixels exist.
#[test]
#[ignore = "requires a hardware GPU adapter; prints fit-preview presence times, GPU vs CPU"]
fn hardware_presence_times_on_the_fit_preview() {
    const FIT: (usize, usize) = (2560, 1707);
    let _guard = gpu_test_guard();
    let gpu = processor(false).expect("export device");
    let gpu = &gpu.processor;
    let source = upload_fixture(gpu, FIT.0, FIT.1);
    let input = fixture_image(FIT.0, FIT.1);
    let policy = OutputPolicy::ClipToSrgb;
    for (name, mut recipe) in recipes() {
        let mut reusable = None;
        let mut gpu_times = Vec::new();
        // The first render builds the pipelines and the planes.
        for step in 0..6 {
            recipe.light.contrast = 0.01 * step as f32;
            let started = Instant::now();
            let frame = gpu
                .render(&source, &recipe, policy, reusable.take())
                .expect("GPU render");
            gpu.wait_for_queue().expect("queue");
            gpu_times.push(started.elapsed());
            reusable = Some(frame);
        }
        let mut image = input.clone();
        let started = Instant::now();
        apply_adjustments(&mut image, &recipe).expect("CPU reference");
        rohditor_core::render_display_srgb8(&image, Orientation::Normal, policy)
            .expect("CPU display");
        let cpu_time = started.elapsed();
        eprintln!(
            "fit, {name}: GPU first {:?}, then {:?}, CPU {cpu_time:?}",
            gpu_times[0],
            gpu_times[1..].iter().min().expect("later renders"),
        );
    }
}

/// Source 1:1 and an export of a 24 MP photo, with the memory each reserves. A photo that does
/// not fit has to say so with a routing answer, on which the caller uses the CPU.
#[test]
#[ignore = "requires a hardware GPU adapter; prints presence times and memory at 24 MP"]
fn hardware_presence_times_and_memory_at_24mp() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export device");
    let cpu = CpuPipeline::default();
    let token = CancellationToken::new();
    let options = RenderOptions::default();
    let depth = OutputBitDepth::Eight;
    let frame = colored_frame(6000, 4000, Orientation::Normal);
    for (name, recipe) in recipes() {
        let (full, _) = gpu
            .develop_full_source(&cpu, &frame, &recipe, options, &token)
            .expect("resident source");
        let resident = gpu_memory_reservations().current_bytes;
        let started = Instant::now();
        let shown = gpu
            .processor
            .render_spatial_full(&full, &recipe, options.output_policy, None);
        gpu.processor.wait_for_queue().expect("queue");
        match &shown {
            Ok(_) => eprintln!("1:1, {name}: GPU {:?}", started.elapsed()),
            Err(error) => {
                assert!(error.is_routing(), "1:1, {name}: {error}");
                eprintln!("1:1, {name}: not on the GPU: {error}");
            }
        }
        eprintln!(
            "  {} MiB resident before, {} MiB after",
            resident >> 20,
            gpu_memory_reservations().current_bytes >> 20,
        );
        drop((shown, full));

        let started = Instant::now();
        let exported = gpu.render(
            &cpu,
            &frame,
            &recipe,
            options,
            depth,
            DitherMode::None,
            OutputSize::Original,
            None,
            ExportColorSpace::Srgb,
            &token,
        );
        match exported {
            Ok(exported) => eprintln!(
                "export, {name}: GPU {:?}, estimate {} MiB",
                started.elapsed(),
                exported.estimated_gpu_bytes >> 20,
            ),
            Err(error) => {
                assert!(error.is_routing(), "export, {name}: {error}");
                eprintln!("export, {name}: not on the GPU: {error}");
            }
        }
        let started = Instant::now();
        cpu.render_export(
            &frame,
            &recipe,
            options,
            depth,
            DitherMode::None,
            OutputSize::Original,
            None,
            ExportColorSpace::Srgb,
        )
        .expect("CPU export");
        eprintln!("export, {name}: CPU {:?}", started.elapsed());
    }
}
