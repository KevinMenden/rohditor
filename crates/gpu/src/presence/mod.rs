//! **Presence** (texture, clarity and dehaze) in the color pass.
//!
//! The sliders look at a pixel's surroundings after every per-pixel adjustment. Holding the
//! adjusted image for that would cost as much memory as the resident camera planes, so it is
//! never stored: [`GpuPreviewProcessor::prepare_presence`] develops the frame once per slider,
//! keeps only what the slider needs (a coarse haze grid, or one blurred luma plane), and the
//! color pass develops each pixel again and applies the sliders to it (`presence.wgsl`).
//!
//! The planes cover the whole developed frame, whatever the crop, like the CPU reference
//! (`rohditor_detail::apply_presence`).

mod passes;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod timing_tests;

use std::sync::{Mutex, PoisonError};

use rohditor_core::CancellationToken;
use rohditor_detail::{HazeGrid, PresenceSizes};
use rohditor_edit::{EditRecipe, MaskShape};

use crate::GpuPreviewError;
use crate::local_detail::{FullImages, ReducedImages};
use crate::memory::{MemoryBudget, Reservation};
use crate::preview::processor::{GpuPreviewProcessor, extent};
use passes::Pipelines;

/// Lines of a plane that are blurred at a time, the height of the scratch texture.
const BLUR_BAND_LINES: u32 = 512;

/// Which sliders a recipe or its mask layers set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PresenceSliders {
    texture: bool,
    clarity: bool,
    dehaze: bool,
}

impl PresenceSliders {
    pub(crate) fn of(recipe: &EditRecipe) -> Self {
        let [texture, clarity, dehaze] = recipe.presence_sliders_set();
        Self {
            texture,
            clarity,
            dehaze,
        }
    }

    /// The `PRESENCE_*` bits of `presence.wgsl`.
    pub(crate) fn bits(self) -> u32 {
        u32::from(self.texture) | u32::from(self.clarity) << 1 | u32::from(self.dehaze) << 2
    }

    const fn any(self) -> bool {
        self.texture || self.clarity || self.dehaze
    }
}

/// The three textures the color pass binds. A slider that is not set, or not prepared yet, has
/// an empty one, which the shader does not read.
#[derive(Clone)]
pub(crate) struct PresenceViews {
    haze: wgpu::TextureView,
    clarity: wgpu::TextureView,
    texture: wgpu::TextureView,
}

impl PresenceViews {
    fn empty(device: &wgpu::Device) -> Self {
        let view = create_texture(device, (1, 2), wgpu::TextureFormat::Rgba32Float);
        Self {
            haze: view.clone(),
            clarity: view.clone(),
            texture: view,
        }
    }

    /// Bindings 9 to 11 of the color group.
    pub(crate) fn entries(&self) -> [wgpu::BindGroupEntry<'_>; 3] {
        [(9, &self.haze), (10, &self.clarity), (11, &self.texture)].map(|(binding, view)| {
            wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view),
            }
        })
    }
}

/// The textures of one frame size and set of sliders, and the memory they hold.
pub(crate) struct PresencePlanes {
    pub(crate) views: PresenceViews,
    /// See `blur.wgsl`; as long as the longest line. Empty without clarity and texture.
    scratch: wgpu::TextureView,
    frame: (u32, u32),
    sliders: PresenceSliders,
    memory: Option<Reservation>,
}

impl PresencePlanes {
    fn new(
        device: &wgpu::Device,
        frame: (u32, u32),
        sliders: PresenceSliders,
        empty: &PresenceViews,
        budget: MemoryBudget,
    ) -> Result<Self, GpuPreviewError> {
        let mut planes = Self {
            views: empty.clone(),
            scratch: empty.texture.clone(),
            frame,
            sliders,
            memory: None,
        };
        if !sliders.any() {
            return Ok(planes);
        }
        let blurred = u64::from(sliders.clarity) + u64::from(sliders.texture);
        let scratch = (frame.0.max(frame.1), BLUR_BAND_LINES);
        let haze = PresenceSizes::new(frame.0 as usize, frame.1 as usize).haze;
        let plane_bytes = u64::from(frame.0) * u64::from(frame.1) * 4;
        let mut bytes = blurred * plane_bytes;
        if blurred > 0 {
            bytes += u64::from(scratch.0) * u64::from(scratch.1) * 4;
        }
        if sliders.dehaze {
            bytes += haze_bytes(haze);
        }
        planes.memory = Some(Reservation::try_new(bytes, budget)?);
        let r32 = wgpu::TextureFormat::R32Float;
        if sliders.dehaze {
            // The atmospheric light has a row of its own below the grid.
            let size = (haze.width as u32, haze.height as u32 + 1);
            planes.views.haze = create_texture(device, size, wgpu::TextureFormat::Rgba32Float);
        }
        if sliders.clarity {
            planes.views.clarity = create_texture(device, frame, r32);
        }
        if sliders.texture {
            planes.views.texture = create_texture(device, frame, r32);
        }
        if blurred > 0 {
            planes.scratch = create_texture(device, scratch, r32);
        }
        Ok(planes)
    }

