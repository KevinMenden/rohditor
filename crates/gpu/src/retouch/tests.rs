//! The GPU retouch against the CPU reference, `rohditor_retouch::apply_spots`.

use std::sync::mpsc;

use rohditor_core::CancellationToken;
use rohditor_edit::{MaskPoint, RetouchMode, RetouchSpot};
use rohditor_image::{LinearRgbImage, LinearRgbSpace};

use super::*;
use crate::preview::test_support::gpu_test_guard;
use crate::test_support::tolerances::RETOUCH;
use crate::test_support::{Comparison, Measure, rgb_of_rgba};

fn processor() -> GpuRetouchProcessor {
    let adapter = crate::request_hardware_adapter().expect("a GPU adapter is required");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("rohditor retouch test"),
        ..wgpu::DeviceDescriptor::default()
    }))
    .expect("a GPU device");
    GpuRetouchProcessor::new(&device, &queue).expect("retouch pipelines")
}

/// An odd-sized image with texture (a ripple), a slow gradient per channel and a bright
/// blemish.
fn photo(width: usize, height: usize) -> LinearRgbImage<f32> {
    let mut data = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            let (fx, fy) = (x as f32, y as f32);
            let ripple = 1.0 + 0.3 * (0.7 * fx).sin() * (0.45 * fy).cos();
            let blemish = if (fx - 30.0).hypot(fy - 20.0) < 4.0 {
                0.8
            } else {
                0.0
            };
            data.extend([
                0.05 * (0.02 * fx).exp() * ripple + blemish,
                0.2 * (0.015 * fy).exp() * ripple + blemish,
                0.4 * ripple - 0.002 * fx + blemish,
            ]);
        }
    }
    LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::Rec2020D65, data)
        .expect("a packed image")
}

fn spot(mode: RetouchMode, points: &[(f32, f32)], radius: f32, offset: (f32, f32)) -> RetouchSpot {
    RetouchSpot {
        mode,
        points: points.iter().map(|&(x, y)| MaskPoint { x, y }).collect(),
        radius,
        feather: 0.5,
        opacity: 1.0,
        source_offset: MaskPoint {
            x: offset.0,
            y: offset.1,
        },
    }
}

/// Heal and clone, a stroke, a spot whose source reaches past the frame, one partly outside
/// it, and a second spot that takes its source from where the first one painted.
fn spots() -> Vec<RetouchSpot> {
    let mut faint = spot(RetouchMode::Clone, &[(0.75, 0.3)], 0.05, (-0.1, 0.4));
    faint.opacity = 0.6;
    let mut hard = spot(RetouchMode::Heal, &[(0.95, 0.9)], 0.04, (0.2, 0.2));
    hard.feather = 0.0;
    vec![
        spot(
            RetouchMode::Heal,
            &[(30.0 / 97.0, 20.0 / 61.0)],
            0.06,
            (0.25, 0.05),
        ),
        spot(
            RetouchMode::Heal,
            &[(0.2, 0.75), (0.3, 0.7), (0.4, 0.78)],
            0.03,
            (0.0, -0.3),
        ),
        faint,
        hard,
        spot(RetouchMode::Clone, &[(0.55, 0.35)], 0.05, (-0.25, -0.05)),
    ]
}

fn texture(processor: &GpuRetouchProcessor, image: &LinearRgbImage<f32>) -> wgpu::Texture {
    let (width, height) = (image.width() as u32, image.height() as u32);
    let texture = processor.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("retouch test image"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let rgba: Vec<f32> = image
        .data()
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 1.0])
        .collect();
    processor.queue.write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(&rgba),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 16),
            rows_per_image: Some(height),
        },
        texture.size(),
    );
    texture
}

