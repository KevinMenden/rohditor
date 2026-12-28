//! Export with resize and/or output sharpening, in bounded bands of output
//! rows (`staged_output.wgsl` documents the passes).
//!
//! Resize reduces the developed linear image with the CPU's exact area plan;
//! sharpening blurs transfer-encoded luma, so a band also holds the blur
//! radius of rows around the ones it writes. Reading never goes back to an
//! earlier band, and nothing larger than a band is allocated.
use super::*;
use rohditor_core::AreaReductionPlan;
use rohditor_detail::{OutputSharpen, gaussian_kernel};

use crate::spatial::reduction::{plan_table_bytes, source_rows_for_band};

/// Pass codes of `staged_output.wgsl`.
mod mode {
    pub const REDUCE_HORIZONTAL: u32 = 0;
    pub const REDUCE_VERTICAL: u32 = 1;
    pub const ENCODE: u32 = 2;
    pub const LUMA: u32 = 3;
    pub const BLUR_HORIZONTAL: u32 = 4;
    pub const SHARPEN: u32 = 5;
    pub const QUANTIZE: u32 = 6;
}

/// One pass over `domain` (columns, rows) of its band.
struct Pass {
    mode: u32,
    domain: (u32, u32),
    source_rows: (u32, u32),
}

impl Pass {
    /// The cropped-image rows this pass develops, if it is the band's first pass.
    const fn developed_rows(&self, band: BandRows) -> (u32, u32) {
        if self.mode == mode::REDUCE_HORIZONTAL {
            self.source_rows
        } else {
            band.held
        }
    }
}

/// The rows of one band: the ones written (`core`) and the ones held.
#[derive(Debug, Clone, Copy, PartialEq)]
struct BandRows {
    core: (u32, u32),
    held: (u32, u32),
}

impl BandRows {
    /// `core_first..core_first + core_rows` of an image `height` rows tall,
    /// extended by `radius` rows on each side where the image has them.
    fn new(core_first: u32, core_rows: u32, radius: u32, height: u32) -> Self {
        let first = core_first.saturating_sub(radius);
        let end = (core_first + core_rows + radius).min(height);
        Self {
            core: (core_first, core_rows),
            held: (first, end - first),
        }
    }
}

/// The passes of one band, in order.
fn band_passes(
    width: u32,
    band: BandRows,
    plan: Option<&AreaReductionPlan>,
    sharpening: bool,
) -> Result<Vec<Pass>, GpuPreviewError> {
    let mut passes = Vec::new();
    let pass = |mode, rows| Pass {
        mode,
        domain: (width, rows),
        source_rows: (0, 0),
    };
    if let Some(plan) = plan {
        let (first, count) =
            source_rows_for_band(plan.vertical(), band.held.0 as usize, band.held.1 as usize)?;
        passes.push(Pass {
            mode: mode::REDUCE_HORIZONTAL,
            domain: (width, count as u32),
            source_rows: (first as u32, count as u32),
        });
        passes.push(Pass {
            mode: mode::REDUCE_VERTICAL,
            domain: (width, band.held.1),
            source_rows: (first as u32, count as u32),
        });
    } else {
        passes.push(pass(mode::ENCODE, band.held.1));
    }
    if sharpening {
        passes.push(pass(mode::LUMA, band.held.1));
        passes.push(pass(mode::BLUR_HORIZONTAL, band.held.1));
        passes.push(pass(mode::SHARPEN, band.core.1));
    } else {
        passes.push(pass(mode::QUANTIZE, band.core.1));
    }
    Ok(passes)
}

/// The sizes of a staged export: what each band holds, and the buffers for it.
struct StagedPlan {
    /// Of the exported image.
    size: (u32, u32),
    /// Without one, the export is only sharpened.
    area: Option<AreaReductionPlan>,
    /// The settings and the blur kernel.
    sharpen: Option<(OutputSharpen, Vec<f32>)>,
    /// Rows of the blur around the ones a band writes.
    radius: u32,
    /// The most rows of the cropped image that one band develops.
    developed_rows: u32,
    // One buffer holds the reduction scratch, the encoded band and the
    // sharpening planes (see `staged_output.wgsl`).
    scratch_elements: u64,
    encoded_elements: u64,
    planes_elements: u64,
    table_bytes: u64,
}

