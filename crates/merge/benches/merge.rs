//! The time to merge a burst of 8 frames, and of its parts.
//!
//! On a 4-core cloud container: 2.3 s at 24 MP and 7.0 s at 61 MP for the merge, 18 ms and 44 ms
//! for the sharpness of one frame; 0.9 s and 2.6 s for an HDR merge of 3 frames. Decoding the
//! frames is not included.
use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use rohditor_merge::{BurstMerge, HdrMerge, MergeStrength, sharpness};
use rohditor_raw::{RationalValue, RawFrame};

#[path = "../src/test_support.rs"]
#[allow(dead_code)]
mod test_support;
use test_support::Scene;

/// States an exposure of `time` milliseconds.
fn expose(frame: &mut RawFrame, time: u32) {
    frame.info.capture.iso = Some(100);
    frame.info.capture.exposure_time = Some(RationalValue {
        numerator: time,
        denominator: 1_000,
    });
}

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
        let [dark, bright] = [(0.25, 25), (4.0, 400)].map(|(light, time)| {
            let mut frame = Scene {
                light,
                shift: [23.4, -17.9],
                ..scene
            }
            .frame(width, height);
            expose(&mut frame, time);
            frame
        });
        let mut middle = base.clone();
        expose(&mut middle, 100);
        group.bench_function(BenchmarkId::new("HDR, 3 frames", name), |b| {
            b.iter(|| {
                let mut merge = HdrMerge::new(middle.clone(), &never).expect("base");
                merge.add(black_box(&dark), &never).expect("dark frame");
                merge.add(black_box(&bright), &never).expect("bright frame");
                merge.finish(&never).expect("merged")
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
