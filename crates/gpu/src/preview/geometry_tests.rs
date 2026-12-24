//! The shaders' geometry seam (`developed_point`, `sample_base`) against the CPU sampler for
//! fractional homographies, which no recipe produces yet: straighten and perspective will.

use rohditor_image::{Homography, resample};
use wgpu::util::DeviceExt;

use super::super::parameters::{PARAMETER_WORDS, TO_DEVELOPED_WORD};
use crate::test_support::Comparison;
use crate::test_support::tolerances::GEOMETRY_RESAMPLE;

const WIDTH: u32 = 9;
const HEIGHT: u32 = 7;

/// Samples `sample_base(developed_point(output))` for a list of output pixels.
const ENTRY: &str = "
@group(1) @binding(0) var<storage, read> outputs: array<vec2<u32>>;
@group(1) @binding(1) var<storage, read_write> samples: array<vec4<f32>>;

@compute @workgroup_size(1, 1, 1)
fn sample_developed_points(@builtin(global_invocation_id) invocation: vec3<u32>) {
    samples[invocation.x] = vec4<f32>(sample_base(developed_point(outputs[invocation.x])), 1.0);
}
";

/// An asymmetric, smooth-but-not-linear base so a wrong tap, weight or clamp shows.
fn base() -> Vec<f32> {
    (0..HEIGHT)
        .flat_map(|y| {
            (0..WIDTH).flat_map(move |x| {
                let (x, y) = (x as f32, y as f32);
                [
                    0.1 + 0.05 * x + 0.02 * y * y,
                    (0.7 * x).sin() * 0.3 + 0.5,
                    0.9 - 0.04 * x * y,
                    1.0,
                ]
            })
        })
        .collect()
}

fn gpu_samples(homography: Homography, outputs: &[[u32; 2]]) -> Vec<[f32; 3]> {
    let adapter = crate::request_hardware_adapter().expect("GPU adapter");
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("device");
    let source = concat!(
        include_str!("../preview.wgsl"),
        "\n",
        include_str!("../color_adjustments.wgsl"),
        "\n",
        include_str!("../lut/lut.wgsl"),
        "\n",
        include_str!("../masks/masks.wgsl"),
        "\n",
    )
    .to_owned()
        + ENTRY;
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("geometry seam test"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("geometry seam test"),
        layout: None,
        module: &shader,
        entry_point: Some("sample_developed_points"),
        compilation_options: Default::default(),
        cache: None,
    });
    let texture = device.create_texture_with_data(
        &queue,
        &wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        bytemuck::cast_slice(&base()),
    );
    // Only the source size and the homography rows are read by the seam.
    let mut words = [0_u32; PARAMETER_WORDS];
    words[13] = WIDTH;
    words[14] = HEIGHT;
    for (row_index, row) in homography.rows().into_iter().enumerate() {
        for (column, value) in row.into_iter().enumerate() {
            words[TO_DEVELOPED_WORD + row_index * 4 + column] = (value as f32).to_bits();
        }
    }
    let parameters = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&words),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let output_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(outputs),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let bytes = (outputs.len() * 4 * size_of::<f32>()) as u64;
    let samples = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: bytes,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: bytes,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let group_zero = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: parameters.as_entire_binding(),
            },
        ],
    });
    let group_one = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(1),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: output_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: samples.as_entire_binding(),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group_zero, &[]);
        pass.set_bind_group(1, &group_one, &[]);
        pass.dispatch_workgroups(outputs.len() as u32, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&samples, 0, &readback, 0, bytes);
    queue.submit([encoder.finish()]);
    readback.slice(..).map_async(wgpu::MapMode::Read, |result| {
        result.expect("buffer is mapped")
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("device is polled");
    let mapped = readback
        .slice(..)
        .get_mapped_range()
        .expect("buffer is mapped");
    bytemuck::cast_slice::<u8, [f32; 4]>(&mapped)
        .iter()
        .map(|sample| [sample[0], sample[1], sample[2]])
        .collect()
}

#[test]
#[ignore = "requires a GPU adapter"]
fn fractional_homographies_sample_like_the_cpu_reference() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let rgba = base();
    let rgb: Vec<f32> = rgba
        .chunks(4)
        .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
        .collect();
    let (sin, cos) = 7.0_f64.to_radians().sin_cos();
    let cases = [
        // A slight rotation about the centre: every tap is fractional, and the corners'
        // footprints reach past the border, so the clamp is exercised too.
        Homography::from_rows([
            [cos, -sin, 4.0 - 4.0 * cos + 3.0 * sin],
            [sin, cos, 3.0 - 4.0 * sin - 3.0 * cos],
            [0.0, 0.0, 1.0],
        ]),
        // A perspective map, which divides by a w other than one.
        Homography::from_rows([[0.9, 0.05, 0.3], [-0.04, 0.95, 0.2], [0.01, -0.006, 1.0]]),
        // A half-pixel shift, and a whole-pixel one that takes the direct path.
        Homography::translation(0.5, 0.25),
        Homography::translation(1.0, 2.0),
    ];
    let outputs: Vec<[u32; 2]> = (0..HEIGHT - 2)
        .flat_map(|y| (0..WIDTH - 1).map(move |x| [x, y]))
        .collect();
    for homography in cases {
        let gpu: Vec<f32> = gpu_samples(homography, &outputs)
            .into_iter()
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
            .collect();
        let cpu: Vec<f32> = outputs
            .iter()
            .flat_map(|output| {
                let point = homography.apply((f64::from(output[0]), f64::from(output[1])));
                resample::sample_rgb(&rgb, WIDTH as usize * 3, 9, 7, point)
            })
            .collect();
        Comparison::new(&gpu, &cpu, GEOMETRY_RESAMPLE.measure)
            .located(WIDTH as usize - 1, 3)
            .assert_within(format!("resample {homography:?}"), &GEOMETRY_RESAMPLE);
    }
}
