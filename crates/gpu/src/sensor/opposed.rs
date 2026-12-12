//! Resident GPU execution of Opposed highlight handling (issue #34).
//!
//! The CPU algorithm (`rohditor-highlight`) has three steps: per-cell
//! summaries, a region step (connected-component labelling of clipped cells
//! plus robust border statistics), and a per-site estimate. The first and
//! last are data-parallel and run here. The region step is sequential and
//! works on the quarter-resolution cell grid, so the grid is downloaded, the
//! CPU computes the labels and border corrections with the exact CPU code
//! ([`rohditor_highlight::opposed_region_tables`]), and uploads them again.
//! The cell means are computed with the CPU's arithmetic, so the region
//! step sees bit-identical evidence.

use std::time::Instant;

use rohditor_core::{CancellationToken, HighlightDiagnostics, HighlightExecution, OpposedStats};
use rohditor_highlight::{
    ChannelDetectionLevels, OPPOSED_SLOTS_PER_REGION, OpposedCellGrid, OpposedOptions,
    OpposedRegionTables,
};

use super::highlight::{
    GpuHighlightedMosaic, HighlightMetrics, read_staging_words, validate_counter_range,
};
use super::normalize::{
    GpuNormalizedMosaic, GpuSensorProcessor, WORKGROUP_EDGE, bayer_pattern_code, check_cancel,
    invalid, output_usage,
};
use super::resources::MosaicLayout;
use crate::{GpuPreviewError, memory::Reservation};

// The shader mirrors this exact numerical contract; a version bump means
// `opposed.wgsl` has to be revisited before this compiles again.
const _: () = assert!(rohditor_highlight::OPPOSED_ALGORITHM_VERSION == 4);

const PARAMETER_WORDS: usize = 24;
const PARAMETER_BYTES: u64 = (PARAMETER_WORDS * std::mem::size_of::<u32>()) as u64;
const COUNTER_WORDS: usize = 12;
const COUNTER_BYTES: u64 = (COUNTER_WORDS * std::mem::size_of::<u32>()) as u64;
/// One `Cell` in `opposed.wgsl`: three f32 means and the u32 flags.
const CELL_BYTES: u64 = 16;
/// One correction entry: offset, log ratio, has value, has ratio.
const CORRECTION_BYTES: u64 = 16;

/// Compute pipelines for the two GPU passes of Opposed.
pub(super) struct OpposedPipelines {
    summarize_cells: wgpu::ComputePipeline,
    reconstruct: wgpu::ComputePipeline,
}

impl OpposedPipelines {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("RAW Opposed highlight shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("opposed.wgsl").into()),
        });
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self {
            summarize_cells: pipeline("summarize_cells"),
            reconstruct: pipeline("reconstruct"),
        }
    }
}

/// Crop and cell geometry shared by both passes.
#[derive(Clone, Copy)]
struct Geometry {
    layout: MosaicLayout,
    pattern: u32,
    cell_width: u32,
    cell_height: u32,
}

impl Geometry {
    fn cells(self) -> u64 {
        u64::from(self.cell_width) * u64::from(self.cell_height)
    }
}

/// The tile written by one reconstruction dispatch.
#[derive(Clone, Copy, Default)]
struct Tile {
    left: u32,
    top: u32,
    layer: u32,
    width: u32,
    height: u32,
}

impl GpuSensorProcessor {
    pub(super) fn opposed(
        &self,
        normalized: GpuNormalizedMosaic,
        options: OpposedOptions,
        cancellation: &CancellationToken,
    ) -> Result<(GpuHighlightedMosaic, HighlightDiagnostics, HighlightMetrics), GpuPreviewError>
    {
        validate_levels(options)?;
        validate_counter_range(normalized.layout)?;
        let scopes = crate::error_scopes::ErrorScopes::push(&self.device);
        let result = self.opposed_inner(normalized, options, cancellation);
        let gpu_error = scopes.finish();
        check_cancel(cancellation)?;
        if let Some(error) = gpu_error {
            return Err(invalid(&error.to_string()));
        }
        result
    }

