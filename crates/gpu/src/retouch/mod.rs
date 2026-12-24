//! GPU spot heal and clone: the twin of `rohditor-retouch`'s `apply_spots`.
//!
//! [`GpuRetouchProcessor::apply`] applies a recipe's retouch spots in place to a linear RGB
//! texture, in order, each to the result of the ones before it;
//! [`GpuRetouchProcessor::apply_to_planes`] does the same to the tiled planes of a
//! full-resolution source. The spots are placed on the CPU
//! with [`rohditor_retouch::place_spots`], so the GPU uses exactly the CPU's window, alpha and
//! whole-pixel source offset; the GPU copies the source, fits the heal correction (the
//! pull-push pyramid of the CPU membrane) and blends. See `retouch.wgsl` for the passes.
//!
//! Like the CPU crate, this knows nothing about the pipeline: it works on whatever frame and
//! color space it is given.

use rohditor_core::CancellationToken;
use rohditor_edit::{RetouchMode, RetouchSpot};
use rohditor_retouch::{HEAL_LOG_OFFSET, PlacedSpot, place_spots};

use crate::GpuPreviewError;
use crate::memory::{MemoryBudget, MemoryPool, Reservation, initialized_buffer};
use crate::spatial::reduction::wait_submitted;
use crate::spatial::source::ResidentCameraPlanes;

#[cfg(test)]
mod tests;

/// Edge of a workgroup in `retouch.wgsl`.
const WORKGROUP_EDGE: u32 = 16;
/// Bytes of one window or pyramid texel (RGBA32F).
const TEXEL_BYTES: u64 = 16;

/// Bindings of group 0 in `retouch.wgsl`.
mod binding {
    pub const PARAMETERS: u32 = 0;
    pub const ALPHA: u32 = 1;
    pub const TARGET: u32 = 2;
    pub const SOURCE: u32 = 3;
    pub const PYRAMID: u32 = 4;
}

/// The compute pipelines of `retouch.wgsl`.
pub struct GpuRetouchProcessor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: ImagePasses,
    planes: ImagePasses,
    pull_window: Pass,
    pull_level: Pass,
    push_level: Pass,
    budget: MemoryBudget,
}

/// One entry point and the bindings its (derived) layout holds in group 0.
struct Pass {
    pipeline: wgpu::ComputePipeline,
    bindings: &'static [u32],
}

/// The passes that touch the image, built for one way of storing it.
struct ImagePasses {
    gather: Pass,
    composite: Pass,
}

/// The image the spots are applied to: how the passes read and write it, and its size.
struct Image<'a> {
    passes: &'a ImagePasses,
    /// Group 1 of `gather` and of `composite`.
    read: wgpu::BindGroup,
    write: wgpu::BindGroup,
    size: [u32; 2],
    /// Tile width, tile height and tile columns of a planar image, otherwise 0.
    tiles: [u32; 3],
}

/// The `Dispatch` uniform of `retouch.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Dispatch {
    window: [u32; 4],
    offset: [i32; 2],
    image: [u32; 2],
    opacity: f32,
    heal: u32,
    log_offset: f32,
    fine: [u32; 3],
    coarse: [u32; 3],
    tiles: [u32; 3],
}

/// Offset and size of one pyramid level in the pyramid buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Level {
    start: u32,
    width: u32,
    height: u32,
}

impl Level {
    const fn size(self) -> [u32; 2] {
        [self.width, self.height]
    }
}

/// The levels of the heal pyramid of a `width` x `height` window, finest (half resolution)
/// first, down to 1x1, as `Membrane::fit` builds them.
fn pyramid_levels(width: u32, height: u32) -> Vec<Level> {
    let mut levels = Vec::new();
    let (mut w, mut h, mut start) = (width, height, 0);
    loop {
        (w, h) = (w.div_ceil(2), h.div_ceil(2));
        levels.push(Level {
            start,
            width: w,
            height: h,
        });
        start += w * h;
        if w <= 1 && h <= 1 {
            return levels;
        }
    }
}

