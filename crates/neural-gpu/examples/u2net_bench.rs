//! Latency of a converted network (e.g. the U²-Net sky model) on this machine's GPU.
//!
//!     cargo run --release -p rohditor-neural-gpu --example u2net_bench -- <converted dir> [runs]
//!
//! `<converted dir>` holds `graph.json` and `weights.bin` from
//! `ml/rohditor_ml/masks/graph_export.py`. The input is noise: the work does not depend on the
//! values. Prints the adapter, the model's size, the median wall time of `runs` (default 5)
//! full passes after one warm-up (upload, all ops, readback of the mask), the throughput in
//! GFLOP/s (2 FLOPs per multiply-accumulate of the convolutions), and where the time goes,
//! per op kind and for the slowest ops.

use std::path::PathBuf;
use std::time::Instant;

use rohditor_neural::{TileRunner as _, TileTensor};
use rohditor_neural_gpu::{ProfileMethod, WgslRunner};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let Some(dir) = args.next().map(PathBuf::from) else {
        eprintln!("usage: u2net_bench <converted model dir> [runs]");
        std::process::exit(2);
    };
    let runs: usize = args.next().map_or(Ok(5), |runs| runs.parse())?;

    let (adapter, device, queue) = request_device()?;
    let info = adapter.get_info();
    println!(
        "adapter: {} ({:?}, {:?}, driver {} {})",
        info.name, info.backend, info.device_type, info.driver, info.driver_info
    );
    if info.device_type == wgpu::DeviceType::Cpu {
        println!(
            "  note: a CPU rasterizer runs on the same cores as everything else on this machine"
        );
    }

    let start = Instant::now();
    let runner = WgslRunner::load(&dir, device, queue)?;
    let load = start.elapsed().as_secs_f64();
    let [_, channels, height, width] = runner.input_shape();
    let gflop = 2.0 * runner.macs() as f64 * 1e-9;
    println!(
        "model: {} ops, input {channels}x{height}x{width}, {:.1} GMAC ({gflop:.1} GFLOP) per pass",
        runner.op_count(),
        runner.macs() as f64 * 1e-9
    );
    println!(
        "  GPU memory: {:.0} MB weights, {:.0} MB activations; load and pipeline setup {load:.2} s",
        runner.weight_bytes() as f64 / 1e6,
        runner.activation_bytes() as f64 / 1e6
    );

    let mut state = 0x9e37_79b9_u32;
    let noise = (0..channels * height * width)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 8) as f32 / (1 << 23) as f32 - 1.0
        })
        .collect();
    let input = TileTensor::new(channels, height, width, noise)?;

    let start = Instant::now();
    runner.run_tile(&input)?;
    println!("warm-up: {:.1} ms", start.elapsed().as_secs_f64() * 1e3);
    let mut times: Vec<f64> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            runner
                .run_tile(&input)
                .map(|_| start.elapsed().as_secs_f64())
        })
        .collect::<Result<_, _>>()?;
    times.sort_by(f64::total_cmp);
    let median = times[times.len() / 2];
    println!(
        "pass (upload + network + readback), {runs} runs: median {:.1} ms, min {:.1} ms, max {:.1} ms",
        median * 1e3,
        times[0] * 1e3,
        times[times.len() - 1] * 1e3
    );
    println!("throughput: {:.1} GFLOP/s at the median", gflop / median);

    let profile = runner.profile(&input)?;
    let total: f64 = profile.ops.iter().map(|op| op.seconds).sum();
    match profile.method {
        ProfileMethod::Timestamps => {
            println!(
                "time per op kind (GPU timestamps, sum {:.1} ms):",
                total * 1e3
            );
        }
        ProfileMethod::SubmitPerOp => println!(
            "time per op kind (no timestamp queries: one submission per op, each including \
             submission and wait overhead, sum {:.1} ms):",
            total * 1e3
        ),
    }
    for (kind, seconds) in profile.by_kind() {
        let count = profile.ops.iter().filter(|op| op.kind == kind).count();
        println!(
            "  {kind:<9} {:>4} ops {:>9.2} ms {:>5.1} %",
            count,
            seconds * 1e3,
            100.0 * seconds / total
        );
    }
    let mut slowest: Vec<_> = profile.ops.iter().collect();
    slowest.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
    println!("slowest ops:");
    for op in slowest.iter().take(10) {
        println!("  {:>8.2} ms  {}", op.seconds * 1e3, op.detail);
    }
    Ok(())
}

/// A device on the preferred adapter (Vulkan on Linux, Metal on macOS, DX12 on Windows), with
/// timestamp queries when the adapter has them and its own buffer size limits.
fn request_device() -> Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue), Box<dyn std::error::Error>>
{
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::PRIMARY,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    }))?;
    let supported = adapter.limits();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("u2net bench"),
        required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
        required_limits: wgpu::Limits {
            max_storage_buffer_binding_size: supported.max_storage_buffer_binding_size,
            max_buffer_size: supported.max_buffer_size,
            ..wgpu::Limits::default()
        },
        ..Default::default()
    }))?;
    Ok((adapter, device, queue))
}
