//! Time and memory of exports with local detail at the sizes cameras have.

use std::time::Instant;

use rohditor_core::{
    CpuPipeline, DitherMode, ExportColorSpace, OutputBitDepth, OutputSize, RenderOptions,
};
use rohditor_edit::EditRecipe;
use rohditor_image::Orientation;

use super::tests::{gpu_export, overlapping_layers};
use crate::masks::test_recipes::{noisy_frame, with_unique_ids};
use crate::preview::test_support::{gpu_test_guard, neutral_recipe};
use crate::test_support::processors::processors;

/// No local detail, one copy and two.
fn recipes() -> [(&'static str, EditRecipe); 3] {
    [("no copy", 0), ("one copy", 2), ("two copies", 3)].map(|(name, layers)| {
        let mut recipe = neutral_recipe();
        recipe.local.layers = with_unique_ids(overlapping_layers());
        recipe.local.layers.truncate(layers);
        (name, recipe)
    })
}

/// A size that does not fit has to say so with a routing answer, on which the caller uses the CPU.
#[test]
#[ignore = "requires a hardware GPU adapter; prints local detail times and memory from 24 to 48 MP"]
fn hardware_local_detail_export_times_and_memory() {
    let _guard = gpu_test_guard();
    let mut gpu = processors().export;
    let cpu = CpuPipeline::default();
    let depth = OutputBitDepth::Eight;
    for (size, width, height) in [
        ("24 MP", 6000, 4000),
        ("26 MP", 6240, 4160),
        ("48 MP", 8000, 6000),
    ] {
        let frame = noisy_frame(width, height, Orientation::Normal);
        for (name, recipe) in recipes() {
            let started = Instant::now();
            match gpu_export(
                &mut gpu,
                &frame,
                &recipe,
                depth,
                (OutputSize::Original, None),
            ) {
                Ok(exported) => eprintln!(
                    "export {size}, {name}: GPU {:?}, estimate {} MiB",
                    started.elapsed(),
                    exported.estimated_gpu_bytes >> 20,
                ),
                Err(error) => {
                    assert!(error.is_routing(), "{size}, {name}: {error}");
                    eprintln!("export {size}, {name}: not on the GPU: {error}");
                }
            }
            let started = Instant::now();
            let exported = cpu.render_export(
                &frame,
                &recipe,
                RenderOptions::default(),
                depth,
                DitherMode::None,
                OutputSize::Original,
                None,
                ExportColorSpace::Srgb,
            );
            match exported {
                Ok(_) => eprintln!("export {size}, {name}: CPU {:?}", started.elapsed()),
                Err(error) => eprintln!("export {size}, {name}: not on the CPU: {error}"),
            }
        }
    }
}
