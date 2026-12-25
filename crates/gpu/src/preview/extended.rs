//! The extended-range (HDR) rendition of the preview, for a frontend with an HDR surface.
//!
//! It is a second render of the same source and recipe, next to the SDR frame and never instead
//! of it: the GPU counterpart of [`rohditor_core::CpuPipeline::render_extended_export`], with the
//! shader stages of the gain-map export. Nothing here costs an SDR-only frontend anything: the
//! pipelines are built for the first extended frame.

use std::sync::OnceLock;

use half::f16;
use rohditor_core::{CancellationToken, OutputPolicy, PipelineError};
use rohditor_edit::EditRecipe;

use super::processor::{
    GpuPreviewProcessor, PreviewShaders, RenderTarget, extent, invalid_input, view_entry,
};
use super::upload::GpuPreviewSource;
use crate::GpuPreviewError;
use crate::memory::Reservation;

/// Bytes of one `Rgba16Float` pixel.
const PIXEL_BYTES: u64 = 8;

/// The extended-range (HDR) rendition of a preview, as **Extended linear RGB**: BT.709 primaries,
/// linear, 1.0 at SDR white and at most [`Self::headroom`].
pub struct GpuExtendedFrame {
    _memory: Reservation,
    view: wgpu::TextureView,
    output_dimensions: (u32, u32),
    headroom: f32,
}

impl GpuExtendedFrame {
    /// The oriented `Rgba16Float` texture view, ready to sample on the shared device.
    #[must_use]
    pub const fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    /// Dimensions after physical orientation.
    #[must_use]
    pub const fn output_dimensions(&self) -> (u32, u32) {
        self.output_dimensions
    }

    /// The linear headroom the frame was rendered for, its largest possible value.
    #[must_use]
    pub const fn headroom(&self) -> f32 {
        self.headroom
    }
}

/// The pipelines of the extended rendition, built when first used.
pub(super) struct ExtendedPipelines {
    shaders: PreviewShaders,
    fit: OnceLock<wgpu::ComputePipeline>,
    full: OnceLock<wgpu::ComputePipeline>,
}

impl ExtendedPipelines {
    pub(super) const fn new(shaders: PreviewShaders) -> Self {
        Self {
            shaders,
            fit: OnceLock::new(),
            full: OnceLock::new(),
        }
    }

    fn fit(&self, device: &wgpu::Device) -> &wgpu::ComputePipeline {
        (self.fit)
            .get_or_init(|| create_pipeline(device, &self.shaders.fit, "develop_preview_extended"))
    }

    fn full(&self, device: &wgpu::Device) -> &wgpu::ComputePipeline {
        self.full.get_or_init(|| {
            create_pipeline(device, &self.shaders.full, "develop_spatial_full_extended")
        })
    }
}

fn create_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    entry_point: &str,
) -> wgpu::ComputePipeline {
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry_point),
        layout: None,
        module,
        entry_point: Some(entry_point),
        compilation_options: Default::default(),
        cache: None,
    })
}

impl GpuPreviewProcessor {
    /// Render the extended-range rendition of a fit preview up to the linear `headroom`, the
    /// brightest value relative to SDR white. Like [`Self::render`], which renders the SDR one,
    /// it only submits work, and it reuses the texture of a prior frame of the same size.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::render`], and when `headroom` is below 1.0 or too large for the
    /// texture format.
    pub fn render_extended(
        &self,
        source: &GpuPreviewSource,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        headroom: f32,
        reusable: Option<GpuExtendedFrame>,
    ) -> Result<GpuExtendedFrame, GpuPreviewError> {
        validate_headroom(headroom)?;
        let plan = self.plan_fit(source, recipe, false)?;
        let frame = self.extended_frame(plan.output_dimensions, headroom, reusable)?;
        let target = RenderTarget {
            pipeline: self.extended.fit(&self.device),
            textures: &[view_entry(15, &frame.view)],
            headroom: Some(headroom),
        };
        self.develop_fit(&plan, recipe, output_policy, target)?;
        Ok(frame)
    }

    /// [`Self::render_extended`] at Source 1:1, in completed row bands between which it can be
    /// cancelled like [`Self::render_spatial_full_cancellable`].
    ///
    /// # Errors
    ///
    /// Fails like [`Self::render_spatial_full_cancellable`], and when `headroom` is below 1.0 or
    /// too large for the texture format.
    pub fn render_spatial_full_extended(
        &self,
        source: &crate::GpuSpatialFullSource,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        headroom: f32,
        reusable: Option<GpuExtendedFrame>,
        cancellation: &CancellationToken,
    ) -> Result<GpuExtendedFrame, GpuPreviewError> {
        validate_headroom(headroom)?;
        self.with_full_error_scopes(cancellation, || {
            let plan = self.plan_full(source, recipe, PIXEL_BYTES)?;
            let frame = self.extended_frame(plan.output_dimensions, headroom, reusable)?;
            let target = RenderTarget {
                pipeline: self.extended.full(&self.device),
                textures: &[view_entry(9, &frame.view)],
                headroom: Some(headroom),
            };
            self.develop_full(&plan, recipe, output_policy, target, cancellation)?;
            Ok(frame)
        })
    }

    /// The texture of `reusable` when it has the right size, otherwise a new one.
    fn extended_frame(
        &self,
        output_dimensions: (u32, u32),
        headroom: f32,
        reusable: Option<GpuExtendedFrame>,
    ) -> Result<GpuExtendedFrame, GpuPreviewError> {
        if let Some(frame) = reusable
            && frame.output_dimensions == output_dimensions
        {
            return Ok(GpuExtendedFrame { headroom, ..frame });
        }
        let (width, height) = output_dimensions;
        let memory = Reservation::try_new(
            u64::from(width) * u64::from(height) * PIXEL_BYTES,
            self.budget,
        )?;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rohditor GPU extended linear preview"),
            size: extent(output_dimensions),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | if cfg!(test) {
                    wgpu::TextureUsages::COPY_SRC
                } else {
                    wgpu::TextureUsages::empty()
                },
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Ok(GpuExtendedFrame {
            _memory: memory,
            view,
            output_dimensions,
            headroom,
        })
    }
}

/// The range the CPU reference accepts, up to what half floats hold.
fn validate_headroom(headroom: f32) -> Result<(), GpuPreviewError> {
    if (1.0..=f16::MAX.to_f32()).contains(&headroom) {
        Ok(())
    } else {
        Err(invalid_input(PipelineError::InvalidHeadroom { headroom }))
    }
}