    fn opposed_inner(
        &self,
        normalized: GpuNormalizedMosaic,
        options: OpposedOptions,
        cancellation: &CancellationToken,
    ) -> Result<(GpuHighlightedMosaic, HighlightDiagnostics, HighlightMetrics), GpuPreviewError>
    {
        check_cancel(cancellation)?;
        let layout = normalized.layout;
        let geometry = Geometry {
            layout,
            pattern: bayer_pattern_code(normalized.contract.crop().pattern()) as u32,
            cell_width: layout.width.div_ceil(2),
            cell_height: layout.height.div_ceil(2),
        };
        let cell_bytes = self.validate_cell_grid(geometry)?;
        // Everything but the correction table, which is sized by the region
        // count and reserved once that is known. The input stays resident.
        let transient_bytes = [
            cell_bytes,
            cell_bytes, // staging copy of the grid
            geometry.cells() * 4,
            COUNTER_BYTES * 2,
            PARAMETER_BYTES,
        ]
        .into_iter()
        .try_fold(0_u64, u64::checked_add)
        .ok_or_else(|| invalid("GPU Opposed allocation estimate overflowed"))?;
        let estimated_gpu_bytes = layout.additional_mosaic_peak_bytes(transient_bytes)?;
        let mut memory = Reservation::try_new(estimated_gpu_bytes, self.budget)?;
        let started = Instant::now();
        let mut metrics = HighlightMetrics {
            estimated_gpu_bytes,
            ..HighlightMetrics::default()
        };

        let input_view = mosaic_array_view(&normalized._texture, layout, "normalized RAW mosaic");
        let counters = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU Opposed diagnostics"),
            size: COUNTER_BYTES,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let parameters = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU Opposed parameters"),
            size: PARAMETER_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cells = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU Opposed cell grid"),
            size: cell_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        // Pass 1: cell summaries and suspected-site counts.
        let words = parameter_words(geometry, options, Tile::default());
        self.queue
            .write_buffer(&parameters, 0, bytemuck::cast_slice(&words));
        let processing_started = Instant::now();
        self.summarize_cells(geometry, &input_view, &counters, &parameters, &cells);
        let validation = self.read_counters(&counters, cancellation)?;
        metrics.processing += processing_started.elapsed();
        metrics.submissions += 2;
        metrics.diagnostic_readback_bytes += COUNTER_BYTES;
        if validation[4] != 0 {
            return Err(invalid(
                "GPU Opposed received a non-finite normalized sample",
            ));
        }
        let mut stats = OpposedStats {
            suspected_clipped_sites: validation[0] as usize,
            suspected_by_channel: [
                validation[1] as usize,
                validation[2] as usize,
                validation[3] as usize,
            ],
            ..OpposedStats::default()
        };
        if stats.suspected_clipped_sites == 0 {
            // Like the CPU: nothing to reconstruct, so the input is the
            // result and keeps its own reservation.
            drop(memory);
            return Ok(publish_input(normalized, options, stats, metrics, started));
        }

        // Region step on the CPU, from the downloaded cell grid.
        let grid = self.download_cell_grid(geometry, &cells, cancellation)?;
        metrics.submissions += 1;
        metrics.diagnostic_readback_bytes += cell_bytes;
        let detection_levels = options.detection_levels;
        let tables = rohditor_highlight::opposed_region_tables(grid, detection_levels, &|| {
            cancellation.is_cancelled()
        })
        .map_err(highlight_error)?;
        let table = correction_entries(&tables, &self.device.limits())?;
        let table_memory =
            Reservation::try_new(table.len() as u64 * CORRECTION_BYTES, self.budget)?;
        let labels = crate::memory::initialized_buffer(
            &self.device,
            &self.queue,
            &wgpu::util::BufferInitDescriptor {
                label: Some("GPU Opposed region labels"),
                contents: bytemuck::cast_slice(&tables.labels),
                usage: wgpu::BufferUsages::STORAGE,
            },
        );
        let corrections = crate::memory::initialized_buffer(
            &self.device,
            &self.queue,
            &wgpu::util::BufferInitDescriptor {
                label: Some("GPU Opposed border corrections"),
                contents: bytemuck::cast_slice(&table),
                usage: wgpu::BufferUsages::STORAGE,
            },
        );
        drop(tables);

        // Pass 2: per-site reconstruction, one bounded tile at a time.
        let output = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("resident Opposed-completed RAW mosaic"),
            size: wgpu::Extent3d {
                width: layout.tile_width,
                height: layout.tile_height,
                depth_or_array_layers: layout.layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: output_usage(),
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let output_view = mosaic_array_view(&output, layout, "Opposed-completed RAW mosaic");
        let bindings = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GPU Opposed reconstruction bindings"),
            layout: &self.opposed_pipelines.reconstruct.get_bind_group_layout(0),
            entries: &[
                texture_entry(0, &input_view),
                buffer_entry(1, &counters),
                buffer_entry(2, &parameters),
                texture_entry(4, &output_view),
                buffer_entry(5, &cells),
                buffer_entry(6, &labels),
                buffer_entry(7, &corrections),
            ],
        });
        for tile in tiles(layout) {
            check_cancel(cancellation)?;
            let words = parameter_words(geometry, options, tile);
            self.queue
                .write_buffer(&parameters, 0, bytemuck::cast_slice(&words));
            let processing_started = Instant::now();
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("GPU Opposed reconstruction tile"),
                });
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("GPU Opposed reconstruction tile"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.opposed_pipelines.reconstruct);
                pass.set_bind_group(0, &bindings, &[]);
                pass.dispatch_workgroups(
                    tile.width.div_ceil(WORKGROUP_EDGE),
                    tile.height.div_ceil(WORKGROUP_EDGE),
                    1,
                );
            }
            self.queue.submit([encoder.finish()]);
            self.wait(cancellation)?;
            metrics.processing += processing_started.elapsed();
            metrics.tiles += 1;
            metrics.submissions += 1;
        }
        let reconstruction = self.read_counters(&counters, cancellation)?;
        metrics.submissions += 1;
        metrics.diagnostic_readback_bytes += COUNTER_BYTES;
        stats.reconstructed_sites = reconstruction[5] as usize;
        stats.changed_sites = reconstruction[6] as usize;
        stats.fallback_sites = reconstruction[7] as usize;
        stats.fully_unsupported_sites = reconstruction[8] as usize;
        stats.neutralised_sites = reconstruction[9] as usize;
        if stats.reconstructed_sites + stats.fallback_sites != stats.suspected_clipped_sites {
            return Err(invalid(
                "GPU Opposed diagnostics do not account for every suspected site",
            ));
        }

        // No submitted work uses the inputs after the waits above: release
        // them, then shrink the reservation to the resident output.
        drop(bindings);
        drop((corrections, labels, cells, parameters, counters));
        drop(table_memory);
        drop((output_view, input_view));
        let GpuNormalizedMosaic {
            _memory: input_memory,
            _texture: input_texture,
            layout: _,
            contract,
        } = normalized;
        drop(input_memory);
        drop(input_texture);
        memory.release_to(layout.resident_bytes);
        metrics.total = started.elapsed();
        metrics.resident_gpu_bytes = layout.resident_bytes;
        metrics.combined_gpu_reservations = crate::gpu_memory_reservations();
        Ok((
            GpuHighlightedMosaic {
                _memory: memory,
                _texture: output,
                layout,
                normalization: contract,
                execution: HighlightExecution::Opposed(options),
            },
            HighlightDiagnostics::Opposed(stats),
            metrics,
        ))
    }

    /// Bytes of the cell grid buffer, or `Unsupported` when the device cannot
    /// bind or dispatch it (the caller then stays on the CPU).
    fn validate_cell_grid(&self, geometry: Geometry) -> Result<u64, GpuPreviewError> {
        let limits = self.device.limits();
        let bytes = geometry
            .cells()
            .checked_mul(CELL_BYTES)
            .ok_or_else(|| invalid("GPU Opposed cell grid size overflowed"))?;
        let dispatch_edge =
            u64::from(limits.max_compute_workgroups_per_dimension) * u64::from(WORKGROUP_EDGE);
        if bytes > limits.max_buffer_size
            || bytes > limits.max_storage_buffer_binding_size
            || u64::from(geometry.cell_width) > dispatch_edge
            || u64::from(geometry.cell_height) > dispatch_edge
        {
            return Err(GpuPreviewError::Unsupported {
                reason: format!(
                    "GPU Opposed cell grid {}x{} exceeds the device's buffer or dispatch limits",
                    geometry.cell_width, geometry.cell_height
                ),
            });
        }
        Ok(bytes)
    }

    fn summarize_cells(
        &self,
        geometry: Geometry,
        input_view: &wgpu::TextureView,
        counters: &wgpu::Buffer,
        parameters: &wgpu::Buffer,
        cells: &wgpu::Buffer,
    ) {
        let bindings = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GPU Opposed cell bindings"),
            layout: &self
                .opposed_pipelines
                .summarize_cells
                .get_bind_group_layout(0),
            entries: &[
                texture_entry(0, input_view),
                buffer_entry(1, counters),
                buffer_entry(2, parameters),
                buffer_entry(3, cells),
            ],
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("GPU Opposed cell summaries"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("GPU Opposed cell summaries"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.opposed_pipelines.summarize_cells);
            pass.set_bind_group(0, &bindings, &[]);
            pass.dispatch_workgroups(
                geometry.cell_width.div_ceil(WORKGROUP_EDGE),
                geometry.cell_height.div_ceil(WORKGROUP_EDGE),
                1,
            );
        }
        self.queue.submit([encoder.finish()]);
    }

    /// Copy the counters to the host. Waits for all previously submitted work.
    fn read_counters(
        &self,
        counters: &wgpu::Buffer,
        cancellation: &CancellationToken,
    ) -> Result<[u32; COUNTER_WORDS], GpuPreviewError> {
        let mut words = [0_u32; COUNTER_WORDS];
        words.copy_from_slice(&self.read_buffer(counters, COUNTER_BYTES, cancellation)?);
        Ok(words)
    }

    fn download_cell_grid(
        &self,
        geometry: Geometry,
        cells: &wgpu::Buffer,
        cancellation: &CancellationToken,
    ) -> Result<OpposedCellGrid, GpuPreviewError> {
        let words = self.read_buffer(cells, cells.size(), cancellation)?;
        let count = words.len() / 4;
        let mut means = Vec::new();
        let mut flags = Vec::new();
        means
            .try_reserve_exact(count)
            .and_then(|()| flags.try_reserve_exact(count))
            .map_err(|_| GpuPreviewError::OverBudget {
                reason: "host memory for the GPU Opposed cell grid is unavailable".into(),
            })?;
        for cell in words.as_chunks::<4>().0 {
            means.push([
                f32::from_bits(cell[0]),
                f32::from_bits(cell[1]),
                f32::from_bits(cell[2]),
            ]);
            // Only six flag bits are ever set.
            flags.push(cell[3] as u8);
        }
        Ok(OpposedCellGrid {
            width: geometry.cell_width as usize,
            height: geometry.cell_height as usize,
            means,
            flags,
        })
    }

    fn read_buffer(
        &self,
        source: &wgpu::Buffer,
        size: u64,
        cancellation: &CancellationToken,
    ) -> Result<Vec<u32>, GpuPreviewError> {
        check_cancel(cancellation)?;
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU Opposed readback"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut copy = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("GPU Opposed readback copy"),
            });
        copy.copy_buffer_to_buffer(source, 0, &staging, 0, size);
        self.queue.submit([copy.finish()]);
        self.wait(cancellation)?;
        read_staging_words(&self.device, &staging, cancellation)
    }
}