fn readback(processor: &GpuRetouchProcessor, texture: &wgpu::Texture) -> Vec<f32> {
    let (width, height) = (texture.width() as usize, texture.height() as usize);
    let bytes_per_row = width * 16;
    let padded = bytes_per_row.div_ceil(256) * 256;
    let buffer = processor.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("retouch test readback"),
        size: (padded * height) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = processor
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded as u32),
                rows_per_image: Some(height as u32),
            },
        },
        texture.size(),
    );
    processor.queue.submit([encoder.finish()]);
    let (sender, receiver) = mpsc::sync_channel(1);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
    processor
        .device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("wait for readback");
    receiver.recv().expect("mapping callback").expect("mapping");
    let mapped = buffer
        .slice(..)
        .get_mapped_range()
        .expect("buffer is mapped");
    let mut result = Vec::with_capacity(width * height * 4);
    for row in mapped.chunks(padded).take(height) {
        result.extend_from_slice(bytemuck::cast_slice::<u8, f32>(&row[..bytes_per_row]));
    }
    drop(mapped);
    buffer.unmap();
    result
}

#[test]
fn pyramid_levels_halve_down_to_one_texel() {
    let level = |start, width, height| Level {
        start,
        width,
        height,
    };
    assert_eq!(
        pyramid_levels(5, 3),
        [level(0, 3, 2), level(6, 2, 1), level(8, 1, 1)]
    );
    assert_eq!(pyramid_levels(1, 1), [level(0, 1, 1)]);
}

#[test]
fn the_dispatch_uniform_has_the_shader_layout() {
    // `Dispatch` in retouch.wgsl: 20 four-byte fields.
    assert_eq!(size_of::<Dispatch>(), 80);
}

#[test]
#[ignore = "requires a GPU adapter; retouch parity with the CPU reference"]
fn retouch_matches_the_cpu_for_heal_clone_strokes_and_frame_edges() {
    let _guard = gpu_test_guard();
    let processor = processor();
    // The larger frame gives windows of several workgroups and deeper heal pyramids.
    for (width, height) in [(97, 61), (301, 203)] {
        let input = photo(width, height);
        let spots = spots();
        let mut expected = input.clone();
        rohditor_retouch::apply_spots(&mut expected, &spots, &|| false).expect("the CPU reference");
        let texture = texture(&processor, &input);
        processor
            .apply(&texture, &spots, &CancellationToken::new())
            .expect("the GPU retouch");
        let rgba = readback(&processor, &texture);
        assert!(
            rgba.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 1.0),
            "alpha kept"
        );
        let actual = rgb_of_rgba(&rgba);
        // The spots changed the image, so the comparison is not vacuous.
        assert_ne!(input.data(), expected.data());
        Comparison::new(&actual, expected.data(), Measure::Relative)
            .located(width, 3)
            .assert_within(format!("retouch {width}x{height}"), &RETOUCH);
    }
}

#[test]
#[ignore = "requires a GPU adapter; retouch refuses what it cannot do"]
fn retouch_stops_when_cancelled_and_refuses_other_formats() {
    let _guard = gpu_test_guard();
    let processor = processor();
    let input = photo(40, 30);
    let texture = texture(&processor, &input);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        processor.apply(&texture, &spots(), &cancelled),
        Err(GpuPreviewError::Cancelled)
    ));
    let untouched = rgb_of_rgba(&readback(&processor, &texture));
    assert_eq!(untouched, input.data());

    let rgba8 = processor.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: texture.size(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    assert!(matches!(
        processor.apply(&rgba8, &spots(), &CancellationToken::new()),
        Err(GpuPreviewError::InvalidInput { .. })
    ));
}

#[test]
#[ignore = "requires a GPU adapter; retouch over the budget is a routing answer"]
fn retouch_over_the_budget_is_left_to_the_cpu() {
    let _guard = gpu_test_guard();
    let mut processor = processor();
    processor.budget = processor.budget.with_limit(1024);
    let input = photo(97, 61);
    let texture = texture(&processor, &input);
    let error = processor
        .apply(&texture, &spots(), &CancellationToken::new())
        .expect_err("the windows need more than 1 KiB");
    assert!(error.is_routing(), "{error}");
    assert_eq!(rgb_of_rgba(&readback(&processor, &texture)), input.data());
}
