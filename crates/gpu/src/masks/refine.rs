//! Edge-aware refinement of mask layers on the GPU with a guided filter.
//!
//! Matches `rohditor_mask::refine_alpha` and `rohditor_core::cpu::refined_masks`: for each active
//! mask layer with active edge refinement, evaluates its unrefined alpha at full opacity against
//! the encoded luminance guide of the working-space image before global exposure and base
//! rendering, runs a clipped-border separable box guided filter, and stores the result in a
//! `R32Float` `D2Array` texture slice indexed by `MASK_REFINED_WORD - 1` in `masks.wgsl`.
//!
//! Scratch planes (`mean_guide`, `mean_guide_sq`, `cross`, and the banded blur scratch texture)
//! are allocated for the duration of refinement and released immediately afterwards; only the
//! compact output `D2Array` stays alive for the render. On fit previews, the output slices are
//! cached between renders so moving exposure, opacity, or unrelated sliders submits no work.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock, PoisonError};

use rohditor_core::{CancellationToken, OutputGeometry};
use rohditor_edit::{EdgeRefinement, EditRecipe, MaskComponent, MaskShape};
use rohditor_image::Orientation;
use wgpu::util::BufferInitDescriptor;

use crate::GpuPreviewError;
use crate::local_detail::ReducedImages;
use crate::masks::coverage::BandCoverage;
use crate::memory::{MemoryBudget, Reservation, initialized_buffer};
use crate::presence::PresenceSource;
use crate::preview::parameters::RenderColor;
use crate::preview::processor::{CameraBindings, GpuPreviewProcessor, WORKGROUP_EDGE, extent};
use crate::shaders::color_shader;

/// Rows of the developed frame per submission during cancellable full-resolution refinement.
const DEVELOP_BAND_ROWS: u32 = 128;
/// Lines of a plane processed at a time by `refine_box.wgsl` (the height of the scratch texture).
const BLUR_BAND_LINES: u32 = 512;
/// Lines and samples per workgroup of `refine_box.wgsl`.
const BOX_LINES: u32 = 64;
const BOX_CHUNK: u32 = 128;

/// An active mask layer that needs an edge-refined alpha plane.
struct RefinedLayer<'a> {
    /// Index among active layers in the packed mask tables (`masks/tables.rs`).
    active_index: usize,
    /// Slice index in the output `D2Array` texture (`MASK_REFINED_WORD - 1`).
    slice_index: u32,
    radius: u32,
    strength: f32,
    components: &'a [MaskComponent],
    refine: EdgeRefinement,
    has_range_components: bool,
}

impl<'a> RefinedLayer<'a> {
    fn from_recipe(recipe: &'a EditRecipe, frame: (u32, u32)) -> Vec<Self> {
        let long_edge = frame.0.max(frame.1) as f32;
        let mut active_index = 0usize;
        let mut layers = Vec::new();
        for layer in &recipe.local.layers {
            if !layer.is_active() {
                continue;
            }
            if layer.refine.is_active() {
                let radius = ((layer.refine.radius * long_edge).round() as u32).max(1);
                let has_range_components = layer
                    .components
                    .iter()
                    .any(|c| matches!(c.shape, MaskShape::Luminance(_) | MaskShape::Color(_)));
                layers.push(Self {
                    active_index,
                    slice_index: layers.len() as u32,
                    radius,
                    strength: layer.refine.strength,
                    components: &layer.components,
                    refine: layer.refine,
                    has_range_components,
                });
            }
            active_index += 1;
        }
        layers
    }

    fn cache_key(&self) -> SliceKey {
        SliceKey {
            components: self.components.to_vec(),
            refine: self.refine,
            has_range_components: self.has_range_components,
        }
    }
}

#[derive(Clone, PartialEq)]
struct SliceKey {
    components: Vec<MaskComponent>,
    refine: EdgeRefinement,
    has_range_components: bool,
}