    pub(crate) fn reserved_bytes(&self) -> u64 {
        self.memory.as_ref().map_or(0, Reservation::bytes)
    }
}

/// The grid texture, and the buffers that `haze.wgsl` works in.
const fn haze_bytes(grid: HazeGrid) -> u64 {
    (grid.width * (grid.height + 1) * 16 + grid.width * grid.height * 32 + 8 * 1024) as u64
}

fn create_texture(
    device: &wgpu::Device,
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rohditor presence plane"),
        size: extent(size),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

/// What a processor keeps for presence between renders.
pub(crate) struct PresenceStage {
    empty: PresenceViews,
    pipelines: Pipelines,
    /// The planes of the fit preview, reused while a slider moves.
    fit: Mutex<Option<PresencePlanes>>,
}

impl PresenceStage {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        Self {
            empty: PresenceViews::empty(device),
            pipelines: Pipelines::default(),
            fit: Mutex::default(),
        }
    }
}

/// The developed frame before color.
#[derive(Clone, Copy)]
pub(crate) enum PresenceSource<'a> {
    /// One camera-native texture.
    Reduced(ReducedImages<'a>),
    /// Resident full-resolution planes, whose optics the color pass applies.
    Full(FullImages<'a>),
}

impl GpuPreviewProcessor {
    /// The presence textures of a fit preview, whose masks have their `coverage` planes for the
    /// whole frame. Only submits work: the UI thread never waits for it.
    ///
    /// The parameters and tables of `recipe` must be uploaded already.
    pub(crate) fn prepare_fit_presence(
        &self,
        source: ReducedImages<'_>,
        frame: (u32, u32),
        recipe: &EditRecipe,
        coverage: Option<&wgpu::TextureView>,
        refined: &wgpu::TextureView,
    ) -> Result<PresenceViews, GpuPreviewError> {
        let stage = &self.presence;
        let sliders = PresenceSliders::of(recipe);
        let mut fit = stage.fit.lock().unwrap_or_else(PoisonError::into_inner);
        if !(fit.as_ref()).is_some_and(|planes| (planes.frame, planes.sliders) == (frame, sliders))
        {
            // Release the old planes first: the budget must not have to fit both.
            *fit = None;
            if !sliders.any() {
                return Ok(stage.empty.clone());
            }
            let (device, budget) = (&self.device, self.budget);
            *fit = Some(PresencePlanes::new(
                device,
                frame,
                sliders,
                &stage.empty,
                budget,
            )?);
        }
        let planes = fit.as_ref().expect("the planes were just ensured");
        self.record_fit_presence(PresenceSource::Reduced(source), planes, coverage, refined)?;
        Ok(planes.views.clone())
    }

    /// The presence textures of a full-resolution render, prepared in bands of completed work
    /// between which it can be cancelled. `shapes` are the masks that need coverage planes.
    ///
    /// The parameters and tables of `recipe` must be uploaded already. This moves the coverage
    /// origin in the parameters, which every band of the render that follows sets again.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_presence(
        &self,
        source: PresenceSource<'_>,
        frame: (u32, u32),
        recipe: &EditRecipe,
        shapes: &[&MaskShape],
        refined: &wgpu::TextureView,
        cancellation: &CancellationToken,
    ) -> Result<PresencePlanes, GpuPreviewError> {
        let planes = PresencePlanes::new(
            &self.device,
            frame,
            PresenceSliders::of(recipe),
            &self.presence.empty,
            self.budget,
        )?;
        if planes.sliders.any() {
            self.record_banded_presence(source, &planes, shapes, refined, cancellation)?;
        }
        Ok(planes)
    }
}
