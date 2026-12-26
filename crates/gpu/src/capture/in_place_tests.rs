//! Tiles that write back over their own input give exactly what separate output planes hold.
use super::detail_tests::{BALANCE, contract, noisy_image};
use super::tests::processor;
use super::*;
use crate::sensor::NoiseSlot;
use crate::spatial::CaptureScatter;
use crate::spatial::resources::ResidentLayout;
use crate::spatial::source::ResidentCameraPlanes;

const WIDTH: usize = 331;
const HEIGHT: usize = 197;

fn planes(gpu: &GpuCaptureProcessor) -> ResidentCameraPlanes {
    // Several texture layers, whose seams do not line up with the tiles.
    let layout = ResidentLayout::new_generated(
        WIDTH,
        HEIGHT,
        0,
        0,
        crate::memory::POOL_BYTES,
        &gpu.device.limits(),
        120,
    )
    .expect("layout");
    assert!(layout.layers > 1);
    ResidentCameraPlanes::with_budget(&gpu.device, layout, MemoryPool::Preview.budget())
        .expect("planes")
}

/// Write `image` to `planes` unchanged.
fn fill(gpu: &GpuCaptureProcessor, image: &LinearRgbImage<f32>, planes: &ResidentCameraPlanes) {
    let buffer = rgb_buffer(gpu);
    gpu.queue
        .write_buffer(&buffer, 0, bytemuck::cast_slice(image.data()));
    let mut encoder = gpu.encoder();
    CaptureScatter::new(&gpu.device)
        .encode(
            &gpu.device,
            &gpu.queue,
            &mut encoder,
            &buffer,
            planes,
            WIDTH,
            0,
            0,
            0,
            0,
            WIDTH,
            HEIGHT,
        )
        .expect("scatter");
    gpu.submit(encoder, &CancellationToken::new())
        .expect("submission");
}

fn read(gpu: &GpuCaptureProcessor, planes: &ResidentCameraPlanes) -> Vec<f32> {
    let buffer = rgb_buffer(gpu);
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test readback"),
        size: buffer.size(),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.encoder();
    ResidentLoader::new(&gpu.device).encode(
        &gpu.device,
        &gpu.queue,
        &mut encoder,
        planes,
        &buffer,
        [0, 0, WIDTH, HEIGHT],
    );
    encoder.copy_buffer_to_buffer(&buffer, 0, &staging, 0, buffer.size());
    gpu.submit(encoder, &CancellationToken::new())
        .expect("submission");
    staging.slice(..).map_async(wgpu::MapMode::Read, |result| {
        result.expect("mapping");
    });
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let mapped = staging.slice(..).get_mapped_range().expect("range");
    bytemuck::cast_slice(&mapped).to_vec()
}

fn rgb_buffer(gpu: &GpuCaptureProcessor) -> wgpu::Buffer {
    gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test RGB"),
        size: (WIDTH * HEIGHT * 12) as u64,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    })
}

#[test]
#[ignore = "requires a GPU adapter; the in-place detail stage against separate output planes"]
fn in_place_tiles_equal_tiles_with_separate_output() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let input = noisy_image(WIDTH, HEIGHT);
    let token = CancellationToken::new();
    let sharpening = contract(|r| {
        r.capture_sharpening.enabled = true;
        r.capture_sharpening.radius = 0.8;
    });
    let noise = contract(|r| {
        r.false_color.steps = 2;
        r.noise_reduction.chroma = 0.6;
        r.noise_reduction.luminance = 0.5;
    });
    assert_eq!(noise.balance(), [BALANCE.red, BALANCE.green, BALANCE.blue]);
    for (name, contract) in [("sharpening", &sharpening), ("noise reduction", &noise)] {
        // Smaller than the halo (so the halo is the edge), the image height, and everything.
        for maximum in [1, 110, 197, 512] {
            let mut gpu = processor();
            let in_place = planes(&gpu);
            fill(&gpu, &input, &in_place);
            assert_eq!(read(&gpu, &in_place), input.data());
            gpu.force_maximum_tile_edge(maximum);
            let slot = NoiseSlot::new();
            let reservation = gpu
                .reserve_in_place(contract, (WIDTH, HEIGHT))
                .expect("reservation");
            let metrics = gpu
                .process_in_place(contract, &in_place, reservation, &slot, &token)
                .expect("in-place stage");
            assert_eq!(metrics.tile_edge, maximum.max(contract.halo()));
            assert_eq!(metrics.submissions as usize, metrics.tiles);

            gpu.force_maximum_tile_edge(metrics.tile_edge);
            let separate = planes(&gpu);
            let scatter = CaptureScatter::new(&gpu.device);
            let measured = noise::estimate_from_image(&input, contract, &token).expect("noise");
            // Measured on the planes before the stage wrote over them.
            assert_eq!(slot.get().copied().flatten(), measured, "{name}");
            gpu.process_to_resident(&input, contract, measured, 0, &separate, &scatter, &token)
                .expect("separate planes");
            let (actual, expected) = (read(&gpu, &in_place), read(&gpu, &separate));
            assert_ne!(expected, input.data(), "{name}: the stage must act");
            let first = actual
                .iter()
                .zip(&expected)
                .position(|(a, b)| a.to_bits() != b.to_bits());
            assert_eq!(first, None, "{name}, tile edge {}", metrics.tile_edge);
        }
    }
}
