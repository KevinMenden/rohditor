//! GPU spot heal and clone: the twin of `rohditor-retouch`'s `apply_spots`.
//!
//! [`GpuRetouchProcessor::apply`] applies a recipe's retouch spots in place to a linear RGB
//! texture, in order, each to the result of the ones before it. The spots are placed on the CPU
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
use crate::memory::{Reservation, initialized_buffer};

#[cfg(test)]
mod tests;

/// Edge of a workgroup in `retouch.wgsl`.
const WORKGROUP_EDGE: u32 = 16;
/// Bytes of one window or pyramid texel (RGBA32F).
const TEXEL_BYTES: u64 = 16;

/// The compute pipelines of `retouch.wgsl`.
pub struct GpuRetouchProcessor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    gather: Pass,
    pull_window: Pass,
    pull_level: Pass,
    push_level: Pass,
    composite: Pass,
    budget: u64,
}

/// One entry point and the bindings its (derived) layout holds.
struct Pass {
    pipeline: wgpu::ComputePipeline,
    bindings: &'static [u32],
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
    padding: [u32; 3],
}

/// Offset and size of one pyramid level in the pyramid buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Level {
    start: u32,
    width: u32,
    height: u32,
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
        let scopes = crate::error_scopes::ErrorScopes::push(device);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU spot heal and clone"),
            source: wgpu::ShaderSource::Wgsl(include_str!("retouch.wgsl").into()),
        });
        let pass = |entry_point: &str, bindings: &'static [u32]| Pass {
            pipeline: device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: None,
                module: &shader,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            }),
            bindings,
        };
        let processor = Self {
            device: device.clone(),
            queue: queue.clone(),
            gather: pass("gather", &[0, 3, 4, 6]),
            pull_window: pass("pull_window", &[2, 3, 4, 5, 6]),
            pull_level: pass("pull_level", &[5, 6]),
            push_level: pass("push_level", &[5, 6]),
            composite: pass("composite", &[1, 2, 3, 4, 5, 6]),
            budget: crate::spatial::resources::DEFAULT_BUDGET,
        };
        if let Some(error) = scopes.finish() {
            return Err(invalid(&error.to_string()));
        }
        Ok(processor)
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
        check_cancel(cancellation)?;
        if texture.format() != wgpu::TextureFormat::Rgba32Float
            || !texture.usage().contains(
                wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            )
        {
            return Err(invalid(
                "retouch needs an Rgba32Float texture with texture and storage binding",
            ));
        }
        let (width, height) = (texture.width(), texture.height());
        let placed = place_spots(spots, width as usize, height as usize)
            .map_err(|error| invalid(&error.to_string()))?;
        if placed.is_empty() {
            return Ok(());
        }
        let scopes = crate::error_scopes::ErrorScopes::push(&self.device);
        let sampled = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let result = (|| {
            let scratch = Scratch::new(&self.device, &placed, self.budget)?;
            for spot in &placed {
                check_cancel(cancellation)?;
                self.apply_spot(&sampled, &scratch, spot, [width, height])?;
            }
            Ok(())
        })();
        let waited = self.wait();
        if let Some(error) = scopes.finish() {
            return Err(invalid(&error.to_string()));
        }
        result.and(waited)
    }

    /// Encodes and submits the passes of one spot.
    fn apply_spot(
        &self,
        image: &wgpu::TextureView,
        scratch: &Scratch,
        spot: &PlacedSpot,
        image_size: [u32; 2],
    ) -> Result<(), GpuPreviewError> {
        let window = [
            to_u32(spot.columns.start)?,
            to_u32(spot.rows.start)?,
            to_u32(spot.columns.len())?,
            to_u32(spot.rows.len())?,
        ];
        let heal = spot.mode == RetouchMode::Heal;
        let levels = pyramid_levels(window[2], window[3]);
        let base = Dispatch {
            window,
            offset: [to_i32(spot.offset[0])?, to_i32(spot.offset[1])?],
            image: image_size,
            opacity: spot.opacity,
            heal: u32::from(heal),
            log_offset: HEAL_LOG_OFFSET,
            coarse: level_words(levels[0]),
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
        let resources = Resources {
            image,
            alpha: &alpha,
            scratch,
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("retouch spot"),
            });
        let (window_width, window_height) = (window[2], window[3]);
        self.dispatch(
            &mut encoder,
            &self.gather,
            &resources,
            base,
            [window_width, window_height],
        );
        if heal {
            self.dispatch(
                &mut encoder,
                &self.pull_window,
                &resources,
                base,
                [levels[0].width, levels[0].height],
            );
            for pair in levels.windows(2) {
                let parameters = Dispatch {
                    fine: level_words(pair[0]),
                    coarse: level_words(pair[1]),
                    ..base
                };
                let size = [pair[1].width, pair[1].height];
                self.dispatch(&mut encoder, &self.pull_level, &resources, parameters, size);
            }
            for pair in levels.windows(2).rev() {
                let parameters = Dispatch {
                    fine: level_words(pair[0]),
                    coarse: level_words(pair[1]),
                    ..base
                };
                let size = [pair[0].width, pair[0].height];
                self.dispatch(&mut encoder, &self.push_level, &resources, parameters, size);
            }
        }
        self.dispatch(
            &mut encoder,
            &self.composite,
            &resources,
            base,
            [window_width, window_height],
        );
        self.queue.submit([encoder.finish()]);
        Ok(())
    }

    /// Encodes one pass over `size` texels with its own parameters.
    fn dispatch(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pass: &Pass,
        resources: &Resources<'_>,
        parameters: Dispatch,
        size: [u32; 2],
    ) {
        let uniform = initialized_buffer(
            &self.device,
            &self.queue,
            &wgpu::util::BufferInitDescriptor {
                label: Some("retouch dispatch parameters"),
                contents: bytemuck::bytes_of(&parameters),
                usage: wgpu::BufferUsages::UNIFORM,
            },
        );
        let entries: Vec<_> = pass
            .bindings
            .iter()
            .map(|&binding| wgpu::BindGroupEntry {
                binding,
                resource: resources.binding(binding, &uniform),
            })
            .collect();
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("retouch bindings"),
            layout: &pass.pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut compute = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("retouch pass"),
            timestamp_writes: None,
        });
        compute.set_pipeline(&pass.pipeline);
        compute.set_bind_group(0, &bind_group, &[]);
        compute.dispatch_workgroups(
            size[0].div_ceil(WORKGROUP_EDGE),
            size[1].div_ceil(WORKGROUP_EDGE),
            1,
        );
    }

    fn wait(&self) -> Result<(), GpuPreviewError> {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map(|_| ())
            .map_err(|error| GpuPreviewError::Synchronization {
                reason: format!("{error:?}"),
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
        budget: u64,
    ) -> Result<Self, GpuPreviewError> {
        let mut window_texels = 1u64;
        let mut pyramid_texels = 1u64;
        for spot in placed {
            let (width, height) = (to_u32(spot.columns.len())?, to_u32(spot.rows.len())?);
            window_texels = window_texels.max(u64::from(width) * u64::from(height));
            if spot.mode == RetouchMode::Heal {
                let last = pyramid_levels(width, height)
                    .last()
                    .map_or(0, |level| level.start + level.width * level.height);
                pyramid_texels = pyramid_texels.max(u64::from(last));
            }
        }
        let (window_bytes, pyramid_bytes) =
            (window_texels * TEXEL_BYTES, pyramid_texels * TEXEL_BYTES);
        let limit = device.limits().max_storage_buffer_binding_size;
        if window_bytes > limit {
            return Err(GpuPreviewError::OverBudget {
                reason: format!(
                    "a retouch spot window of {window_texels} pixels exceeds the device's storage binding limit"
                ),
            });
        }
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

/// What the passes of one spot bind.
struct Resources<'a> {
    image: &'a wgpu::TextureView,
    alpha: &'a wgpu::Buffer,
    scratch: &'a Scratch,
}

impl<'a> Resources<'a> {
    fn binding(&self, binding: u32, uniform: &'a wgpu::Buffer) -> wgpu::BindingResource<'a> {
        match binding {
            0 | 1 => wgpu::BindingResource::TextureView(self.image),
            2 => self.alpha.as_entire_binding(),
            3 => self.scratch.target.as_entire_binding(),
            4 => self.scratch.source.as_entire_binding(),
            5 => self.scratch.pyramid.as_entire_binding(),
            _ => uniform.as_entire_binding(),
        }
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
