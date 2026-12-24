//! Retouch spots on resident sources.
//!
//! The CPU applies the spots to the Base, after the camera color conversion and before every
//! adjustment. The resident sources are camera-native and their color is applied by the final
//! shader, so a recipe with visible spots converts its source to the working space first
//! (`working_space.wgsl`), applies the spots there ([`GpuRetouchProcessor`]) and then renders it
//! without a camera conversion. [`WorkingBase`] records what the source was made for.

use std::sync::Arc;
use std::time::Instant;

use rohditor_core::{CancellationToken, SpatialCompletionDescription, resolve_camera_color};
use rohditor_edit::EditRecipe;
use rohditor_image::CameraCalibration;

use super::source::ResidentCameraPlanes;
use super::working_base::WorkingBase;
use super::{
    GpuSpatialFullSource, GpuSpatialPreview, GpuSpatialProcessor, SpatialMetrics, check_cancel,
    invalid,
};
use crate::preview::parameters::{
    PARAMETER_WORDS, PROFILE_LOOK_TABLE_OFFSET_FLOATS, RenderColor, camera_color_parameters,
    create_profile_tables, write_profile_tables,
};
use crate::{
    GpuPreviewError, GpuRetouchProcessor,
    memory::{MemoryBudget, Reservation},
};

/// Edge of the regions the full-resolution source is converted in, in pixels. Every region is
/// one submission, the unit of cancellation.
const REGION_EDGE: usize = 1024;

/// The conversion to the working space and the spots themselves. Built for the first recipe
/// with a visible spot.
pub(super) struct RetouchStage {
    convert_preview: wgpu::ComputePipeline,
    convert_region: wgpu::ComputePipeline,
    parameters: wgpu::Buffer,
    profile_tables: wgpu::Buffer,
    spots: GpuRetouchProcessor,
    _memory: Reservation,
}

impl RetouchStage {
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        budget: MemoryBudget,
    ) -> Result<Self, GpuPreviewError> {
        let table_bytes = 2 * PROFILE_LOOK_TABLE_OFFSET_FLOATS * size_of::<f32>();
        let memory = Reservation::try_new(table_bytes as u64, budget)?;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("conversion to the working space"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../preview.wgsl"),
                    "\n",
                    include_str!("../color_adjustments.wgsl"),
                    "\n",
                    include_str!("../lut/lut.wgsl"),
                    "\n",
                    include_str!("../effects.wgsl"),
                    "\n",
                    include_str!("../masks/masks.wgsl"),
                    "\n",
                    include_str!("spatial.wgsl"),
                    "\n",
                    include_str!("developed_sample.wgsl"),
                    "\n",
                    include_str!("bake_region.wgsl"),
                    "\n",
                    include_str!("working_space.wgsl")
                )
                .into(),
            ),
        });
        let pipeline = |entry_point| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: None,
                module: &module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Ok(Self {
            convert_preview: pipeline("convert_preview"),
            convert_region: pipeline("convert_region"),
            parameters: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("working space conversion parameters"),
                size: (PARAMETER_WORDS * size_of::<u32>()) as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            profile_tables: create_profile_tables(device),
            spots: GpuRetouchProcessor::new(device, queue)?.with_budget(budget.whole_pool()),
            _memory: memory,
        })
    }

    /// Upload the camera color of `recipe` for the next conversion.
    fn write_color(
        &self,
        queue: &wgpu::Queue,
        calibration: &CameraCalibration,
        recipe: &EditRecipe,
    ) -> Result<(), GpuPreviewError> {
        let color = RenderColor::from(
            resolve_camera_color(
                calibration,
                &recipe.color.camera_profile,
                recipe.color.white_balance,
            )
            .map_err(|error| invalid(&error.to_string()))?,
        );
        queue.write_buffer(
            &self.parameters,
            0,
            bytemuck::cast_slice(&camera_color_parameters(&color)),
        );
        if let Some(look) = &color.profile_look {
            write_profile_tables(queue, &self.profile_tables, look);
        }
        Ok(())
    }

    /// Group 0 of a conversion pipeline: the color, and the texture `convert_preview` reads.
    fn color_group(
        &self,
        device: &wgpu::Device,
        pipeline: &wgpu::ComputePipeline,
        source: Option<&wgpu::TextureView>,
    ) -> wgpu::BindGroup {
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 3,
                resource: self.parameters.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: self.profile_tables.as_entire_binding(),
            },
        ];
        entries.extend(source.map(|view| wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(view),
        }));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("working space conversion color"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        })
    }
}

