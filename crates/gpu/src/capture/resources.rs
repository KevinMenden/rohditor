use super::*;

const OVERHEAD: u64 = 64 * 1024;

pub(super) struct TilePlan {
    pub edge: usize,
    pub pixels: usize,
    pub gpu_bytes: u64,
    pub host_bytes: usize,
}

impl TilePlan {
    pub fn new(
        width: usize,
        height: usize,
        contract: &DetailContract,
        budget: u64,
        limits: &wgpu::Limits,
        maximum: usize,
    ) -> Result<Self, GpuPreviewError> {
        // RGB input/output, upload and readback staging, plus the planes.
        Self::new_with_cost(width, height, contract, budget, limits, maximum, 36, 24)
    }

    pub(crate) fn new_resident(
        width: usize,
        height: usize,
        contract: &DetailContract,
        budget: u64,
        limits: &wgpu::Limits,
        maximum: usize,
    ) -> Result<Self, GpuPreviewError> {
        // RGB input/output, working planes, and the queue's upload staging.
        Self::new_with_cost(width, height, contract, budget, limits, maximum, 24, 12)
    }

    pub(crate) fn new_generated(
        width: usize,
        height: usize,
        contract: &DetailContract,
        budget: u64,
        limits: &wgpu::Limits,
        maximum: usize,
    ) -> Result<Self, GpuPreviewError> {
        // GPU demosaic fills RGB input/output directly: working planes,
        // three RGB channels, and no host packing or upload staging.
        Self::new_with_cost(width, height, contract, budget, limits, maximum, 12, 0)
    }

    /// Tiles that are written back over their own input: a second RGB buffer keeps the previous
    /// tile's result, `saved_rows_bytes` hold input rows, and a tile is never smaller than the
    /// halo.
    pub(crate) fn new_in_place(
        width: usize,
        height: usize,
        contract: &DetailContract,
        saved_rows_bytes: u64,
        budget: u64,
        limits: &wgpu::Limits,
        maximum: usize,
    ) -> Result<Self, GpuPreviewError> {
        let mut plan = Self::new_with_cost(
            width,
            height,
            contract,
            budget.saturating_sub(saved_rows_bytes),
            limits,
            maximum.max(contract.halo()),
            24,
            0,
        )?;
        if plan.edge < contract.halo() {
            return Err(over_budget());
        }
        plan.gpu_bytes += saved_rows_bytes;
        Ok(plan)
    }

    /// Tiles read from resident planes that stay, or `OverBudget` unless they can have their full
    /// size: with smaller ones the halos would cost more than keeping the input saves.
    pub(crate) fn new_from_resident(
        width: usize,
        height: usize,
        contract: &DetailContract,
        budget: u64,
        limits: &wgpu::Limits,
        maximum: usize,
    ) -> Result<Self, GpuPreviewError> {
        let plan = |budget| Self::new_generated(width, height, contract, budget, limits, maximum);
        let (full, fitting) = (plan(u64::MAX)?, plan(budget)?);
        if fitting.edge < full.edge {
            return Err(over_budget());
        }
        Ok(fitting)
    }

    /// `gpu_bytes_per_pixel` excludes the scratch planes, which depend on
    /// the contract.
    #[allow(clippy::too_many_arguments)]
    fn new_with_cost(
        width: usize,
        height: usize,
        contract: &DetailContract,
        budget: u64,
        limits: &wgpu::Limits,
        maximum: usize,
        gpu_bytes_per_pixel: u64,
        host_bytes_per_pixel: usize,
    ) -> Result<Self, GpuPreviewError> {
        let halo = contract.halo();
        let plane_bytes = contract.scratch_planes() as u64 * 4;
        let gpu_bytes_per_pixel = gpu_bytes_per_pixel + plane_bytes;
        if width == 0
            || height == 0
            || width > i32::MAX as usize / 2
            || height > i32::MAX as usize / 2
        {
            return Err(error("invalid capture dimensions"));
        }
        let mut edge = maximum.min(512);
        while edge > 0 {
            let w = width.min(edge + 2 * halo);
            let h = height.min(edge + 2 * halo);
            let pixels = w
                .checked_mul(h)
                .ok_or_else(|| error("capture tile size overflow"))?;
            // Scratch planes, RGB input/output, upload staging, readback staging.
            let gpu_bytes = (pixels as u64)
                .checked_mul(gpu_bytes_per_pixel)
                .and_then(|n| n.checked_add(OVERHEAD))
                .ok_or_else(|| error("capture allocation overflow"))?;
            let binding = pixels as u64 * plane_bytes.max(12);
            if gpu_bytes <= budget
                && binding <= limits.max_buffer_size
                && binding <= limits.max_storage_buffer_binding_size
                && w.div_ceil(8).max(h.div_ceil(8))
                    <= limits.max_compute_workgroups_per_dimension as usize
                && limits.max_storage_buffers_per_shader_stage >= 3
                && limits.max_uniform_buffers_per_shader_stage >= 1
                && limits.max_uniform_buffer_binding_size >= 64
                && limits.max_bindings_per_bind_group >= 4
                && limits.max_bind_groups >= 1
                && limits.max_compute_invocations_per_workgroup >= 64
                && limits.max_compute_workgroup_size_x >= 8
                && limits.max_compute_workgroup_size_y >= 8
            {
                return Ok(Self {
                    edge,
                    pixels,
                    gpu_bytes,
                    host_bytes: pixels * host_bytes_per_pixel,
                });
            }
            edge /= 2;
        }
        Err(over_budget())
    }
}