/// Output `R32Float` `D2Array` texture holding one refined alpha plane per refined layer.
pub(crate) struct RefinedMaskPlanes {
    pub(crate) view: wgpu::TextureView,
    memory: Option<Reservation>,
}

impl RefinedMaskPlanes {
    pub(crate) fn empty(view: wgpu::TextureView) -> Self {
        Self { view, memory: None }
    }

    pub(crate) fn reserved_bytes(&self) -> u64 {
        self.memory.as_ref().map_or(0, Reservation::bytes)
    }
}

/// Cached fit-preview refined planes and the inputs each slice depends on.
struct FitRefinedCache {
    source_id: u64,
    frame: (u32, u32),
    color: RenderColor,
    texture: wgpu::Texture,
    array_view: wgpu::TextureView,
    slice_views: Vec<wgpu::TextureView>,
    slices: Vec<SliceKey>,
    _memory: Reservation,
}

/// Pipelines for mask edge refinement, built lazily on first use.
#[derive(Default)]
struct Pipelines {
    eval_group1_layout: OnceLock<wgpu::BindGroupLayout>,
    reduced: OnceLock<EvalPipelines>,
    full: OnceLock<EvalPipelines>,
    box_pass: OnceLock<BoxPipelines>,
}

struct EvalPipelines {
    group0_layout: wgpu::BindGroupLayout,
    group2_layout: Option<wgpu::BindGroupLayout>,
    write_guide: wgpu::ComputePipeline,
    write_alpha_and_cross: wgpu::ComputePipeline,
    write_refined: wgpu::ComputePipeline,
}

impl EvalPipelines {
    fn new(
        device: &wgpu::Device,
        group1_layout: &wgpu::BindGroupLayout,
        shader: &'static str,
        is_full: bool,
    ) -> Self {
        let mut group0_entries = Vec::with_capacity(6);
        if !is_full {
            group0_entries.push(sampled_2d_entry(0));
        }
        group0_entries.extend([
            uniform_entry(3),
            storage_ro_entry(4),
            storage_ro_entry(5),
            storage_ro_entry(6),
            wgpu::BindGroupLayoutEntry {
                binding: 7,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Uint,
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
        ]);
        let group0_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rohditor mask refine eval group 0"),
            entries: &group0_entries,
        });
        let full_group2_layout = is_full.then(|| {
            let mut entries = Vec::with_capacity(11);
            for binding in 0..3 {
                entries.push(sampled_2d_array_entry(binding));
            }
            entries.push(uniform_entry(3));
            entries.push(storage_rw_entry(4));
            for binding in 5..=10 {
                entries.push(sampled_2d_array_entry(binding));
            }
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("rohditor mask refine eval group 2"),
                entries: &entries,
            })
        });
        let layouts: Vec<Option<&wgpu::BindGroupLayout>> = if let Some(g2) = &full_group2_layout {
            vec![Some(&group0_layout), Some(group1_layout), Some(g2)]
        } else {
            vec![Some(&group0_layout), Some(group1_layout)]
        };
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rohditor mask refine eval pipeline layout"),
            bind_group_layouts: &layouts,
            immediate_size: 0,
        });
        let module = shader_module(device, "rohditor mask refine eval shader", shader);
        let mk = |entry| compute_pipeline(device, &module, &pipeline_layout, entry);
        Self {
            group0_layout,
            group2_layout: full_group2_layout,
            write_guide: mk("write_guide"),
            write_alpha_and_cross: mk("write_alpha_and_cross"),
            write_refined: mk("write_refined"),
        }
    }
}

struct BoxPipelines {
    box_layout: wgpu::BindGroupLayout,
    slope_layout: wgpu::BindGroupLayout,
    box_mean: wgpu::ComputePipeline,
    slope_horiz: wgpu::ComputePipeline,
}

