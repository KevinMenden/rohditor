//! Export at the size of the cropped photo, without output sharpening: one shader pass per band
//! (`spatial_output.wgsl`).

use super::*;

impl GpuExportProcessor {
    pub(super) fn render_direct(
        &self,
        pass: &ResidentPass<'_>,
    ) -> Result<GpuExportResult<BandImage>, GpuPreviewError> {
        let device = &self.processor.device;
        let queue = &self.processor.queue;
        let size = pass.geometry.output_dimensions();
        let mut coverage = pass.coverage(device, BAND_ROWS)?;
        let band_bytes = size.0 as u64 * u64::from(BAND_ROWS) * 12;
        let working_bytes = band_bytes.saturating_mul(2).saturating_add(64 * 1024);
        let memory = pass.check_memory(size, working_bytes, band_bytes, &coverage)?;
        let _reservation = crate::memory::Reservation::try_new(working_bytes, MEMORY_BUDGET)?;
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("resident spatial export integer band"),
            size: band_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("resident spatial export band readback"),
            size: band_bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let band_parameters = crate::memory::initialized_buffer(
            device,
            queue,
            &wgpu::util::BufferInitDescriptor {
                label: Some("resident spatial export band parameters"),
                contents: &[0; 16],
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            },
        );
        let shared = self.shared_bindings(&self.spatial_pipeline, pass, &coverage);
        let output_bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("resident export output bindings"),
            layout: &self.spatial_pipeline.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: output.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: band_parameters.as_entire_binding(),
                },
            ],
        });
        let started = Instant::now();
        let image = self.read_bands(
            pass,
            size,
            &output,
            &staging,
            |encoder, first, rows, maximum| {
                let words = [
                    first,
                    rows,
                    maximum,
                    u32::from(pass.output.dithering == DitherMode::Ordered8x8),
                ];
                queue.write_buffer(&band_parameters, 0, bytemuck::cast_slice(&words));
                coverage.write_rows(queue, &self.processor.parameters, first, rows);
                let mut compute = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("rohditor export color band"),
                    timestamp_writes: None,
                });
                compute.set_pipeline(&self.spatial_pipeline);
                compute.set_bind_group(0, &shared.color, &[]);
                compute.set_bind_group(1, &output_bindings, &[]);
                compute.set_bind_group(2, &shared.camera.group, &[]);
                compute.dispatch_workgroups(
                    (size.0 as u32).div_ceil(WORKGROUP_EDGE),
                    rows.div_ceil(WORKGROUP_EDGE),
                    1,
                );
                Ok(())
            },
        )?;
        self.finish_export(
            pass,
            (image, size),
            started,
            &shared.camera,
            &coverage,
            memory,
        )
    }
}
