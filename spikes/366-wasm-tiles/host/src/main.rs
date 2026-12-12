//! Prints the #366 benchmark table. Usage: spike-host <dir with *.wasm>
use std::time::Instant;

use spike_host::{Frame, Plugin, engine, run_native, run_wasm};

const POINT: [f32; 2] = [1.2, 0.9];
const SPATIAL: [f32; 1] = [0.6];

fn median_ms(runs: usize, mut f: impl FnMut()) -> f64 {
    f(); // warm-up
    let mut times: Vec<f64> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    times.sort_by(f64::total_cmp);
    times[runs / 2]
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let tile: usize = std::env::var("TILE")
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or(256);
    let engine = engine();
    let read = |name: &str| std::fs::read(format!("{dir}/{name}")).expect(name);

    let start = Instant::now();
    let point = Plugin::load(&engine, &read("point.wasm"), threads, 0, POINT.to_vec());
    println!(
        "compile+instantiate point x{threads}: {:.1} ms",
        start.elapsed().as_secs_f64() * 1e3
    );
    let spatial = Plugin::load(
        &engine,
        &read("spatial.wasm"),
        threads,
        spike_ops::SPATIAL_MARGIN,
        SPATIAL.to_vec(),
    );
    let point_simd = Plugin::load(
        &engine,
        &read("point-simd.wasm"),
        threads,
        0,
        POINT.to_vec(),
    );
    let spatial_simd = Plugin::load(
        &engine,
        &read("spatial-simd.wasm"),
        threads,
        spike_ops::SPATIAL_MARGIN,
        SPATIAL.to_vec(),
    );

    // Parity: Wasm output equals native output (same code, same f32 math).
    let small = Frame::synthetic(97, 61);
    for (plugin, spatial_op) in [(&point, false), (&spatial, true)] {
        let wasm = run_wasm(plugin, &small, 32);
        let native = run_native(spatial_op, &plugin.params, &small, 32, threads);
        let max = wasm
            .data
            .iter()
            .zip(&native.data)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        println!("parity spatial={spatial_op}: max abs diff {max:e}");
    }

    let sizes = [
        (2000, 1333, "preview 2000"),
        (2560, 1703, "preview 2560"),
        (6048, 4024, "full 24 MP"),
        (8256, 5504, "full 45 MP"),
    ];
    println!("\nthreads={threads} tile={tile}");
    println!("| size | op | native ms | wasm ms | wasm simd128 ms | wasm/native |");
    println!("|---|---|---|---|---|---|");
    for (w, h, label) in sizes {
        let frame = Frame::synthetic(w, h);
        let runs = if w > 3000 { 5 } else { 15 };
        for (name, spatial_op, plugin, simd, params) in [
            ("point m=0", false, &point, &point_simd, &POINT[..]),
            ("spatial m=4", true, &spatial, &spatial_simd, &SPATIAL[..]),
        ] {
            let native = median_ms(runs, || {
                drop(run_native(spatial_op, params, &frame, tile, threads))
            });
            let wasm = median_ms(runs, || drop(run_wasm(plugin, &frame, tile)));
            let wasm_simd = median_ms(runs, || drop(run_wasm(simd, &frame, tile)));
            println!(
                "| {label} {w}x{h} | {name} | {native:.1} | {wasm:.1} | {wasm_simd:.1} | {:.2}x |",
                wasm.min(wasm_simd) / native
            );
        }
    }

    // Stacked plugins at preview sizes: alternate point and spatial.
    println!("\n| size | plugins | wasm ms (best build) |");
    println!("|---|---|---|");
    for (w, h, label) in &sizes[..3] {
        let frame = Frame::synthetic(*w, *h);
        for count in [1, 3, 5] {
            let ms = median_ms(7, || {
                // Each plugin reads the previous one's output; the first reads the cached frame.
                let mut current = run_wasm(&point_simd, &frame, tile);
                for index in 1..count {
                    let plugin = if index % 2 == 0 {
                        &point_simd
                    } else {
                        &spatial_simd
                    };
                    current = run_wasm(plugin, &current, tile);
                }
                drop(current);
            });
            println!("| {label} | {count} (m=0/m=4 alternating) | {ms:.1} |");
        }
    }
}