impl GpuSpatialProcessor {
    /// The fit-size `preview` with the visible spots of `recipe` applied, or `preview` itself
    /// when there are none.
    ///
    /// # Errors
    /// [`GpuPreviewError::OverBudget`] when the second texture or a spot does not fit the GPU
    /// budget (render the recipe on the CPU), and [`GpuPreviewError::Cancelled`].
    pub fn retouch_preview(
        &mut self,
        preview: GpuSpatialPreview,
        recipe: &EditRecipe,
        metrics: &mut SpatialMetrics,
        cancellation: &CancellationToken,
    ) -> Result<GpuSpatialPreview, GpuPreviewError> {
        let Some(working) = WorkingBase::for_recipe(recipe) else {
            return Ok(preview);
        };
        let started = Instant::now();
        let bytes = preview._memory.bytes();
        let result = self.with_retouch_stage(|processor, stage| {
            let converted = processor.convert_preview(stage, &preview, recipe, cancellation)?;
            // The camera-native texture is no longer needed while the spots are applied.
            drop(preview);
            stage
                .spots
                .apply(&converted.texture, working.spots(), cancellation)?;
            Ok(GpuSpatialPreview {
                working: Some(working),
                ..converted
            })
        })?;
        metrics.retouch = started.elapsed();
        metrics.estimated_gpu_bytes = metrics.estimated_gpu_bytes.max(2 * bytes);
        metrics.submissions += 1;
        Ok(result)
    }

    /// The full-resolution `source` with the visible spots of `recipe` applied, or `source`
    /// itself when there are none. Optics are baked into the result, because the spots are
    /// placed on corrected pixels. Reuses the planes of `source` when nothing else holds them
    /// and no optics have to be read from them, otherwise it needs a second set.
    ///
    /// # Errors
    /// As [`Self::retouch_preview`].
    pub fn retouch_full(
        &mut self,
        source: GpuSpatialFullSource,
        recipe: &EditRecipe,
        metrics: &mut SpatialMetrics,
        cancellation: &CancellationToken,
    ) -> Result<GpuSpatialFullSource, GpuPreviewError> {
        let Some(working) = WorkingBase::for_recipe(recipe) else {
            return Ok(source);
        };
        let started = Instant::now();
        let resident = source.estimated_bytes();
        let in_place = source.description.optics().execution().is_none()
            && Arc::strong_count(&source.planes) == 1;
        let result = self.with_retouch_stage(|processor, stage| {
            let planes = if in_place {
                Arc::clone(&source.planes)
            } else {
                Arc::new(ResidentCameraPlanes::with_budget(
                    &processor.device,
                    source.planes.layout,
                    processor.budget,
                )?)
            };
            processor.convert_planes(stage, &source, &planes, recipe, cancellation)?;
            let description = source.description.clone().with_optics_baked();
            drop(source);
            stage
                .spots
                .apply_to_planes(&planes, working.spots(), cancellation)?;
            Ok(GpuSpatialFullSource {
                planes,
                description,
                working: Some(working),
            })
        })?;
        let regions = region_count(result.dimensions());
        metrics.retouch = started.elapsed();
        metrics.estimated_gpu_bytes = metrics
            .estimated_gpu_bytes
            .max(resident * if in_place { 1 } else { 2 } + REGION_BYTES);
        metrics.readback_bytes += 4;
        metrics.submissions += regions as u32 + 1;
        Ok(result)
    }

