//! Passes that write one rectangular region of the optics output as interleaved RGB
//! (`bake_region.wgsl`, `working_space.wgsl`), the way full-resolution planes are baked tile by
//! tile.

use rohditor_core::{CancellationToken, OpticsExecution};

use super::GpuSpatialProcessor;
use super::reduction::{pack_optics_parameters, read_failure};
use super::source::ResidentCameraPlanes;
use crate::GpuPreviewError;
use crate::memory::initialized_buffer;

/// A region pipeline bound to the planes and optics it reads.
pub(super) struct RegionPass<'a> {
    pipeline: &'a wgpu::ComputePipeline,
    /// Group 0: what the pipeline needs besides the source.
    parameters: &'a wgpu::BindGroup,
    source: wgpu::BindGroup,
    /// Raised by the shader on an invalid optics footprint or sample.
    failure: wgpu::Buffer,
}

impl GpuSpatialProcessor {
    pub(super) fn region_pass<'a>(
        &self,
        pipeline: &'a wgpu::ComputePipeline,
        parameters: &'a wgpu::BindGroup,
        planes: &ResidentCameraPlanes,
        optics: Option<&OpticsExecution>,
    ) -> RegionPass<'a> {
        let buffer = |label, contents: &[u8], usage| {
            initialized_buffer(
                &self.device,
                &self.queue,
                &wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents,
                    usage,
                },
            )
        };
        let optics = buffer(
            "region optics parameters",
            bytemuck::cast_slice(&pack_optics_parameters(&planes.layout, optics)),
            wgpu::BufferUsages::UNIFORM,
        );
        let failure = buffer(
            "region failure flag",
            &[0; 4],
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        let [red, green, blue] = planes.sampled_entries();
        let source = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("region resident source and optics"),
            layout: &pipeline.get_bind_group_layout(2),
            entries: &[
                red,
                green,
                blue,
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: optics.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: failure.as_entire_binding(),
                },
            ],
        });
        RegionPass {
            pipeline,
            parameters,
            source,
            failure,
        }
    }

    /// Record `region` (`x, y, width, height`) of `pass` at the start of `rgb`.
    pub(super) fn encode_region(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pass: &RegionPass<'_>,
        rgb: &wgpu::Buffer,
        region: [usize; 4],
    ) {
        let words = region.map(|value| value as u32);
        let uniform = initialized_buffer(
            &self.device,
            &self.queue,
            &wgpu::util::BufferInitDescriptor {
                label: Some("optics region"),
                contents: bytemuck::cast_slice(&words),
                usage: wgpu::BufferUsages::UNIFORM,
            },
        );
        let output = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("optics region output"),
            layout: &pass.pipeline.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: rgb.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        let mut compute = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("optics output of a region"),
            timestamp_writes: None,
        });
        compute.set_pipeline(pass.pipeline);
        compute.set_bind_group(0, pass.parameters, &[]);
        compute.set_bind_group(1, &output, &[]);
        compute.set_bind_group(2, &pass.source, &[]);
        compute.dispatch_workgroups(words[2].div_ceil(8), words[3].div_ceil(8), 1);
    }

    /// Fail if a region of `pass` raised the failure flag.
    pub(super) fn check_region_failure(
        &self,
        pass: &RegionPass<'_>,
        cancellation: &CancellationToken,
    ) -> Result<(), GpuPreviewError> {
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("region failure readback"),
            size: 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("region validation readback"),
            });
        encoder.copy_buffer_to_buffer(&pass.failure, 0, &staging, 0, 4);
        self.queue.submit([encoder.finish()]);
        self.wait(cancellation)?;
        read_failure(&self.device, &staging, cancellation)
    }
}