impl StagedPlan {
    fn new(
        cropped: (usize, usize),
        target: (usize, usize),
        sharpening: Option<OutputSharpening>,
    ) -> Result<Self, GpuPreviewError> {
        let area = (target != cropped)
            .then(|| AreaReductionPlan::new(cropped.0, cropped.1, target.0, target.1))
            .transpose()
            .map_err(input_error)?;
        let sharpen = sharpening.map(|preset| {
            let params = preset.params();
            (params, gaussian_kernel(params.sigma))
        });
        let kernel_len = (sharpen.as_ref()).map_or(0, |(_, kernel)| kernel.len());
        let radius = (kernel_len / 2) as u32;
        let size = (target.0 as u32, target.1 as u32);

        let held_rows = BAND_ROWS + 2 * radius;
        let mut scratch_rows = 1;
        if let Some(area) = &area {
            for first in (0..size.1).step_by(BAND_ROWS as usize) {
                let band = BandRows::new(first, BAND_ROWS.min(size.1 - first), radius, size.1);
                let (_, count) = source_rows_for_band(
                    area.vertical(),
                    band.held.0 as usize,
                    band.held.1 as usize,
                )?;
                scratch_rows = scratch_rows.max(count as u64);
            }
        }
        let pixels = |rows: u64| u64::from(size.0) * rows;
        Ok(Self {
            size,
            radius,
            // The reduction reads `scratch_rows` of them, otherwise a band's rows are cropped rows.
            developed_rows: if area.is_some() {
                scratch_rows as u32
            } else {
                held_rows
            },
            scratch_elements: if area.is_some() {
                pixels(scratch_rows) * 3
            } else {
                0
            },
            encoded_elements: pixels(u64::from(held_rows)) * 3,
            planes_elements: if sharpen.is_some() {
                pixels(u64::from(held_rows)) * 2
            } else {
                0
            },
            table_bytes: area.as_ref().map_or(Ok(0), plan_table_bytes)? + 4 * kernel_len as u64,
            area,
            sharpen,
        })
    }

    const fn work_bytes(&self) -> u64 {
        (self.scratch_elements + self.encoded_elements + self.planes_elements) * 4
    }

    fn band_bytes(&self) -> u64 {
        u64::from(self.size.0) * u64::from(BAND_ROWS) * 12
    }

    /// All GPU memory the export allocates for itself.
    fn working_bytes(&self) -> u64 {
        self.work_bytes() + self.band_bytes() * 2 + self.table_bytes * 2 + 64 * 1024
    }

    fn check_limits(&self, limits: &wgpu::Limits) -> Result<(), GpuPreviewError> {
        let largest = self.work_bytes().max(self.band_bytes());
        if largest > limits.max_buffer_size
            || largest > limits.max_storage_buffer_binding_size
            || self.size.0.div_ceil(WORKGROUP_EDGE) > limits.max_compute_workgroups_per_dimension
        {
            return Err(GpuPreviewError::OverBudget {
                reason: "resized or sharpened export exceeds a buffer or dispatch limit".into(),
            });
        }
        Ok(())
    }
}

/// The buffers of a staged export, with the tables of its plan filled in.
struct StagedBuffers {
    work: wgpu::Buffer,
    output: wgpu::Buffer,
    staging: wgpu::Buffer,
    area_samples: wgpu::Buffer,
    area_weights: wgpu::Buffer,
    offsets: Offsets,
}

impl StagedBuffers {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, plan: &StagedPlan) -> Self {
        let storage = |label, size: u64, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size.max(16),
                usage: wgpu::BufferUsages::STORAGE | usage,
                mapped_at_creation: false,
            })
        };
        let tables = Tables::new(
            plan.area.as_ref(),
            (plan.sharpen.as_ref()).map(|(_, kernel)| kernel.as_slice()),
        );
        let area_samples = storage(
            "staged export area samples",
            16 * tables.samples.len() as u64,
            wgpu::BufferUsages::COPY_DST,
        );
        let area_weights = storage(
            "staged export area weights",
            4 * tables.weights.len() as u64,
            wgpu::BufferUsages::COPY_DST,
        );
        queue.write_buffer(&area_samples, 0, bytemuck::cast_slice(&tables.samples));
        queue.write_buffer(&area_weights, 0, bytemuck::cast_slice(&tables.weights));
        Self {
            work: storage(
                "staged export work",
                plan.work_bytes(),
                wgpu::BufferUsages::empty(),
            ),
            output: storage(
                "staged export integer band",
                plan.band_bytes(),
                wgpu::BufferUsages::COPY_SRC,
            ),
            staging: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("staged export band readback"),
                size: plan.band_bytes(),
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            area_samples,
            area_weights,
            offsets: Offsets {
                encoded: plan.scratch_elements as u32,
                planes: (plan.scratch_elements + plan.encoded_elements) as u32,
                vertical_samples: tables.vertical_samples,
                vertical_weights: tables.vertical_weights,
                gaussian: tables.gaussian,
            },
        }
    }
}