impl BoxPipelines {
    fn new(device: &wgpu::Device) -> Self {
        let box_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rohditor mask refine box layout"),
            entries: &[
                uniform_entry(0),
                sampled_2d_entry(1),
                storage_r32_write_entry(2),
            ],
        });
        let slope_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rohditor mask refine slope layout"),
            entries: &[
                uniform_entry(0),
                storage_r32_write_entry(2),
                sampled_2d_entry(3),
                sampled_2d_entry(4),
                sampled_2d_entry(5),
                sampled_2d_entry(6),
            ],
        });
        let box_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rohditor mask refine box pipeline layout"),
            bind_group_layouts: &[Some(&box_layout)],
            immediate_size: 0,
        });
        let slope_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rohditor mask refine slope pipeline layout"),
            bind_group_layouts: &[Some(&slope_layout)],
            immediate_size: 0,
        });
        let module = shader_module(
            device,
            "rohditor mask refine box shader",
            include_str!("refine_box.wgsl"),
        );
        Self {
            box_mean: compute_pipeline(device, &module, &box_pl, "box_mean_lines"),
            slope_horiz: compute_pipeline(device, &module, &slope_pl, "slope_horiz"),
            box_layout,
            slope_layout,
        }
    }
}

/// What a processor keeps for edge-refined masks between renders.
pub(crate) struct RefinedMaskStage {
    pub(crate) empty: wgpu::TextureView,
    pipelines: Pipelines,
    fit: Mutex<Option<FitRefinedCache>>,
    #[cfg(test)]
    pub(crate) fit_recomputed_slices: std::sync::atomic::AtomicUsize,
}

impl RefinedMaskStage {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let texture = create_array_texture(device, (1, 1), 1, "rohditor empty refined masks");
        let empty = array_view(&texture);
        Self {
            empty,
            pipelines: Pipelines::default(),
            fit: Mutex::default(),
            #[cfg(test)]
            fit_recomputed_slices: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn group1_layout(&self, device: &wgpu::Device) -> &wgpu::BindGroupLayout {
        self.pipelines.eval_group1_layout.get_or_init(|| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("rohditor mask refine eval group 1"),
                entries: &[
                    uniform_entry(0),
                    storage_r32_write_entry(1),
                    storage_r32_write_entry(2),
                    sampled_2d_entry(3),
                    sampled_2d_entry(4),
                ],
            })
        })
    }

    fn eval_pipelines(&self, device: &wgpu::Device, source: PresenceSource<'_>) -> &EvalPipelines {
        let g1 = self.group1_layout(device);
        match source {
            PresenceSource::Reduced(_) => self.pipelines.reduced.get_or_init(|| {
                EvalPipelines::new(
                    device,
                    g1,
                    color_shader!(
                        "masks/reduced_detail.wgsl",
                        "presence/reduced_source.wgsl",
                        "masks/refine_eval.wgsl",
                    ),
                    false,
                )
            }),
            PresenceSource::Full(_) => self.pipelines.full.get_or_init(|| {
                EvalPipelines::new(
                    device,
                    g1,
                    color_shader!(
                        "spatial/spatial.wgsl",
                        "spatial/detail_planes.wgsl",
                        "spatial/developed_sample.wgsl",
                        "presence/full_source.wgsl",
                        "masks/refine_eval.wgsl",
                    ),
                    true,
                )
            }),
        }
    }

    fn box_pipelines(&self, device: &wgpu::Device) -> &BoxPipelines {
        self.pipelines
            .box_pass
            .get_or_init(|| BoxPipelines::new(device))
    }
}

/// Scratch planes held during refinement and dropped as soon as refinement finishes.
struct ScratchPlanes {
    mean_guide: wgpu::TextureView,
    mean_guide_sq: wgpu::TextureView,
    cross: wgpu::TextureView,
    blur_scratch: wgpu::TextureView,
    _memory: Reservation,
}

