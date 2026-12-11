//! Cost of the noise estimate on its own. It decomposes two à-trous detail
//! bands: the first measures the noise, the second tells noise from dense
//! texture (#315). On a 4-core cloud container the second band takes 24 MP
//! from 200 ms to 337 ms and 48 MP from 423 ms to 717 ms.
use criterion::{BenchmarkId, Criterion, Throughput, black_box, criterion_group, criterion_main};
use rohditor_detail::{NeverCancelled, Plane, estimate_noise};

/// Horizontal ramp with deterministic pseudo-noise; the lower half also
/// carries a fine checkerboard, so some tiles are texture.
fn plane(width: usize, height: usize) -> Plane {
    let data = (0..width * height)
        .map(|i| {
            let (x, y) = (i % width, i / width);
            let ramp = 0.1 + 0.8 * x as f32 / width as f32;
            let texture = if y >= height / 2 && (x / 6 + y / 6).is_multiple_of(2) {
                0.2
            } else {
                0.0
            };
            ramp + texture + 0.02 * (((i * 7919) % 1021) as f32 / 1021.0 - 0.5)
        })
        .collect();
    Plane::new(width, height, data).expect("benchmark plane")
}

fn bench_noise(c: &mut Criterion) {
    let mut group = c.benchmark_group("estimate_noise");
    group.sample_size(10);
    for (name, width, height) in [("24MP", 6_000, 4_000), ("48MP", 8_000, 6_000)] {
        let input = plane(width, height);
        group.throughput(Throughput::Elements((width * height) as u64));
        group.bench_with_input(BenchmarkId::from_parameter(name), &input, |b, input| {
            b.iter(|| estimate_noise(black_box(input), input, &NeverCancelled).expect("profile"));
        });
    }
    group.finish();
}

criterion_group!(benches, bench_noise);
criterion_main!(benches);