impl GpuRetouchProcessor {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Self, GpuPreviewError> {
        use binding::{ALPHA, PARAMETERS, PYRAMID, SOURCE, TARGET};
        let scopes = crate::error_scopes::ErrorScopes::push(device);
        let module = |label, source: &'static str| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        };
        let texture = module(
            "GPU spot heal and clone in a texture",
            concat!(
                include_str!("retouch.wgsl"),
                "\n",
                include_str!("image_texture.wgsl")
            ),
        );
        let planes = module(
            "GPU spot heal and clone in planes",
            concat!(
                include_str!("retouch.wgsl"),
                "\n",
                include_str!("image_planes.wgsl")
            ),
        );
        let pass = |module, entry_point: &str, bindings: &'static [u32]| Pass {
            pipeline: device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: None,
                module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            }),
            bindings,
        };
        let image_passes = |module| ImagePasses {
            gather: pass(module, "gather", &[PARAMETERS, TARGET, SOURCE]),
            composite: pass(
                module,
                "composite",
                &[PARAMETERS, ALPHA, TARGET, SOURCE, PYRAMID],
            ),
        };
        let processor = Self {
            device: device.clone(),
            queue: queue.clone(),
            texture: image_passes(&texture),
            planes: image_passes(&planes),
            // The pyramid passes do not touch the image, so either module holds them.
            pull_window: pass(
                &texture,
                "pull_window",
                &[PARAMETERS, ALPHA, TARGET, SOURCE, PYRAMID],
            ),
            pull_level: pass(&texture, "pull_level", &[PARAMETERS, PYRAMID]),
            push_level: pass(&texture, "push_level", &[PARAMETERS, PYRAMID]),
            budget: MemoryPool::Preview.budget(),
        };
        if let Some(error) = scopes.finish() {
            return Err(invalid(&error.to_string()));
        }
        Ok(processor)
    }

    /// Reserve scratch within `budget`.
    pub(crate) fn with_budget(mut self, budget: MemoryBudget) -> Self {
        self.budget = budget;
        self
    }

    /// Applies the active `spots` to `texture` in place. The texture must be
    /// `Rgba32Float` with `TEXTURE_BINDING` and `STORAGE_BINDING`; its alpha channel is kept.
    /// Waits for the GPU before returning, so the scratch buffers are released.
    ///
    /// # Errors
    /// [`GpuPreviewError::Cancelled`] (checked before every spot; the texture may then hold
    /// some of the spots), [`GpuPreviewError::OverBudget`] when a spot's window needs more
    /// scratch than the budget or a storage binding allows (render it on the CPU), and
    /// [`GpuPreviewError::InvalidInput`] for a texture of the wrong format or a stroke that
    /// cannot be rasterized.
    pub fn apply(
        &self,
        texture: &wgpu::Texture,
        spots: &[RetouchSpot],
        cancellation: &CancellationToken,
    ) -> Result<(), GpuPreviewError> {
        if texture.format() != wgpu::TextureFormat::Rgba32Float
            || !texture.usage().contains(
                wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            )
        {
            return Err(invalid(
                "retouch needs an Rgba32Float texture with texture and storage binding",
            ));
        }
        self.apply_to(spots, cancellation, || {
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            Image {
                passes: &self.texture,
                read: self.image_group(&self.texture.gather, 0, [&view]),
                write: self.image_group(&self.texture.composite, 1, [&view]),
                size: [texture.width(), texture.height()],
                tiles: [0; 3],
            }
        })
    }

    /// [`Self::apply`] for the resident planes of a full-resolution source.
    pub(crate) fn apply_to_planes(
        &self,
        planes: &ResidentCameraPlanes,
        spots: &[RetouchSpot],
        cancellation: &CancellationToken,
    ) -> Result<(), GpuPreviewError> {
        let layout = planes.layout;
        self.apply_to(spots, cancellation, || Image {
            passes: &self.planes,
            read: self.image_group(&self.planes.gather, 0, planes.storage_views()),
            write: self.image_group(&self.planes.composite, 3, planes.storage_views()),
            size: [layout.width, layout.height],
            tiles: [layout.tile_width, layout.tile_height, layout.columns],
        })
    }

    /// Applies `spots` to the image that `image` binds.
    fn apply_to<'a>(
        &self,
        spots: &[RetouchSpot],
        cancellation: &CancellationToken,
        image: impl FnOnce() -> Image<'a>,
    ) -> Result<(), GpuPreviewError> {
        check_cancel(cancellation)?;
        let scopes = crate::error_scopes::ErrorScopes::push(&self.device);
        let image = image();
        let result = self.apply_spots(&image, spots, cancellation);
        if let Some(error) = scopes.finish() {
            return Err(invalid(&error.to_string()));
        }
        result
    }

    fn apply_spots(
        &self,
        image: &Image<'_>,
        spots: &[RetouchSpot],
        cancellation: &CancellationToken,
    ) -> Result<(), GpuPreviewError> {
        let [width, height] = image.size;
        let placed = place_spots(spots, width as usize, height as usize)
            .map_err(|error| invalid(&error.to_string()))?;
        if placed.is_empty() {
            return Ok(());
        }
        let scratch = Scratch::new(&self.device, &placed, self.budget)?;
        let result = placed.iter().try_for_each(|spot| {
            check_cancel(cancellation)?;
            self.apply_spot(image, &scratch, spot)
        });
        // Also after an error: what was submitted still uses the scratch buffers.
        let waited = wait_submitted(&self.device, &self.queue, cancellation);
        result.and(waited)
    }

    /// Encodes and submits the passes of one spot.
    fn apply_spot(
        &self,
        image: &Image<'_>,
        scratch: &Scratch,
        spot: &PlacedSpot,
    ) -> Result<(), GpuPreviewError> {
        let window = [
            to_u32(spot.columns.start)?,
            to_u32(spot.rows.start)?,
            to_u32(spot.columns.len())?,
            to_u32(spot.rows.len())?,
        ];
        let levels = pyramid_levels(window[2], window[3]);
        let base = Dispatch {
            window,
            offset: [to_i32(spot.offset[0])?, to_i32(spot.offset[1])?],
            image: image.size,
            opacity: spot.opacity,
            heal: u32::from(spot.mode == RetouchMode::Heal),
            log_offset: HEAL_LOG_OFFSET,
            coarse: level_words(levels[0]),
            tiles: image.tiles,
            ..Dispatch::default()
        };
        let alpha = initialized_buffer(
            &self.device,
            &self.queue,
            &wgpu::util::BufferInitDescriptor {
                label: Some("retouch spot alpha"),
                contents: bytemuck::cast_slice(&spot.alpha),
                usage: wgpu::BufferUsages::STORAGE,
            },
        );
        let dispatches = self.dispatches(image.passes, base, &levels);
        let uniforms = self.uniforms(&dispatches);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("retouch spot"),
            });
        for (index, (pass, _, size)) in dispatches.iter().enumerate() {
            let group = self.scratch_group(pass, scratch, &alpha, &uniforms, index);
            let mut compute = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("retouch pass"),
                timestamp_writes: None,
            });
            compute.set_pipeline(&pass.pipeline);
            compute.set_bind_group(0, &group, &[]);
            if std::ptr::eq(*pass, &image.passes.gather) {
                compute.set_bind_group(1, &image.read, &[]);
            } else if std::ptr::eq(*pass, &image.passes.composite) {
                compute.set_bind_group(1, &image.write, &[]);
            }
            compute.dispatch_workgroups(
                size[0].div_ceil(WORKGROUP_EDGE),
                size[1].div_ceil(WORKGROUP_EDGE),
                1,
            );
        }
        self.queue.submit([encoder.finish()]);
        Ok(())
    }

    /// The passes of one spot in order, each with its parameters and size in texels.
    fn dispatches<'a>(
        &'a self,
        image: &'a ImagePasses,
        base: Dispatch,
        levels: &[Level],
    ) -> Vec<(&'a Pass, Dispatch, [u32; 2])> {
        let window = [base.window[2], base.window[3]];
        let between = |pair: &[Level]| Dispatch {
            fine: level_words(pair[0]),
            coarse: level_words(pair[1]),
            ..base
        };
        let mut dispatches = vec![(&image.gather, base, window)];
        if base.heal != 0 {
            dispatches.push((&self.pull_window, base, levels[0].size()));
            for pair in levels.windows(2) {
                dispatches.push((&self.pull_level, between(pair), pair[1].size()));
            }
            for pair in levels.windows(2).rev() {
                dispatches.push((&self.push_level, between(pair), pair[0].size()));
            }
        }
        dispatches.push((&image.composite, base, window));
        dispatches
    }

    /// One uniform buffer with the parameters of every dispatch, [`Self::uniform_stride`] apart.
    fn uniforms(&self, dispatches: &[(&Pass, Dispatch, [u32; 2])]) -> wgpu::Buffer {
        let stride = self.uniform_stride();
        let mut contents = vec![0_u8; stride * dispatches.len()];
        for (slot, (_, parameters, _)) in contents.chunks_exact_mut(stride).zip(dispatches) {
            slot[..size_of::<Dispatch>()].copy_from_slice(bytemuck::bytes_of(parameters));
        }
        initialized_buffer(
            &self.device,
            &self.queue,
            &wgpu::util::BufferInitDescriptor {
                label: Some("retouch dispatch parameters"),
                contents: &contents,
                usage: wgpu::BufferUsages::UNIFORM,
            },
        )
    }

    fn uniform_stride(&self) -> usize {
        let alignment = self.device.limits().min_uniform_buffer_offset_alignment as usize;
        size_of::<Dispatch>().next_multiple_of(alignment)
    }

    /// Group 0 of `pass` for the dispatch with parameters number `index`.
    fn scratch_group(
        &self,
        pass: &Pass,
        scratch: &Scratch,
        alpha: &wgpu::Buffer,
        uniforms: &wgpu::Buffer,
        index: usize,
    ) -> wgpu::BindGroup {
        let resource = |binding| match binding {
            binding::ALPHA => alpha.as_entire_binding(),
            binding::TARGET => scratch.target.as_entire_binding(),
            binding::SOURCE => scratch.source.as_entire_binding(),
            binding::PYRAMID => scratch.pyramid.as_entire_binding(),
            _ => wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: uniforms,
                offset: (index * self.uniform_stride()) as u64,
                size: wgpu::BufferSize::new(size_of::<Dispatch>() as u64),
            }),
        };
        let entries: Vec<_> = pass
            .bindings
            .iter()
            .map(|&binding| wgpu::BindGroupEntry {
                binding,
                resource: resource(binding),
            })
            .collect();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("retouch bindings"),
            layout: &pass.pipeline.get_bind_group_layout(0),
            entries: &entries,
        })
    }

    /// Group 1 of `pass`: the image's `views`, bound from `first` on.
    fn image_group<const N: usize>(
        &self,
        pass: &Pass,
        first: u32,
        views: [&wgpu::TextureView; N],
    ) -> wgpu::BindGroup {
        let entries: Vec<_> = (first..)
            .zip(views)
            .map(|(binding, view)| wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view),
            })
            .collect();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("retouch image"),
            layout: &pass.pipeline.get_bind_group_layout(1),
            entries: &entries,
        })
    }
}