impl ScratchPlanes {
    fn new(
        device: &wgpu::Device,
        frame: (u32, u32),
        budget: MemoryBudget,
    ) -> Result<Self, GpuPreviewError> {
        let plane_bytes = u64::from(frame.0) * u64::from(frame.1) * 4;
        let scratch_size = (frame.0.max(frame.1), BLUR_BAND_LINES);
        let scratch_bytes = u64::from(scratch_size.0) * u64::from(scratch_size.1) * 4;
        let total = plane_bytes.saturating_mul(3).saturating_add(scratch_bytes);
        let memory = Reservation::try_new(total, budget)?;
        Ok(Self {
            mean_guide: create_plane_view(device, frame, "rohditor refine mean guide"),
            mean_guide_sq: create_plane_view(device, frame, "rohditor refine mean guide sq"),
            cross: create_plane_view(device, frame, "rohditor refine cross/slope"),
            blur_scratch: create_plane_view(device, scratch_size, "rohditor refine blur scratch"),
            _memory: memory,
        })
    }
}

enum RefineCoverage<'a> {
    Whole(Option<&'a wgpu::TextureView>),
    Bands(&'a mut BandCoverage),
}

struct Recorder<'a> {
    processor: &'a GpuPreviewProcessor,
    encoder: wgpu::CommandEncoder,
    cancellation: Option<&'a CancellationToken>,
}

impl<'a> Recorder<'a> {
    fn new(
        processor: &'a GpuPreviewProcessor,
        cancellation: Option<&'a CancellationToken>,
    ) -> Self {
        Self {
            processor,
            encoder: new_encoder(&processor.device),
            cancellation,
        }
    }

    fn dispatch(
        &mut self,
        pipeline: &wgpu::ComputePipeline,
        groups: &[&wgpu::BindGroup],
        workgroups: (u32, u32),
    ) {
        let mut pass = self
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("rohditor mask refine pass"),
                timestamp_writes: None,
            });
        pass.set_pipeline(pipeline);
        for (index, group) in groups.iter().enumerate() {
            pass.set_bind_group(index as u32, *group, &[]);
        }
        pass.dispatch_workgroups(workgroups.0, workgroups.1, 1);
    }

    fn submit(&mut self) {
        let encoder = std::mem::replace(&mut self.encoder, new_encoder(&self.processor.device));
        self.processor.queue.submit([encoder.finish()]);
    }

    fn end_unit(&mut self, camera: Option<&CameraBindings>) -> Result<(), GpuPreviewError> {
        let Some(cancellation) = self.cancellation else {
            return Ok(());
        };
        let Some(camera) = camera else {
            self.submit();
            self.processor.wait_for_queue()?;
            return check_cancel(cancellation);
        };
        self.encoder
            .copy_buffer_to_buffer(&camera.failure, 0, &camera.failure_staging, 0, 4);
        self.submit();
        crate::spatial::reduction::read_failure(
            &self.processor.device,
            &camera.failure_staging,
            cancellation,
        )
    }
}