    /// Run `render` with the retouch stage, built on first use, in a GPU error scope.
    fn with_retouch_stage<T>(
        &mut self,
        render: impl FnOnce(&Self, &RetouchStage) -> Result<T, GpuPreviewError>,
    ) -> Result<T, GpuPreviewError> {
        let scopes = crate::error_scopes::ErrorScopes::push(&self.device);
        let stage = match self.retouch.take() {
            Some(stage) => Ok(stage),
            None => RetouchStage::new(&self.device, &self.queue, self.budget),
        };
        let result = stage.and_then(|stage| {
            let result = render(self, &stage);
            self.retouch = Some(stage);
            result
        });
        if let Some(error) = scopes.finish() {
            // The stage itself may be what failed.
            self.retouch = None;
            return Err(invalid(&error.to_string()));
        }
        result
    }

    /// A copy of `preview` in the working space.
    fn convert_preview(
        &self,
        stage: &RetouchStage,
        preview: &GpuSpatialPreview,
        recipe: &EditRecipe,
        cancellation: &CancellationToken,
    ) -> Result<GpuSpatialPreview, GpuPreviewError> {
        check_cancel(cancellation)?;
        stage.write_color(&self.queue, preview.description.calibration(), recipe)?;
        let memory = Reservation::try_new(preview._memory.bytes(), self.budget)?;
        let size = preview.texture.size();
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("retouched preview source"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: preview.texture.format(),
            usage: preview.texture.usage(),
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let color = stage.color_group(&self.device, &stage.convert_preview, Some(&preview.view));
        let output = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("retouched preview source"),
            layout: &stage.convert_preview.get_bind_group_layout(1),
            entries: &[wgpu::BindGroupEntry {
                binding: 9,
                resource: wgpu::BindingResource::TextureView(&view),
            }],
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("preview to the working space"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("preview to the working space"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&stage.convert_preview);
            pass.set_bind_group(0, &color, &[]);
            pass.set_bind_group(1, &output, &[]);
            pass.dispatch_workgroups(size.width.div_ceil(16), size.height.div_ceil(16), 1);
        }
        self.queue.submit([encoder.finish()]);
        // The caller releases the input texture, so it must not be in use anymore.
        self.wait(cancellation)?;
        Ok(GpuSpatialPreview {
            _memory: memory,
            texture,
            view,
            description: preview.description.clone(),
            working: None,
        })
    }

    /// Write the optics output of `source` to `planes` in the working space, region by region.
    /// Without optics every pixel only reads itself, so `planes` may be those of `source`.
    fn convert_planes(
        &self,
        stage: &RetouchStage,
        source: &GpuSpatialFullSource,
        planes: &ResidentCameraPlanes,
        recipe: &EditRecipe,
        cancellation: &CancellationToken,
    ) -> Result<(), GpuPreviewError> {
        let description: &SpatialCompletionDescription = &source.description;
        stage.write_color(&self.queue, description.calibration(), recipe)?;
        let _scratch = Reservation::try_new(REGION_BYTES, self.budget)?;
        let rgb = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("working space region"),
            size: REGION_BYTES,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let color = stage.color_group(&self.device, &stage.convert_region, None);
        let pass = self.region_pass(
            &stage.convert_region,
            &color,
            &source.planes,
            description.optics().execution(),
        );
        let (width, height) = source.dimensions();
        for top in (0..height).step_by(REGION_EDGE) {
            for left in (0..width).step_by(REGION_EDGE) {
                check_cancel(cancellation)?;
                let region_width = REGION_EDGE.min(width - left);
                let region_height = REGION_EDGE.min(height - top);
                let mut encoder =
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("region to the working space"),
                        });
                self.encode_region(
                    &mut encoder,
                    &pass,
                    &rgb,
                    [left, top, region_width, region_height],
                );
                self.scatter.encode(
                    &self.device,
                    &self.queue,
                    &mut encoder,
                    &rgb,
                    planes,
                    region_width,
                    left,
                    top,
                    left,
                    top,
                    region_width,
                    region_height,
                )?;
                self.queue.submit([encoder.finish()]);
                self.wait(cancellation)?;
            }
        }
        self.check_region_failure(&pass, cancellation)
    }
}

/// Bytes of the interleaved RGB of one region.
const REGION_BYTES: u64 = (REGION_EDGE * REGION_EDGE * 12) as u64;

fn region_count((width, height): (usize, usize)) -> usize {
    width.div_ceil(REGION_EDGE) * height.div_ceil(REGION_EDGE)
}