/// The window and pyramid buffers shared by every spot, sized for the largest one.
struct Scratch {
    _memory: Reservation,
    target: wgpu::Buffer,
    source: wgpu::Buffer,
    pyramid: wgpu::Buffer,
}

impl Scratch {
    fn new(
        device: &wgpu::Device,
        placed: &[PlacedSpot],
        budget: MemoryBudget,
    ) -> Result<Self, GpuPreviewError> {
        let limit = device.limits().max_storage_buffer_binding_size;
        let mut window_texels = 1u64;
        let mut pyramid_texels = 1u64;
        for spot in placed {
            let (width, height) = (to_u32(spot.columns.len())?, to_u32(spot.rows.len())?);
            let texels = u64::from(width) * u64::from(height);
            // Also what keeps the pyramid offsets within `u32`.
            if texels * TEXEL_BYTES > limit {
                return Err(GpuPreviewError::OverBudget {
                    reason: format!(
                        "a retouch spot window of {texels} pixels exceeds the device's storage binding limit"
                    ),
                });
            }
            window_texels = window_texels.max(texels);
            if spot.mode == RetouchMode::Heal {
                let last = pyramid_levels(width, height)
                    .last()
                    .map_or(0, |level| level.start + level.width * level.height);
                pyramid_texels = pyramid_texels.max(u64::from(last));
            }
        }
        let (window_bytes, pyramid_bytes) =
            (window_texels * TEXEL_BYTES, pyramid_texels * TEXEL_BYTES);
        // The two window copies, the largest alpha (f32 per pixel) and the pyramid.
        let alpha_bytes = window_texels * size_of::<f32>() as u64;
        let memory = Reservation::try_new(2 * window_bytes + alpha_bytes + pyramid_bytes, budget)?;
        let buffer = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        Ok(Self {
            _memory: memory,
            target: buffer("retouch target window", window_bytes),
            source: buffer("retouch source window", window_bytes),
            pyramid: buffer("retouch heal pyramid", pyramid_bytes),
        })
    }
}

fn level_words(level: Level) -> [u32; 3] {
    [level.start, level.width, level.height]
}

fn to_u32(value: usize) -> Result<u32, GpuPreviewError> {
    u32::try_from(value).map_err(|_| invalid("retouch window exceeds u32"))
}

fn to_i32(value: isize) -> Result<i32, GpuPreviewError> {
    i32::try_from(value).map_err(|_| invalid("retouch source offset exceeds i32"))
}

fn invalid(reason: &str) -> GpuPreviewError {
    GpuPreviewError::InvalidInput {
        reason: reason.to_owned(),
    }
}

fn check_cancel(token: &CancellationToken) -> Result<(), GpuPreviewError> {
    if token.is_cancelled() {
        Err(GpuPreviewError::Cancelled)
    } else {
        Ok(())
    }
}
