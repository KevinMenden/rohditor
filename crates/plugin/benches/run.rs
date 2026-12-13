//! Tiled plugin runs on representative frame sizes: the fitted preview (2560 px long edge)
//! and a 24 MP export, with the test component's `gain` (margin 0) and `shift` (margin 2).
//! The test component is a size-optimized build, so this measures the host (tiling, copies,
//! dispatch) more than plugin code.

use std::collections::BTreeMap;
use std::path::Path;

use criterion::{BenchmarkId, Criterion, Throughput, black_box, criterion_group, criterion_main};
use rohditor_image::{LinearRgbImage, LinearRgbSpace};
use rohditor_plugin::{PluginHost, RunOptions};

fn frame(width: usize, height: usize) -> LinearRgbImage<f32> {
    let data = (0..width * height * 3)
        .map(|i| (i % 1013) as f32 * 0.002 - 0.3)
        .collect();
    LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::Rec2020D65, data)
        .expect("benchmark frame")
}

fn bench_run(c: &mut Criterion) {
    let host = PluginHost::new(None).expect("plugin host");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test-plugin");
    let plugin = host.load(&fixture).expect("test plugin");
    let options = RunOptions::default();
    let mut group = c.benchmark_group("plugin_run");
    group.sample_size(10);
    for (name, width, height) in [("2560x1703", 2560, 1703), ("6048x4024", 6048, 4024)] {
        let input = frame(width, height);
        group.throughput(Throughput::Elements((width * height) as u64));
        for contribution in ["gain", "shift"] {
            group.bench_with_input(BenchmarkId::new(contribution, name), &input, |b, input| {
                b.iter(|| {
                    plugin
                        .run(
                            contribution,
                            black_box(input),
                            &BTreeMap::new(),
                            &options,
                            &|| false,
                        )
                        .expect("plugin run")
                });
            });
        }
    }
    group.finish();
}

criterion_group!(benches, bench_run);
criterion_main!(benches);
