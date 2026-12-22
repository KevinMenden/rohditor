//! What an edited catalog thumbnail costs after the RAW is decoded, at 24 and 61 MP,
//! without and with lens corrections.

mod common;

use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

use common::{lensed_frame, must};
use criterion::{Criterion, criterion_group, criterion_main};
use rohditor_core::{CancellationToken, CpuPipeline};
use rohditor_edit::{CaptureSharpening, EditRecipe, LensProfileSelection, NormalizedCropRect};
use rohditor_optics::OpticsService;

const LONG_EDGE: usize = 512;

fn benchmark_thumbnail(criterion: &mut Criterion) {
    let pipeline = CpuPipeline::new(Arc::new(must(OpticsService::load_bundled())));
    let mut group = criterion.benchmark_group("edited_thumbnail");
    group.sample_size(10);
    group.measurement_time(Duration::from_secs(10));
    for (name, width, height) in [("24mp", 6_000, 4_000), ("61mp", 9_504, 6_336)] {
        let frame = lensed_frame(width, height);
        for (variant, profile) in [
            ("no_optics", LensProfileSelection::Off),
            ("optics", LensProfileSelection::Automatic),
        ] {
            let mut recipe = edited_recipe();
            recipe.optics.profile = profile;
            group.bench_function(format!("{name}/{variant}"), |bencher| {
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