impl GpuPreviewProcessor {
    /// Prepare and cache edge-refined mask planes for a fit preview.
    ///
    /// The parameters and mask tables of `recipe` must already be uploaded.
    pub(crate) fn prepare_fit_refined_masks(
        &self,
        source: ReducedImages<'_>,
        frame: (u32, u32),
        color: &RenderColor,
        recipe: &EditRecipe,
        coverage: Option<&wgpu::TextureView>,
    ) -> Result<wgpu::TextureView, GpuPreviewError> {
        let refined_layers = RefinedLayer::from_recipe(recipe, frame);
        let mut cache = self
            .refined_masks
            .fit
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if refined_layers.is_empty() {
            *cache = None;
            return Ok(self.refined_masks.empty.clone());
        }
        let count = refined_layers.len() as u32;
        let reusable = cache.as_ref().is_some_and(|c| {
            c.source_id == source.source_id
                && c.frame == frame
                && c.slices.len() == refined_layers.len()
                && &c.color == color
        });
        if !reusable {
            // Release old planes before allocating new ones so peak stays bounded.
            *cache = None;
            let bytes = u64::from(frame.0) * u64::from(frame.1) * u64::from(count) * 4;
            let memory = Reservation::try_new(bytes, self.budget)?;
            let texture =
                create_array_texture(&self.device, frame, count, "rohditor fit refined masks");
            let array_view = array_view(&texture);
            let slice_views = (0..count).map(|i| slice_view(&texture, i)).collect();
            *cache = Some(FitRefinedCache {
                source_id: source.source_id,
                frame,
                color: color.clone(),
                texture,
                array_view,
                slice_views,
                slices: Vec::new(),
                _memory: memory,
            });
        }
        let fit = cache.as_mut().expect("fit cache was just ensured");
        let stale: Vec<&RefinedLayer<'_>> = refined_layers
            .iter()
            .filter(|layer| {
                let key = layer.cache_key();
                layer.has_range_components
                    || fit.slices.get(layer.slice_index as usize) != Some(&key)
            })
            .collect();
        if stale.is_empty() {
            return Ok(fit.array_view.clone());
        }
        #[cfg(test)]
        self.refined_masks
            .fit_recomputed_slices
            .fetch_add(stale.len(), std::sync::atomic::Ordering::Relaxed);

        let scratch = ScratchPlanes::new(&self.device, frame, self.budget)?;
        let mut recorder = Recorder::new(self, None);
        let mut cov = RefineCoverage::Whole(coverage);
        self.record_refined_layers(
            &mut recorder,
            PresenceSource::Reduced(source),
            frame,
            &stale,
            &fit.slice_views,
            &scratch,
            &mut cov,
        )?;
        recorder.submit();
        drop(scratch);
        let _ = &fit.texture;
        fit.slices = refined_layers.iter().map(RefinedLayer::cache_key).collect();
        Ok(fit.array_view.clone())
    }

