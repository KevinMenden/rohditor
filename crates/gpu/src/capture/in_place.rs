//! The detail stage on resident camera planes, written back into the same planes, so that it
//! never needs a second full-resolution image.
//!
//! A tile reads `halo` pixels around the pixels it produces, and those have to be the stage's
//! input, not a neighbour's result. Tiles run row by row from the top left, so the input still
//! lies in the planes to the right of and below a tile. The two other sides are kept:
//!
//! - **Left:** a tile's result is written only after the tile to its right has loaded its input.
//! - **Above:** the last `halo` rows of a tile row are saved before that row writes anything. A
//!   tile row is never lower than the halo, so one saved strip covers the reach of the next row.
use super::*;
use crate::memory::Reservation;
use crate::sensor::NoiseSlot;
use crate::spatial::{CaptureScatter, source::ResidentCameraPlanes};

/// A tile's result that is not written to the planes yet.
struct Pending {
    /// `x, y, width, height` of the tile with its halo, which is what its RGB buffer holds.
    loaded: [usize; 4],
    /// `x, y, width, height` of the pixels it produces.
    core: [usize; 4],
}

/// Full-width strips of `halo` rows of stage input, for the tile row that runs now and the next.
struct SavedRows {
    above: wgpu::Buffer,
    below: wgpu::Buffer,
}

impl SavedRows {
    fn new(device: &wgpu::Device, width: usize, halo: usize) -> Self {
        let strip = || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("detail input rows above a tile row"),
                size: strip_bytes(width, halo),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        };
        Self {
            above: strip(),
            below: strip(),
        }
    }
}

/// Bytes of one strip of saved rows.
const fn strip_bytes(width: usize, halo: usize) -> u64 {
    width as u64 * halo as u64 * RGB_BYTES
}

const RGB_BYTES: u64 = 12;

impl GpuCaptureProcessor {
    fn in_place_plan(
        &self,
        contract: &DetailContract,
        (width, height): (usize, usize),
    ) -> Result<TilePlan, GpuPreviewError> {
        TilePlan::new_in_place(
            width,
            height,
            contract,
            2 * strip_bytes(width, contract.halo()),
            self.budget.limit(),
            &self.device.limits(),
            self.maximum_tile_edge,
        )
    }

    /// Hold the bounded scratch of [`Self::process_in_place`] before the demosaic runs.
    pub(crate) fn reserve_in_place(
        &self,
        contract: &DetailContract,
        dimensions: (usize, usize),
    ) -> Result<Reservation, GpuPreviewError> {
        let plan = self.in_place_plan(contract, dimensions)?;
        Reservation::try_new(plan.gpu_bytes, self.budget.whole_pool())
    }

    /// Run the detail stage on `planes`, whose noise is in `noise` or goes there. An error leaves
    /// the planes partly processed, so the caller must drop them then.
    pub(crate) fn process_in_place(
        &self,
        contract: &DetailContract,
        planes: &ResidentCameraPlanes,
        _reservation: Reservation,
        noise: &NoiseSlot,
        cancellation: &CancellationToken,
    ) -> Result<CaptureMetrics, GpuPreviewError> {
        let started = Instant::now();
        let (width, height) = (planes.layout.width as usize, planes.layout.height as usize);
        let plan = self.in_place_plan(contract, (width, height))?;
        let halo = contract.halo();
        let noise = self.noise_of_resident(planes, contract, noise, cancellation)?;
        let loader = ResidentLoader::new(&self.device);
        let scatter = CaptureScatter::new(&self.device);
        let mut resources =
            Resources::new_resident(&self.device, &self.queue, plan.pixels, contract);
        // Holds the previous tile's result while the next tile loads.
        let mut previous_rgb = resources.new_rgb(&self.device);
        let mut rows = SavedRows::new(&self.device, width, halo);
        let mut metrics = CaptureMetrics {
            tile_edge: plan.edge,
            halo,
            estimated_gpu_bytes: plan.gpu_bytes + planes.layout.resident_bytes,
            ..Default::default()
        };
        let write_back =
            |encoder: &mut wgpu::CommandEncoder, rgb: &wgpu::Buffer, tile: &Pending| {
                let [x0, y0, loaded_width, _] = tile.loaded;
                let [left, top, core_width, core_height] = tile.core;
                scatter.encode(
                    &self.device,
                    &self.queue,
                    encoder,
                    rgb,
                    planes,
                    loaded_width,
                    x0,
                    y0,
                    left,
                    top,
                    core_width,
                    core_height,
                )
            };
        for top in (0..height).step_by(plan.edge) {
            let bottom = (top + plan.edge).min(height);
            let mut pending: Option<Pending> = None;
            for left in (0..width).step_by(plan.edge) {
                check_cancel(cancellation)?;
                let compute_started = Instant::now();
                let right = (left + plan.edge).min(width);
                let (x0, y0) = (left.saturating_sub(halo), top.saturating_sub(halo));
                let loaded_width = (right + halo).min(width) - x0;
                let loaded_height = (bottom + halo).min(height) - y0;
                let tile = Pending {
                    loaded: [x0, y0, loaded_width, loaded_height],
                    core: [left, top, right - left, bottom - top],
                };
                let load = |encoder: &mut wgpu::CommandEncoder, buffer: &wgpu::Buffer, region| {
                    loader.encode(&self.device, &self.queue, encoder, planes, buffer, region);
                };
                let mut encoder = self.encoder();
                if left == 0 && bottom < height {
                    load(&mut encoder, &rows.below, [0, bottom - halo, width, halo]);
                }
                load(&mut encoder, &resources.rgb, tile.loaded);
                // The rows above hold results by now; `above` starts at row `y0` as well.
                for row in 0..top - y0 {
                    encoder.copy_buffer_to_buffer(
                        &rows.above,
                        (row * width + x0) as u64 * RGB_BYTES,
                        &resources.rgb,
                        (row * loaded_width) as u64 * RGB_BYTES,
                        loaded_width as u64 * RGB_BYTES,
                    );
                }
                if let Some(previous) = pending.take() {
                    write_back(&mut encoder, &previous_rgb, &previous)?;
                }
                self.encode_tile(
                    &mut encoder,
                    &resources,
                    contract,
                    noise.as_ref(),
                    (loaded_width, loaded_height),
                );
                if right == width {
                    write_back(&mut encoder, &resources.rgb, &tile)?;
                } else {
                    std::mem::swap(&mut resources.rgb, &mut previous_rgb);
                    pending = Some(tile);
                }
                self.submit(encoder, cancellation)?;
                metrics.compute_and_wait += compute_started.elapsed();
                metrics.submissions += 1;
                metrics.tiles += 1;
            }
            std::mem::swap(&mut rows.above, &mut rows.below);
        }
        check_cancel(cancellation)?;
        metrics.total = started.elapsed();
        metrics.combined_gpu_reservations = crate::gpu_memory_reservations();
        Ok(metrics)
    }
}