fn over_budget() -> GpuPreviewError {
    GpuPreviewError::OverBudget {
        reason: "capture cannot fit a minimum tile and its iterative halo within the remaining budget/device limits".into(),
    }
}

pub(super) struct Resources {
    pub rgb: wgpu::Buffer,
    pub planes: wgpu::Buffer,
    pub weights: wgpu::Buffer,
    pub staging: Option<wgpu::Buffer>,
}

impl Resources {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pixels: usize,
        contract: &DetailContract,
    ) -> Self {
        Self::with_readback(device, queue, pixels, contract, true)
    }

    pub(crate) fn new_resident(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pixels: usize,
        contract: &DetailContract,
    ) -> Self {
        Self::with_readback(device, queue, pixels, contract, false)
    }

    /// Another RGB buffer like [`Self::rgb`].
    pub fn new_rgb(&self, device: &wgpu::Device) -> wgpu::Buffer {
        rgb_buffer(device, self.rgb.size())
    }

    fn with_readback(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pixels: usize,
        contract: &DetailContract,
        readback: bool,
    ) -> Self {
        let buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let capture = contract.capture();
        // Not bound by any pass without capture sharpening, but kept non-empty.
        let weights = buffer(
            "capture CPU Gaussian",
            (std::mem::size_of_val(capture.weights()) as u64).max(4),
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        if !capture.weights().is_empty() {
            queue.write_buffer(&weights, 0, bytemuck::cast_slice(capture.weights()));
        }
        Self {
            rgb: rgb_buffer(device, pixels as u64 * 12),
            planes: buffer(
                "capture scratch f32 planes",
                pixels as u64 * contract.scratch_planes() as u64 * 4,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            ),
            weights,
            staging: readback.then(|| {
                buffer(
                    "capture readback",
                    pixels as u64 * 12,
                    wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                )
            }),
        }
    }
}

fn rgb_buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("capture RGB"),
        size,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::POOL_BYTES;
    use rohditor_edit::EditRecipe;
    use rohditor_image::WhiteBalanceGains;

    #[test]
    fn budgets_and_limits_bound_tiles() {
        let limits = wgpu::Limits::default();
        let contract = sharpening_contract(true);
        let full = TilePlan::new(6000, 4000, &contract, POOL_BYTES, &limits, 512)
            .expect("capture fixture");
        assert_eq!(full.edge, 512);
        assert!(full.gpu_bytes < 26 * 1024 * 1024);
        let small = TilePlan::new(6000, 4000, &contract, 2 * 1024 * 1024, &limits, 512)
            .expect("capture fixture");
        assert!(small.edge < full.edge);
        assert!(TilePlan::new(6000, 4000, &contract, 64 * 1024, &limits, 512).is_err());
        assert!(TilePlan::new(usize::MAX, 2, &contract, POOL_BYTES, &limits, 512).is_err());
        let mut limits = limits;
        limits.max_storage_buffer_binding_size = 4;
        assert!(TilePlan::new(100, 100, &contract, POOL_BYTES, &limits, 512).is_err());
    }

    #[test]
    fn chroma_noise_reduction_adds_a_plane_and_its_halo() {
        let limits = wgpu::Limits::default();
        let sharpened = sharpening_contract(false);
        let mut recipe = EditRecipe::default();
        recipe.noise_reduction.chroma = 0.5;
        let one = WhiteBalanceGains::identity();
        let denoised = DetailContract::new(&recipe, one, one).expect("contract");
        assert_eq!(sharpened.scratch_planes(), 6);
        assert_eq!(denoised.scratch_planes(), 7);
        let a = TilePlan::new(6000, 4000, &denoised, POOL_BYTES, &limits, 512).expect("plan");
        let b = TilePlan::new(6000, 4000, &sharpened, POOL_BYTES, &limits, 512).expect("plan");
        assert!(a.gpu_bytes > b.gpu_bytes);
    }

    /// A contract with only capture sharpening, on or off.
    fn sharpening_contract(enabled: bool) -> DetailContract {
        let mut recipe = EditRecipe::default();
        recipe.capture_sharpening.enabled = enabled;
        recipe.capture_sharpening.radius = 0.8;
        let one = WhiteBalanceGains::identity();
        DetailContract::new(&recipe, one, one).expect("contract")
    }
}