    /// Prepare edge-refined mask planes for a full-resolution or export render.
    ///
    /// The parameters and mask tables of `recipe` must already be uploaded. This may move
    /// `coverage_origin` in the parameters buffer, which the caller's band loop overwrites.
    pub(crate) fn prepare_refined_masks(
        &self,
        source: PresenceSource<'_>,
        frame: (u32, u32),
        recipe: &EditRecipe,
        shapes: &[&MaskShape],
        budget: MemoryBudget,
        cancellation: &CancellationToken,
    ) -> Result<RefinedMaskPlanes, GpuPreviewError> {
        check_cancel(cancellation)?;
        let refined_layers = RefinedLayer::from_recipe(recipe, frame);
        if refined_layers.is_empty() {
            return Ok(RefinedMaskPlanes::empty(self.refined_masks.empty.clone()));
        }
        let count = refined_layers.len() as u32;
        let output_bytes = u64::from(frame.0) * u64::from(frame.1) * u64::from(count) * 4;
        let memory = Reservation::try_new(output_bytes, budget)?;
        let texture = create_array_texture(&self.device, frame, count, "rohditor refined masks");
        let array_view = array_view(&texture);
        let slice_views: Vec<_> = (0..count).map(|i| slice_view(&texture, i)).collect();
        let scratch = ScratchPlanes::new(&self.device, frame, budget)?;

        let geometry = OutputGeometry::new(
            frame.0 as usize,
            frame.1 as usize,
            Orientation::Normal,
            None,
        )
        .map_err(|error| GpuPreviewError::InvalidInput {
            reason: error.to_string(),
        })?;
        let mut band_coverage = BandCoverage::new(
            &self.device,
            shapes,
            frame,
            geometry,
            DEVELOP_BAND_ROWS,
            budget,
        )?;
        let mut cov = RefineCoverage::Bands(&mut band_coverage);
        let mut recorder = Recorder::new(self, Some(cancellation));
        let refs: Vec<&RefinedLayer<'_>> = refined_layers.iter().collect();
        self.record_refined_layers(
            &mut recorder,
            source,
            frame,
            &refs,
            &slice_views,
            &scratch,
            &mut cov,
        )?;
        drop(scratch);
        drop(band_coverage);
        Ok(RefinedMaskPlanes {
            view: array_view,
            memory: Some(memory),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn record_refined_layers(
        &self,
        recorder: &mut Recorder<'_>,
        source: PresenceSource<'_>,
        frame: (u32, u32),
        layers: &[&RefinedLayer<'_>],
        output_slices: &[wgpu::TextureView],
        scratch: &ScratchPlanes,
        coverage: &mut RefineCoverage<'_>,
    ) -> Result<(), GpuPreviewError> {
        let eval = self.refined_masks.eval_pipelines(&self.device, source);
        let box_pipelines = self.refined_masks.box_pipelines(&self.device);

        // Group layers by integer radius so layers sharing a radius reuse mean_guide / mean_guide_sq.
        let mut by_radius: BTreeMap<u32, Vec<&RefinedLayer<'_>>> = BTreeMap::new();
        for &layer in layers {
            by_radius.entry(layer.radius).or_default().push(layer);
        }

        let camera = match source {
            PresenceSource::Full(images) => {
                let g2 = eval
                    .group2_layout
                    .as_ref()
                    .expect("full eval pipeline has group 2 layout");
                Some(self.camera_bindings(g2, images))
            }
            PresenceSource::Reduced(_) => None,
        };

        for (radius, group_layers) in by_radius {
            // 1. Guide and guide^2, then box-mean both.
            self.record_eval_pass(
                recorder,
                eval,
                &eval.write_guide,
                source,
                camera.as_ref(),
                coverage,
                frame,
                0,
                0.0,
                &scratch.mean_guide,
                &scratch.mean_guide_sq,
                &scratch.cross,
                &scratch.cross,
            )?;
            self.record_box_mean(
                recorder,
                box_pipelines,
                &scratch.mean_guide,
                &scratch.blur_scratch,
                frame,
                radius,
            )?;
            self.record_box_mean(
                recorder,
                box_pipelines,
                &scratch.mean_guide_sq,
                &scratch.blur_scratch,
                frame,
                radius,
            )?;

            for layer in group_layers {
                let out_slice = &output_slices[layer.slice_index as usize];
                // 2. Raw alpha and guide * alpha, then box-mean both.
                self.record_eval_pass(
                    recorder,
                    eval,
                    &eval.write_alpha_and_cross,
                    source,
                    camera.as_ref(),
                    coverage,
                    frame,
                    layer.active_index as u32,
                    layer.strength,
                    out_slice,
                    &scratch.cross,
                    &scratch.mean_guide,
                    &scratch.mean_guide_sq,
                )?;
                self.record_box_mean(
                    recorder,
                    box_pipelines,
                    out_slice,
                    &scratch.blur_scratch,
                    frame,
                    radius,
                )?;
                self.record_box_mean(
                    recorder,
                    box_pipelines,
                    &scratch.cross,
                    &scratch.blur_scratch,
                    frame,
                    radius,
                )?;
                // 3. slope = cov / (var + eps), horizontal box-mean into blur_scratch, copy back,
                // then vertical box-mean in place on `scratch.cross`.
                self.record_slope_mean(
                    recorder,
                    box_pipelines,
                    &scratch.mean_guide,
                    &scratch.mean_guide_sq,
                    out_slice,
                    &scratch.cross,
                    &scratch.blur_scratch,
                    frame,
                    radius,
                )?;
                // 4. Final snap: alpha + strength * mean_slope * (guide - mean_guide).
                self.record_eval_pass(
                    recorder,
                    eval,
                    &eval.write_refined,
                    source,
                    camera.as_ref(),
                    coverage,
                    frame,
                    layer.active_index as u32,
                    layer.strength,
                    out_slice,
                    &scratch.mean_guide_sq,
                    &scratch.mean_guide,
                    &scratch.cross,
                )?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn record_eval_pass(
        &self,
        recorder: &mut Recorder<'_>,
        eval: &EvalPipelines,
        pipeline: &wgpu::ComputePipeline,
        source: PresenceSource<'_>,
        camera: Option<&CameraBindings>,
        coverage: &mut RefineCoverage<'_>,
        frame: (u32, u32),
        layer_index: u32,
        strength: f32,
        out_a: &wgpu::TextureView,
        out_b: &wgpu::TextureView,
        in_mean_guide: &wgpu::TextureView,
        in_mean_slope: &wgpu::TextureView,
    ) -> Result<(), GpuPreviewError> {
        let coverage_view = match &*coverage {
            RefineCoverage::Whole(view) => view.unwrap_or(&self.empty_coverage),
            RefineCoverage::Bands(band) => band.view().unwrap_or(&self.empty_coverage),
        };
        let mut g0_entries = Vec::with_capacity(6);
        if let PresenceSource::Reduced(images) = source {
            g0_entries.push(wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(images.base()),
            });
        }
        g0_entries.extend([
            wgpu::BindGroupEntry {
                binding: 3,
                resource: self.parameters.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: self.adjustment_tables.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: self.base_rendering_lut.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: self.profile_tables.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::TextureView(coverage_view),
            },
        ]);
        let group0 = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rohditor mask refine eval group 0"),
            layout: &eval.group0_layout,
            entries: &g0_entries,
        });
        let g1_layout = self.refined_masks.group1_layout(&self.device);
        let (width, height) = frame;
        let band_rows = match &*coverage {
            RefineCoverage::Whole(_) => height,
            RefineCoverage::Bands(_) => DEVELOP_BAND_ROWS,
        };
        for first_row in (0..height).step_by(band_rows as usize) {
            let rows = band_rows.min(height - first_row);
            let words = [layer_index, first_row, rows, strength.to_bits()];
            let params = uniform_buffer(&self.device, &self.queue, "rohditor refine eval", &words);
            let group1 = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rohditor mask refine eval group 1"),
                layout: g1_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: params.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(out_a),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(out_b),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(in_mean_guide),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(in_mean_slope),
                    },
                ],
            });
            if let RefineCoverage::Bands(band) = coverage {
                band.write_rows(&self.queue, &self.parameters, first_row, rows);
            }
            let mut groups = vec![&group0, &group1];
            groups.extend(camera.map(|c| &c.group));
            recorder.dispatch(
                pipeline,
                &groups,
                (
                    width.div_ceil(WORKGROUP_EDGE),
                    rows.div_ceil(WORKGROUP_EDGE),
                ),
            );
            recorder.end_unit(camera)?;
        }
        Ok(())
    }