/// The result when no site is suspected: the input itself, as on the CPU.
fn publish_input(
    normalized: GpuNormalizedMosaic,
    options: OpposedOptions,
    stats: OpposedStats,
    mut metrics: HighlightMetrics,
    started: Instant,
) -> (GpuHighlightedMosaic, HighlightDiagnostics, HighlightMetrics) {
    let GpuNormalizedMosaic {
        _memory,
        _texture,
        layout,
        contract,
    } = normalized;
    metrics.total = started.elapsed();
    metrics.resident_gpu_bytes = layout.resident_bytes;
    metrics.combined_gpu_reservations = crate::gpu_memory_reservations();
    (
        GpuHighlightedMosaic {
            _memory,
            _texture,
            layout,
            normalization: contract,
            execution: HighlightExecution::Opposed(options),
        },
        HighlightDiagnostics::Opposed(stats),
        metrics,
    )
}

fn validate_levels(options: OpposedOptions) -> Result<(), GpuPreviewError> {
    let ChannelDetectionLevels { red, green, blue } = options.detection_levels;
    let mut levels = vec![("detection", [red, green, blue])];
    if let Some(ceiling) = options.neutral_ceiling {
        levels.push((
            "neutral ceiling",
            [ceiling.red, ceiling.green, ceiling.blue],
        ));
    }
    for (name, values) in levels {
        if values
            .iter()
            .any(|value| !value.is_finite() || *value <= 0.0)
        {
            return Err(invalid(&format!(
                "GPU Opposed {name} levels must be finite and positive"
            )));
        }
    }
    Ok(())
}

