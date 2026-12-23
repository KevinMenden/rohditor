//! The time to merge a burst of 8 frames, and of its parts.
//!
//! On a 4-core cloud container: 2.3 s at 24 MP and 7.0 s at 61 MP for the merge, 18 ms and 44 ms
//! for the sharpness of one frame. Decoding the frames is not included.
use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use rohditor_merge::{BurstMerge, MergeStrength, sharpness};

#[path = "../src/test_support.rs"]
#[allow(dead_code)]
mod test_support;
use test_support::Scene;

fn bench_merge(c: &mut Criterion) {
    let never = || false;
    let mut group = c.benchmark_group("merge");
    group.sample_size(10);
    for (name, width, height) in [("24MP", 6_000, 4_000), ("61MP", 9_504, 6_336)] {
        let scene = Scene {
            noise: 0.05,
            ..Scene::default()
        };
        let base = scene.frame(width, height);
        let moved = Scene {
            shift: [23.4, -17.9],
            degrees: 0.4,
            seed: 2,
            ..scene
        }
        .frame(width, height);
        group.bench_function(BenchmarkId::new("8 frames", name), |b| {
            b.iter(|| {
                let strength = MergeStrength::default();
                let mut burst = BurstMerge::new(base.clone(), strength, &never).expect("base");
                for _ in 0..7 {
                    burst.add(black_box(&moved), &never).expect("frame");
                }
                burst.finish(&never).expect("merged")
            });
        });
        group.bench_function(BenchmarkId::new("sharpness", name), |b| {
            b.iter(|| sharpness(black_box(&base), &never).expect("score"));
        });
    }
    group.finish();
}

criterion_group!(benches, bench_merge);
criterion_main!(benches);