    fn record_box_mean(
        &self,
        recorder: &mut Recorder<'_>,
        pipelines: &BoxPipelines,
        plane: &wgpu::TextureView,
        scratch: &wgpu::TextureView,
        (width, height): (u32, u32),
        radius: u32,
    ) -> Result<(), GpuPreviewError> {
        for (vertical, length, lines) in [(0, width, height), (1, height, width)] {
            self.record_box_direction(
                recorder, pipelines, plane, scratch, length, lines, radius, vertical,
            )?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn record_box_direction(
        &self,
        recorder: &mut Recorder<'_>,
        pipelines: &BoxPipelines,
        plane: &wgpu::TextureView,
        scratch: &wgpu::TextureView,
        length: u32,
        lines: u32,
        radius: u32,
        vertical: u32,
    ) -> Result<(), GpuPreviewError> {
        for first_line in (0..lines).step_by(BLUR_BAND_LINES as usize) {
            let count = BLUR_BAND_LINES.min(lines - first_line);
            for (from_scratch, pass_radius) in [(0u32, radius), (1u32, 0u32)] {
                let (source, target) = if from_scratch != 0 {
                    (scratch, plane)
                } else {
                    (plane, scratch)
                };
                self.dispatch_box_pass(
                    recorder,
                    pipelines,
                    source,
                    target,
                    [
                        length,
                        first_line,
                        count,
                        pass_radius,
                        vertical,
                        from_scratch,
                        0,
                        0,
                    ],
                    count,
                    length,
                );
            }
            recorder.end_unit(None)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn record_slope_mean(
        &self,
        recorder: &mut Recorder<'_>,
        pipelines: &BoxPipelines,
        mean_guide: &wgpu::TextureView,
        mean_guide_sq: &wgpu::TextureView,
        mean_alpha: &wgpu::TextureView,
        cross_and_slope: &wgpu::TextureView,
        scratch: &wgpu::TextureView,
        (width, height): (u32, u32),
        radius: u32,
    ) -> Result<(), GpuPreviewError> {
        for first_line in (0..height).step_by(BLUR_BAND_LINES as usize) {
            let count = BLUR_BAND_LINES.min(height - first_line);
            let words = [width, first_line, count, radius, 0, 0, 0, 0];
            let params = uniform_buffer(
                &self.device,
                &self.queue,
                "rohditor refine slope horiz",
                &words,
            );
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rohditor mask refine slope bindings"),
                layout: &pipelines.slope_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: params.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(scratch),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(mean_guide),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(mean_guide_sq),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(mean_alpha),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: wgpu::BindingResource::TextureView(cross_and_slope),
                    },
                ],
            });
            recorder.dispatch(
                &pipelines.slope_horiz,
                &[&group],
                (count.div_ceil(BOX_LINES), width.div_ceil(BOX_CHUNK)),
            );
            self.dispatch_box_pass(
                recorder,
                pipelines,
                scratch,
                cross_and_slope,
                [width, first_line, count, 0, 0, 1, 0, 0],
                count,
                width,
            );
            recorder.end_unit(None)?;
        }
        self.record_box_direction(
            recorder,
            pipelines,
            cross_and_slope,
            scratch,
            height,
            width,
            radius,
            1,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_box_pass(
        &self,
        recorder: &mut Recorder<'_>,
        pipelines: &BoxPipelines,
        source: &wgpu::TextureView,
        target: &wgpu::TextureView,
        words: [u32; 8],
        count: u32,
        length: u32,
    ) {
        let params = uniform_buffer(&self.device, &self.queue, "rohditor refine box", &words);
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rohditor mask refine box bindings"),
            layout: &pipelines.box_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(target),
                },
            ],
        });
        recorder.dispatch(
            &pipelines.box_mean,
            &[&group],
            (count.div_ceil(BOX_LINES), length.div_ceil(BOX_CHUNK)),
        );
    }
}