/// The `OpposedParameters` uniform of `opposed.wgsl`, field by field in its
/// declaration order: crop width/height, tile width/height, columns, Bayer
/// pattern, cell width/height, tile left/top/layer/extent x/extent y, the
/// neutral-ceiling flag, two padding words, then the detection levels and
/// the neutral ceilings as `vec4<u32>` bit patterns (fourth lane unused).
fn parameter_words(
    geometry: Geometry,
    options: OpposedOptions,
    tile: Tile,
) -> [u32; PARAMETER_WORDS] {
    let layout = geometry.layout;
    let levels = options.detection_levels;
    let ceiling = options.neutral_ceiling;
    let ceiling_bits = ceiling.map_or([0; 3], |ceiling| {
        [
            ceiling.red.to_bits(),
            ceiling.green.to_bits(),
            ceiling.blue.to_bits(),
        ]
    });
    [
        layout.width,
        layout.height,
        layout.tile_width,
        layout.tile_height,
        layout.columns,
        geometry.pattern,
        geometry.cell_width,
        geometry.cell_height,
        tile.left,
        tile.top,
        tile.layer,
        tile.width,
        tile.height,
        u32::from(ceiling.is_some()),
        0,
        0,
        levels.red.to_bits(),
        levels.green.to_bits(),
        levels.blue.to_bits(),
        0,
        ceiling_bits[0],
        ceiling_bits[1],
        ceiling_bits[2],
        0,
    ]
}