impl GpuExportProcessor {
    /// Resize the cropped photo of `pass` to `target` and/or sharpen it, entirely on the GPU.
    pub(super) fn render_staged(
        &self,
        pass: &ResidentPass<'_>,
        target: (usize, usize),
    ) -> Result<GpuExportResult<BandImage>, GpuPreviewError> {
        let device = &self.processor.device;
        let queue = &self.processor.queue;
        self.processor
            .capabilities
            .validate_dimensions(target.0, target.1)?;
        let cropped = pass.geometry.output_dimensions();
        let plan = StagedPlan::new(cropped, target, pass.output.sharpening)?;
        let mut coverage = pass.coverage(device, plan.developed_rows)?;
        plan.check_limits(&device.limits())?;
        let working_bytes = plan.working_bytes();
        let memory = pass.check_memory(target, working_bytes, plan.band_bytes(), &coverage)?;
        let _reservation = crate::memory::Reservation::try_new(working_bytes, MEMORY_BUDGET)?;
        let buffers = StagedBuffers::new(device, queue, &plan);
        let shared = self.shared_bindings(&self.staged_pipeline, pass, &coverage);
        let layout = self.staged_pipeline.get_bind_group_layout(1);

        let started = Instant::now();
        let image = self.read_bands(
            pass,
            target,
            &buffers.output,
            &buffers.staging,
            |encoder, first, rows, maximum| {
                let band = BandRows::new(first, rows, plan.radius, plan.size.1);
                let passes = band_passes(
                    plan.size.0,
                    band,
                    plan.area.as_ref(),
                    plan.sharpen.is_some(),
                )?;
                // Only the first pass develops pixels; it runs on these rows.
                let (first_developed, developed) = passes[0].developed_rows(band);
                coverage.write_rows(
                    queue,
                    &self.processor.parameters,
                    first_developed,
                    developed,
                );
                let words = |stage: &Pass| {
                    stage_words(
                        stage,
                        &plan,
                        band,
                        maximum,
                        pass.output.dithering,
                        buffers.offsets,
                    )
                };
                let words: Vec<_> = passes.iter().map(words).collect();
                self.record_band(encoder, &passes, &words, &layout, &buffers, &shared);
                Ok(())
            },
        )?;
        self.finish_export(
            pass,
            (image, target),
            started,
            &shared.camera,
            &coverage,
            memory,
        )
    }

    /// Record the `passes` of one band, each with its `ExportStage` uniform from `words`.
    fn record_band(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        passes: &[Pass],
        words: &[[u32; 20]],
        layout: &wgpu::BindGroupLayout,
        buffers: &StagedBuffers,
        shared: &resident::SharedBindings,
    ) {
        let device = &self.processor.device;
        // Each pass has its own parameters; they are all written
        // before this band's submission.
        let group = |words: &[u32; 20]| {
            let uniform = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("staged export pass parameters"),
                size: 80,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            (self.processor.queue).write_buffer(&uniform, 0, bytemuck::cast_slice(words));
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("staged export pass bindings"),
                layout,
                entries: &[
                    entry(7, &buffers.work),
                    entry(8, &buffers.area_samples),
                    entry(9, &uniform),
                    entry(10, &buffers.area_weights),
                    entry(11, &buffers.output),
                ],
            })
        };
        let groups: Vec<wgpu::BindGroup> = words.iter().map(group).collect();
        let mut compute = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("staged export band"),
            timestamp_writes: None,
        });
        compute.set_pipeline(&self.staged_pipeline);
        compute.set_bind_group(0, &shared.color, &[]);
        compute.set_bind_group(2, &shared.camera.group, &[]);
        for (pass, group) in passes.iter().zip(&groups) {
            compute.set_bind_group(1, group, &[]);
            compute.dispatch_workgroups(
                pass.domain.0.div_ceil(WORKGROUP_EDGE),
                pass.domain.1.div_ceil(WORKGROUP_EDGE),
                1,
            );
        }
    }
}

fn entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}