fn check_cancel(cancellation: &CancellationToken) -> Result<(), GpuPreviewError> {
    if cancellation.is_cancelled() {
        Err(GpuPreviewError::Cancelled)
    } else {
        Ok(())
    }
}

fn new_encoder(device: &wgpu::Device) -> wgpu::CommandEncoder {
    device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("rohditor mask refine commands"),
    })
}

fn shader_module(device: &wgpu::Device, label: &str, source: &'static str) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

fn compute_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    entry_point: &str,
) -> wgpu::ComputePipeline {
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry_point),
        layout: Some(layout),
        module,
        entry_point: Some(entry_point),
        compilation_options: Default::default(),
        cache: None,
    })
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn storage_ro_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn sampled_2d_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampled_2d_array_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2Array,
            multisampled: false,
        },
        count: None,
    }
}

fn storage_rw_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: false },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn storage_r32_write_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format: wgpu::TextureFormat::R32Float,
            view_dimension: wgpu::TextureViewDimension::D2,
        },
        count: None,
    }
}

fn create_plane_view(device: &wgpu::Device, size: (u32, u32), label: &str) -> wgpu::TextureView {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: extent(size),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

fn create_array_texture(
    device: &wgpu::Device,
    size: (u32, u32),
    layers: u32,
    label: &str,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn array_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

fn slice_view(texture: &wgpu::Texture, layer: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2),
        base_array_layer: layer,
        array_layer_count: Some(1),
        ..Default::default()
    })
}

fn uniform_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    words: &[u32],
) -> wgpu::Buffer {
    initialized_buffer(
        device,
        queue,
        &BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::cast_slice(words),
            usage: wgpu::BufferUsages::UNIFORM,
        },
    )
}
