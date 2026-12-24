//! What developing a smart preview costs after the RAW is decoded, at 24 and 61 MP,
//! without and with lens corrections, and what rendering an edit from one costs.

mod common;

use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

use common::{lensed_frame, must};
use criterion::{Criterion, criterion_group, criterion_main};
use rohditor_core::{
    CancellationToken, CpuPipeline, LutSet, OutputPolicy, render_from_smart_preview,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{EditRecipe, LensProfileSelection};
use rohditor_optics::OpticsService;

fn benchmark_smart_preview(criterion: &mut Criterion) {
    let pipeline = CpuPipeline::new(Arc::new(must(OpticsService::load_bundled())));
    let mut group = criterion.benchmark_group("develop_smart_preview");
    group.sample_size(10);
    group.measurement_time(Duration::from_secs(10));
    for (name, width, height) in [("24mp", 6_000, 4_000), ("61mp", 9_504, 6_336)] {
        let frame = lensed_frame(width, height);
        for (variant, profile) in [
            ("no_optics", LensProfileSelection::Off),
            ("optics", LensProfileSelection::Automatic),
        ] {
            let mut recipe = EditRecipe::default();
            recipe.optics.profile = profile;
            group.bench_function(format!("{name}/{variant}"), |bencher| {
                bencher.iter(|| {
                    must(pipeline.develop_smart_preview(
                        black_box(&frame),
                        black_box(&recipe),
                        DemosaicAlgorithm::default(),
                        &CancellationToken::new(),
                    ))
                });
            });
        }
    }
    group.finish();
}

/// One slider step on a 3:2 photo, on one thread and on all of them.
fn benchmark_render(criterion: &mut Criterion) {
    let frame = lensed_frame(6_000, 4_000);
    let preview = must(CpuPipeline::default().develop_smart_preview(
        &frame,
        &EditRecipe::default(),
        DemosaicAlgorithm::Bilinear,
        &CancellationToken::new(),
    ));
    let mut tone = EditRecipe::default();
    tone.light.exposure_ev = 0.5;
    tone.light.contrast = 0.3;
    tone.light.highlights = -0.4;
    let mut presence = tone.clone();
    presence.presence.clarity = 0.3;

    let mut group = criterion.benchmark_group("render_from_smart_preview");
    group.sample_size(10);
    group.measurement_time(Duration::from_secs(4));
    for (threads, label) in [(1, "one_thread"), (0, "all_threads")] {
        let pool = must(rayon::ThreadPoolBuilder::new().num_threads(threads).build());
        for (edit, recipe) in [("tone", &tone), ("tone_and_clarity", &presence)] {
            for long_edge in [2_560, 1_280] {
                group.bench_function(format!("{label}/{edit}/{long_edge}"), |bencher| {
                    bencher.iter(|| {
                        pool.install(|| {
                            must(render_from_smart_preview(
                                black_box(&preview),
                                black_box(recipe),
                                long_edge,
                                OutputPolicy::default(),
                                &LutSet::default(),
                                &CancellationToken::new(),
                            ))
                        })
                    });
                });
            }
        }
    }
    group.finish();
}

criterion_group!(benches, benchmark_smart_preview, benchmark_render);
criterion_main!(benches);