/// The `ExportStage` uniform of `staged_output.wgsl` for one pass.
fn stage_words(
    pass: &Pass,
    plan: &StagedPlan,
    band: BandRows,
    maximum: u32,
    dithering: DitherMode,
    offsets: Offsets,
) -> [u32; 20] {
    let sharpen = plan.sharpen.as_ref().map(|(params, _)| *params);
    let params = sharpen.unwrap_or(OutputSharpen {
        sigma: 1.0,
        amount: 0.0,
        threshold: 0.0,
        overshoot: 0.0,
    });
    [
        pass.mode,
        plan.size.0,
        plan.size.1,
        band.held.0,
        band.held.1,
        band.core.0,
        band.core.1,
        plan.radius,
        pass.source_rows.0,
        pass.source_rows.1,
        maximum,
        u32::from(dithering == DitherMode::Ordered8x8),
        params.amount.to_bits(),
        params.threshold.to_bits(),
        params.overshoot.to_bits(),
        offsets.vertical_samples,
        offsets.encoded,
        offsets.planes,
        offsets.vertical_weights,
        offsets.gaussian,
    ]
}

/// Element offsets into the shared buffers (see `staged_output.wgsl`).
#[derive(Debug, Clone, Copy)]
struct Offsets {
    encoded: u32,
    planes: u32,
    vertical_samples: u32,
    vertical_weights: u32,
    gaussian: u32,
}

/// The area tables (horizontal, then vertical) and the Gaussian kernel, packed
/// into one samples array and one weights array.
struct Tables {
    samples: Vec<[u32; 4]>,
    weights: Vec<f32>,
    vertical_samples: u32,
    vertical_weights: u32,
    gaussian: u32,
}

impl Tables {
    fn new(plan: Option<&AreaReductionPlan>, kernel: Option<&[f32]>) -> Self {
        let mut samples = Vec::new();
        let mut weights = Vec::new();
        let (mut vertical_samples, mut vertical_weights) = (0, 0);
        if let Some(plan) = plan {
            for (index, axis) in [plan.horizontal(), plan.vertical()].into_iter().enumerate() {
                if index == 1 {
                    vertical_samples = samples.len() as u32;
                    vertical_weights = weights.len() as u32;
                }
                samples.extend(axis.samples().iter().map(|sample| {
                    [
                        sample.first() as u32,
                        sample.weight_offset() as u32,
                        sample.weight_count() as u32,
                        0,
                    ]
                }));
                weights.extend_from_slice(axis.weights());
            }
        }
        let gaussian = weights.len() as u32;
        weights.extend_from_slice(kernel.unwrap_or(&[]));
        // Buffers are never empty.
        if samples.is_empty() {
            samples.push([0; 4]);
        }
        if weights.is_empty() {
            weights.push(0.0);
        }
        Self {
            samples,
            weights,
            vertical_samples,
            vertical_weights,
            gaussian,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn bands_extend_by_the_blur_radius_only_inside_the_image() {
        // A band in the middle holds `radius` rows on each side.
        assert_eq!(BandRows::new(64, 64, 3, 200).held, (61, 70));
        // The first and last bands are clipped by the image.
        assert_eq!(BandRows::new(0, 64, 3, 200).held, (0, 67));
        assert_eq!(BandRows::new(192, 8, 3, 200).held, (189, 11));
        // Without sharpening a band holds exactly the rows it writes.
        assert_eq!(BandRows::new(64, 64, 0, 200).held, (64, 64));
    }

    #[test]
    fn passes_follow_resize_then_sharpen_or_quantize() {
        let band = BandRows::new(0, 4, 0, 4);
        let modes = |plan: Option<&AreaReductionPlan>, sharpening| -> Vec<u32> {
            band_passes(8, band, plan, sharpening)
                .unwrap()
                .iter()
                .map(|pass| pass.mode)
                .collect()
        };
        let plan = AreaReductionPlan::new(16, 8, 8, 4).unwrap();
        assert_eq!(modes(None, false), [mode::ENCODE, mode::QUANTIZE]);
        assert_eq!(
            modes(Some(&plan), false),
            [
                mode::REDUCE_HORIZONTAL,
                mode::REDUCE_VERTICAL,
                mode::QUANTIZE
            ]
        );
        assert_eq!(
            modes(None, true),
            [
                mode::ENCODE,
                mode::LUMA,
                mode::BLUR_HORIZONTAL,
                mode::SHARPEN
            ]
        );
    }
}
