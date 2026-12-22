//! What an edited catalog thumbnail costs after the RAW is decoded, at 24 and 61 MP.

mod common;

use std::hint::black_box;
use std::time::Duration;

use common::{must, raw_frame};
use criterion::{Criterion, criterion_group, criterion_main};
use rohditor_core::{CancellationToken, CpuPipeline};
use rohditor_edit::{CaptureSharpening, EditRecipe, NormalizedCropRect};

const LONG_EDGE: usize = 512;

fn benchmark_thumbnail(criterion: &mut Criterion) {
    let pipeline = CpuPipeline::default();
    let recipe = edited_recipe();
    let mut group = criterion.benchmark_group("edited_thumbnail");
    group.sample_size(10);
    group.measurement_time(Duration::from_secs(10));
    for (name, width, height) in [("24mp", 6_000, 4_000), ("61mp", 9_504, 6_336)] {
        let frame = raw_frame(width, height);
        group.bench_function(name, |bencher| {
            bencher.iter(|| {
                must(pipeline.render_thumbnail(
                    black_box(&frame),
                    black_box(&recipe),
                    LONG_EDGE,
                    &CancellationToken::new(),
                ))
            });
        });
    }
    group.finish();
}

/// Tone, presence and a crop, with the detail settings a saved recipe usually has.
fn edited_recipe() -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 0.5;
    recipe.presence.clarity = 0.3;
    recipe.noise_reduction.luminance = 0.4;
    recipe.capture_sharpening = CaptureSharpening {
        enabled: true,
        ..CaptureSharpening::default()
    };
    recipe.geometry.crop = Some(NormalizedCropRect {
        left: 0.1,
        top: 0.1,
        right: 0.9,
        bottom: 0.9,
    });
    recipe
}

criterion_group!(benches, benchmark_thumbnail);
criterion_main!(benches);
