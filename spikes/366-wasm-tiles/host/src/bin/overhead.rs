//! Tiling overhead and tile-size sweep for #366. Usage: overhead <dir with *.wasm>
use std::time::Instant;

use spike_host::{Frame, Plugin, engine, run_native, run_wasm};

fn median_ms(runs: usize, mut f: impl FnMut()) -> f64 {
    f();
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
    let engine = engine();
    let read = |name: &str| std::fs::read(format!("{dir}/{name}")).expect(name);
    let identity = Plugin::load(&engine, &read("identity.wasm"), threads, 0, vec![]);
    let point = Plugin::load(&engine, &read("point.wasm"), threads, 0, vec![1.2, 0.9]);
    let frame = Frame::synthetic(2560, 1703);
    println!("2560x1703, threads={threads}");
    println!("| tile | wasm copy-only ms | wasm point ms | native point ms |");
    println!("|---|---|---|---|");
    for tile in [64, 128, 256, 512, 1024] {
        let copy = median_ms(15, || drop(run_wasm(&identity, &frame, tile)));
        let wasm = median_ms(15, || drop(run_wasm(&point, &frame, tile)));
        let native = median_ms(15, || {
            drop(run_native(false, &[1.2, 0.9], &frame, tile, threads))
        });
        println!("| {tile} | {copy:.1} | {wasm:.1} | {native:.1} |");
    }
    let single = Plugin::load(&engine, &read("point.wasm"), 1, 0, vec![1.2, 0.9]);
    let one = median_ms(5, || drop(run_wasm(&single, &frame, 256)));
    let one_native = median_ms(5, || drop(run_native(false, &[1.2, 0.9], &frame, 256, 1)));
    println!("\nsingle thread point 2560: wasm {one:.1} ms, native {one_native:.1} ms");
    let start = Instant::now();
    let _ = Plugin::load(&engine, &read("spatial.wasm"), threads, 4, vec![0.6]);
    println!(
        "cold compile + {threads} instances (spatial): {:.1} ms",
        start.elapsed().as_secs_f64() * 1e3
    );
    let mem = std::fs::read_to_string("/proc/self/status").unwrap();
    println!("{}", mem.lines().find(|l| l.starts_with("VmHWM")).unwrap());
}
