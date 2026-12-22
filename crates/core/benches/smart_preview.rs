//! What developing a smart preview costs after the RAW is decoded, at 24 and 61 MP,
//! without and with lens corrections.

mod common;

use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

use common::{lensed_frame, must};
use criterion::{Criterion, criterion_group, criterion_main};
use rohditor_core::{CancellationToken, CpuPipeline};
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

criterion_group!(benches, benchmark_smart_preview);
criterion_main!(benches);