/// Every tile of `layout`, clamped to the crop.
fn tiles(layout: MosaicLayout) -> impl Iterator<Item = Tile> {
    (0..layout.rows).flat_map(move |tile_y| {
        (0..layout.columns).map(move |tile_x| {
            let left = tile_x * layout.tile_width;
            let top = tile_y * layout.tile_height;
            Tile {
                left,
                top,
                layer: tile_y * layout.columns + tile_x,
                width: layout.tile_width.min(layout.width - left),
                height: layout.tile_height.min(layout.height - top),
            }
        })
    })
}

/// The correction table as `vec4<f32>` entries for `opposed.wgsl`.
fn correction_entries(
    tables: &OpposedRegionTables,
    limits: &wgpu::Limits,
) -> Result<Vec<[f32; 4]>, GpuPreviewError> {
    debug_assert_eq!(
        tables.corrections.len(),
        (tables.region_count as usize + 1) * OPPOSED_SLOTS_PER_REGION
    );
    let mut entries = Vec::new();
    entries
        .try_reserve_exact(tables.corrections.len())
        .map_err(|_| GpuPreviewError::OverBudget {
            reason: "host memory for the GPU Opposed correction table is unavailable".into(),
        })?;
    entries.extend(tables.corrections.iter().map(|entry| match entry {
        Some(border) => [
            border.offset,
            border.support_log_ratio.unwrap_or(0.0),
            1.0,
            if border.support_log_ratio.is_some() {
                1.0
            } else {
                0.0
            },
        ],
        None => [0.0; 4],
    }));
    let bytes = entries.len() as u64 * CORRECTION_BYTES;
    if bytes > limits.max_buffer_size || bytes > limits.max_storage_buffer_binding_size {
        return Err(GpuPreviewError::Unsupported {
            reason: "GPU Opposed correction table exceeds a storage-buffer binding".into(),
        });
    }
    Ok(entries)
}

fn highlight_error(error: rohditor_highlight::HighlightError) -> GpuPreviewError {
    match error {
        rohditor_highlight::HighlightError::Cancelled => GpuPreviewError::Cancelled,
        other => invalid(&other.to_string()),
    }
}

fn mosaic_array_view(
    texture: &wgpu::Texture,
    layout: MosaicLayout,
    label: &str,
) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some(label),
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        base_array_layer: 0,
        array_layer_count: Some(layout.layers),
        ..Default::default()
    })
}

fn texture_entry(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    }
}

fn buffer_entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}
