//! The GPU preview processor on the frontend's shared device.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rohditor_core::{
    BASE_RENDERING_LUT_SIZE, CancellationToken, DemosaicedBase, LutSet, OutputGeometry,
    OutputPolicy, ProfileLook, base_rendering_lut, standard_base_rendering_lut,
};
use rohditor_edit::{
    ChannelCurveLuts, CurveChannel, EditRecipe, LightToneLut, TONE_CURVE_LUT_SIZE, ToneCurveLut,
};

use super::extended::ExtendedPipelines;
use super::frame::GpuPreviewFrame;
use super::parameters::{
    PARAMETER_WORDS, RenderColor, build_parameters, create_profile_tables, set_extended_rendition,
    write_profile_tables,
};
use super::readback::{GpuDisplayReadback, GpuDisplayReadbackPending, begin_texture_readback};
use super::upload::{
    GpuPreviewSource, GpuPreviewUpload, highlight_adjustments_match, optics_provenance_matches,
    upload_dimensions,
};
use crate::histogram::{GpuHistogramCounter, GpuHistogramPending};
use crate::local_detail::{EmptyCopies, FullImages, ReducedImages};
use crate::lut::LutTable;
use crate::masks::coverage::{self, BandCoverage, FitCoverage};
use crate::masks::refine::RefinedMaskStage;
use crate::masks::tables::{self, MaskTables};
use crate::presence::{PresenceSource, PresenceStage, PresenceViews};
use crate::shaders::color_shader;
use crate::spatial::working_base::WorkingBase;
use crate::{GpuCapabilities, GpuPreviewError};
use rohditor_image::{DisplayColorSpace, Orientation};

use crate::memory::{MemoryBudget, MemoryPool};

pub(crate) const WORKGROUP_EDGE: u32 = 16;
/// A completed Source 1:1 band is the cancellation boundary. It is intentionally
/// small enough to keep the UI's shared queue responsive without adding a
/// full-resolution intermediate texture.
const FULL_OUTPUT_BAND_ROWS: u32 = 128;

/// Bytes of one pixel of the `Rgba8Unorm` display texture.
const DISPLAY_PIXEL_BYTES: u64 = 4;

/// Downstream GPU preview processor using the device and queue created by the
/// frontend. It intentionally never creates a second adapter or device.
pub struct GpuPreviewProcessor {
    _memory: crate::memory::Reservation,
    /// What images, planes and tables may reserve.
    pub(crate) budget: MemoryBudget,
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) capabilities: GpuCapabilities,
    pipeline: wgpu::ComputePipeline,
    spatial_pipeline: wgpu::ComputePipeline,
    pub(super) extended: ExtendedPipelines,
    pub(crate) parameters: wgpu::Buffer,
    pub(crate) base_rendering_lut: wgpu::Buffer,
    pub(crate) profile_tables: wgpu::Buffer,
    /// The global Light tone LUT and the mask tables (`masks.wgsl`).
    pub(crate) adjustment_tables: wgpu::Buffer,
    /// Bound when a recipe has no brushes or raster masks.
    pub(crate) empty_coverage: wgpu::TextureView,
    pub(crate) empty_detail: EmptyCopies,
    /// Brush planes of the fit preview, kept between renders. `render` takes `&self`.
    fit_coverage: Mutex<FitCoverage>,
    /// Edge-refined mask planes and guided-filter pipelines.
    pub(crate) refined_masks: RefinedMaskStage,
    /// The LUTs recipes may name, see [`Self::set_luts`].
    luts: LutSet,
    /// The table of the last LUT applied, kept between renders like `fit_coverage`.
    lut_table: Mutex<LutTable>,
    pub(crate) presence: PresenceStage,
    histogram: GpuHistogramCounter,
}

impl GpuPreviewProcessor {
    /// Create a processor on the frontend's shared wgpu device.
    ///
    /// `adapter`, `device`, and `queue` must all originate from the same
    /// device the frontend displays with; no device is created here.
    pub fn new(
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) -> Result<Self, GpuPreviewError> {
        Self::in_pool(adapter, device, queue, target_format, MemoryPool::Preview)
    }

    /// [`Self::new`], counting the processor's memory in `pool`.
    pub(crate) fn in_pool(
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
        pool: MemoryPool,
    ) -> Result<Self, GpuPreviewError> {
        let capabilities = GpuCapabilities::detect(adapter, device, target_format);
        capabilities.validate_preview_support()?;

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rohditor GPU preview bindings"),
            entries: &[
                compute_entry(0, sampled_plane()),
                compute_entry(1, write_only_texture(wgpu::TextureFormat::Rgba16Float)),
                compute_entry(2, write_only_texture(wgpu::TextureFormat::Rgba8Unorm)),
                compute_entry(3, buffer_binding(wgpu::BufferBindingType::Uniform)),
                compute_entry(4, read_only_storage()),
                compute_entry(5, read_only_storage()),
                compute_entry(6, read_only_storage()),
                compute_entry(
                    7,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                ),
                compute_entry(
                    8,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D3,
                        multisampled: false,
                    },
                ),
                compute_entry(9, sampled_plane()),
                compute_entry(10, sampled_plane()),
                compute_entry(11, sampled_plane()),
                compute_entry(12, sampled_plane()),
                compute_entry(13, sampled_plane()),
                compute_entry(14, sampled_plane()),
                compute_entry(
                    16,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                ),
            ],
        });
        let shaders = PreviewShaders::new(device);
        let (pipeline, spatial_pipeline) = create_pipelines(device, &bind_group_layout, &shaders);
        let parameters = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rohditor GPU preview parameters"),
            size: (PARAMETER_WORDS * size_of::<u32>()) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let adjustment_tables = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rohditor Light tone LUT and mask tables"),
            size: tables::TABLE_BYTES,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // The SDR table, then the extended one of an HDR render (preview.wgsl).
        let base_rendering_lut = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rohditor shared base-rendering LUTs"),
            size: (2 * BASE_RENDERING_LUT_SIZE * size_of::<f32>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(
            &base_rendering_lut,
            0,
            bytemuck::cast_slice(standard_base_rendering_lut().values()),
        );
        let profile_tables = create_profile_tables(device);

        Ok(Self {
            device: device.clone(),
            _memory: crate::memory::Reservation::try_new(
                64 * 1024 + tables::TABLE_BYTES,
                pool.budget(),
            )?,
            budget: pool.budget(),
            queue: queue.clone(),
            capabilities,
            pipeline,
            spatial_pipeline,
            extended: ExtendedPipelines::new(shaders),
            parameters,
            base_rendering_lut,
            profile_tables,
            adjustment_tables,
            empty_coverage: coverage::empty_view(device),
            empty_detail: EmptyCopies::new(device),
            fit_coverage: Mutex::default(),
            refined_masks: RefinedMaskStage::new(device),
            luts: LutSet::default(),
            lut_table: Mutex::new(LutTable::new(device)),
            presence: PresenceStage::new(device),
            histogram: GpuHistogramCounter::new(device, queue),
        })
    }

    /// Facts about the shared adapter/device and preview format support.
    #[must_use]
    pub const fn capabilities(&self) -> &GpuCapabilities {
        &self.capabilities
    }

    /// Apply the LUTs of recipes from `luts`, like [`rohditor_core::CpuPipeline::with_luts`]. A
    /// LUT that is not among them is not applied.
    pub fn set_luts(&mut self, luts: LutSet) {
        self.luts = luts;
    }

    pub(crate) const fn luts(&self) -> &LutSet {
        &self.luts
    }

    /// The texture of the LUT table [`Self::upload_recipe_tables`] uploaded last.
    pub(crate) fn lut_view(&self) -> wgpu::TextureView {
        let table = self.lut_table.lock();
        table.unwrap_or_else(PoisonError::into_inner).view().clone()
    }

    /// Upload the tables a recipe selects, for a developed frame of `frame`
    /// pixels. They live in buffers shared by every render, so they are
    /// rewritten before each one: the base rendering may be Standard, a fitted
    /// camera tone, or unused (Neutral skips the table in the shader). Returns
    /// the brushes and raster masks that still need coverage planes.
    pub(crate) fn upload_recipe_tables<'recipe>(
        &self,
        recipe: &'recipe EditRecipe,
        look: Option<&ProfileLook>,
        frame: (u32, u32),
    ) -> Result<Vec<&'recipe rohditor_edit::MaskShape>, GpuPreviewError> {
        let masks = MaskTables::resolve(recipe, frame)?;
        self.lut_table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .update(&self.device, &self.queue, &self.luts, recipe, self.budget)?;
        if let Some(look) = look {
            write_profile_tables(&self.queue, &self.profile_tables, look);
        }
        self.queue.write_buffer(
            &self.adjustment_tables,
            0,
            bytemuck::cast_slice(LightToneLut::new(&recipe.light).values()),
        );
        // An identity curve is skipped by the shader, so its table may be stale.
        if !recipe.light.tone_curve.is_identity() {
            self.queue.write_buffer(
                &self.adjustment_tables,
                (tables::TONE_CURVE_OFFSET * size_of::<f32>()) as u64,
                bytemuck::cast_slice(ToneCurveLut::new(&recipe.light.tone_curve).values()),
            );
        }
        // Channels with an identity curve are skipped by the shader, so their tables may be stale.
        if let Some(luts) = ChannelCurveLuts::new(&recipe.light.channel_curves) {
            for channel in CurveChannel::ALL {
                if let Some(lut) = luts.lut(channel) {
                    let offset =
                        tables::CHANNEL_CURVE_OFFSET + channel.index() * TONE_CURVE_LUT_SIZE;
                    self.queue.write_buffer(
                        &self.adjustment_tables,
                        (offset * size_of::<f32>()) as u64,
                        bytemuck::cast_slice(lut.values()),
                    );
                }
            }
        }
        masks.upload(&self.queue, &self.adjustment_tables);
        if let Some(lut) = base_rendering_lut(&recipe.rendering) {
            self.queue.write_buffer(
                &self.base_rendering_lut,
                0,
                bytemuck::cast_slice(lut.values()),
            );
        }
        Ok(masks.planes)
    }

    /// Upload the extended-range base rendering of `recipe` up to the linear `headroom`
    /// after its SDR table, for an HDR render. Neutral has no table and stays the identity.
    pub(crate) fn upload_extended_rendering(
        &self,
        recipe: &EditRecipe,
        headroom: f32,
    ) -> Result<(), GpuPreviewError> {
        if let Some(lut) = base_rendering_lut(&recipe.rendering) {
            let extended =
                lut.with_headroom(headroom)
                    .map_err(|error| GpuPreviewError::InvalidInput {
                        reason: error.to_string(),
                    })?;
            self.queue.write_buffer(
                &self.base_rendering_lut,
                (BASE_RENDERING_LUT_SIZE * size_of::<f32>()) as u64,
                bytemuck::cast_slice(extended.values()),
            );
        }
        Ok(())
    }

    /// Whether the GPU implements every stage of a recipe. Downstream
    /// adjustments all have shaders; a recipe with very many brush or raster mask components
    /// is CPU-only (see [`rohditor_core::cpu_only_stage_reason`]). Source
    /// provenance and device capabilities are checked separately when rendering.
    #[must_use]
    pub fn supports_recipe(recipe: &EditRecipe) -> bool {
        rohditor_core::cpu_only_stage_reason(recipe).is_none()
    }

    /// Refuses a recipe that needs a CPU-only stage. This is a per-recipe routing answer, not
    /// a device failure: callers render that recipe on the CPU and keep using the GPU for the
    /// next one.
    fn require_supported_stages(recipe: &EditRecipe) -> Result<(), GpuPreviewError> {
        match rohditor_core::cpu_only_stage_reason(recipe) {
            Some(reason) => Err(GpuPreviewError::UnsupportedEdits {
                reason: reason.to_owned(),
            }),
            None => Ok(()),
        }
    }

    /// Poll callbacks for non-blocking GPU work, including asynchronous
    /// display readbacks. This never waits for the device to become idle.
    pub fn poll(&self) -> Result<(), GpuPreviewError> {
        self.device.poll(wgpu::PollType::Poll).map_err(|error| {
            GpuPreviewError::Synchronization {
                reason: format!("{error:?}"),
            }
        })?;
        Ok(())
    }

    /// Pack and upload one legacy linear Rec.2020 base. Callers retain the
    /// returned value for downstream edits with the same white balance.
    pub fn upload_base(&self, base: &DemosaicedBase) -> Result<GpuPreviewSource, GpuPreviewError> {
        self.upload_prepared(GpuPreviewUpload::from_demosaiced_base(base)?)
    }

    /// Upload a worker-prepared linear source. This performs one queue write but
    /// deliberately does not perform per-pixel packing on the UI thread.
    pub fn upload_prepared(
        &self,
        upload: GpuPreviewUpload,
    ) -> Result<GpuPreviewSource, GpuPreviewError> {
        let source_width =
            usize::try_from(upload.width).map_err(|_| GpuPreviewError::InvalidInput {
                reason: "prepared source width does not fit this platform's usize".to_owned(),
            })?;
        let source_height =
            usize::try_from(upload.height).map_err(|_| GpuPreviewError::InvalidInput {
                reason: "prepared source height does not fit this platform's usize".to_owned(),
            })?;
        let (width, height) = self
            .capabilities
            .validate_dimensions(source_width, source_height)?;
        let bytes_per_row =
            width
                .checked_mul(16)
                .ok_or_else(|| GpuPreviewError::InvalidDimensions {
                    width: source_width,
                    height: source_height,
                    reason: "RGBA32Float row byte count overflowed".to_owned(),
                })?;
        let memory = crate::memory::Reservation::try_new(
            u64::from(width) * u64::from(height) * 32,
            self.budget,
        )?;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rohditor camera-native preview source"),
            size: extent((width, height)),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&upload.texels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(height),
            },
            extent((width, height)),
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Ok(GpuPreviewSource {
            _memory: Arc::new(memory),
            id: super::upload::next_source_id(),
            _texture: texture,
            view,
            width,
            height,
            source_orientation: upload.source_orientation,
            white_balance: upload.white_balance,
            highlight_adjustments: upload.highlight_adjustments,
            detail: upload.detail,
            neural_denoise: upload.neural_denoise,
            optics_provenance: upload.optics_provenance,
            white_balance_dynamic: upload.white_balance_dynamic,
            calibration: upload.calibration,
            highlight_camera_profile: upload.highlight_camera_profile,
            spots: upload.spots,
            detail_copies: Vec::new(),
        })
    }

    /// Adopt an RGBA32Float camera source produced on this processor's device
    /// by the spatial executor. This performs no packing, upload, or readback.
    pub fn adopt_spatial_preview(
        &self,
        preview: crate::GpuSpatialPreview,
        recipe: &EditRecipe,
    ) -> Result<GpuPreviewSource, GpuPreviewError> {
        let description = &preview.description;
        if !description.matches_capture_recipe(recipe)
            || description.defringe() != rohditor_core::DefringeProvenance::for_recipe(recipe)
            || !highlight_adjustments_match(
                description.highlight_adjustments(),
                recipe.raw.highlights,
            )
            || !optics_provenance_matches(description.optics().provenance(), &recipe.optics)
            || !WorkingBase::matches_recipe(preview.working.as_ref(), recipe)
        {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "spatial GPU source provenance does not match the recipe".into(),
            });
        }
        let (width, height) = description.target_dimensions();
        let (width, height) = upload_dimensions(width, height)?;
        // The camera color is in the pixels of a retouched source, so it has no calibration
        // and pins the white balance and the profile, like an uploaded CPU base.
        let (spots, calibration, profile) = match preview.working {
            Some(working) => {
                let (spots, profile) = working.into_parts();
                (spots, None, profile)
            }
            None => (
                Vec::new(),
                Some(description.calibration().clone()),
                description.camera_profile_key().clone(),
            ),
        };
        let white_balance_dynamic = calibration.is_some()
            && description.highlight_adjustments().method != rohditor_edit::HighlightMethod::Clip;
        Ok(GpuPreviewSource {
            _memory: preview._memory,
            id: super::upload::next_source_id(),
            _texture: preview.texture,
            view: preview.view,
            width,
            height,
            source_orientation: description.source_orientation(),
            white_balance: recipe.color.white_balance,
            highlight_adjustments: description.highlight_adjustments(),
            detail: description.detail(),
            neural_denoise: description.neural_denoise(),
            optics_provenance: description.optics().provenance().cloned(),
            white_balance_dynamic,
            calibration,
            highlight_camera_profile: profile,
            spots,
            detail_copies: preview.detail_copies,
        })
    }

    /// Apply downstream edits to an uploaded base and write an oriented
    /// display texture. Passing the prior frame reuses its GPU textures
    /// whenever dimensions are unchanged.
    /// Render with an explicit target-gamut policy shared with CPU preview and export.
    pub fn render(
        &self,
        source: &GpuPreviewSource,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        reusable: Option<GpuPreviewFrame>,
    ) -> Result<GpuPreviewFrame, GpuPreviewError> {
        self.render_with_clip_draft(source, recipe, output_policy, reusable, false)
    }

    /// Apply a white-balance edit immediately to a resident clipped source.
    /// Only clipped highlight pixels may differ from the exact CPU rebuild.
    pub fn render_white_balance_draft(
        &self,
        source: &GpuPreviewSource,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        reusable: Option<GpuPreviewFrame>,
    ) -> Result<GpuPreviewFrame, GpuPreviewError> {
        self.render_with_clip_draft(source, recipe, output_policy, reusable, true)
    }

    /// Develop a full-resolution resident camera source directly into the
    /// display texture. Optics and downstream color processing remain on the
    /// shared device; the only readback is the four-byte spatial failure flag.
    pub fn render_spatial_full(
        &self,
        source: &crate::GpuSpatialFullSource,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        reusable: Option<GpuPreviewFrame>,
    ) -> Result<GpuPreviewFrame, GpuPreviewError> {
        self.render_spatial_full_cancellable(
            source,
            recipe,
            output_policy,
            reusable,
            &CancellationToken::new(),
        )
    }

    /// Render Source 1:1 in completed row bands. The caller owns the
    /// cancellation token; a cancelled render never returns a partial frame
    /// for publication.
    pub fn render_spatial_full_cancellable(
        &self,
        source: &crate::GpuSpatialFullSource,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        reusable: Option<GpuPreviewFrame>,
        cancellation: &CancellationToken,
    ) -> Result<GpuPreviewFrame, GpuPreviewError> {
        self.with_full_error_scopes(cancellation, || {
            self.render_spatial_full_inner(source, recipe, output_policy, reusable, cancellation)
        })
    }

    /// Run a Source 1:1 `render` unless it is cancelled already, turning the errors of the
    /// device into its result.
    pub(super) fn with_full_error_scopes<T>(
        &self,
        cancellation: &CancellationToken,
        render: impl FnOnce() -> Result<T, GpuPreviewError>,
    ) -> Result<T, GpuPreviewError> {
        if cancellation.is_cancelled() {
            return Err(GpuPreviewError::Cancelled);
        }
        let scopes = crate::error_scopes::ErrorScopes::push(&self.device);
        let result = render();
        let gpu_error = scopes.finish();
        if let Some(error) = gpu_error {
            return Err(GpuPreviewError::Unsupported {
                reason: format!("full-resolution GPU display failed: {error}"),
            });
        }
        result
    }

    fn render_spatial_full_inner(
        &self,
        source: &crate::GpuSpatialFullSource,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        reusable: Option<GpuPreviewFrame>,
        cancellation: &CancellationToken,
    ) -> Result<GpuPreviewFrame, GpuPreviewError> {
        let plan = self.plan_full(source, recipe, DISPLAY_PIXEL_BYTES)?;
        let mut frame = match reusable {
            Some(mut frame) if frame.can_reuse_display_only(plan.output_dimensions) => {
                frame.textures_reused = true;
                frame
            }
            _ => self.create_display_frame(plan.source_dimensions, plan.output_dimensions)?,
        };
        let target = RenderTarget {
            pipeline: &self.spatial_pipeline,
            textures: &[view_entry(7, &frame.display_view)],
            headroom: None,
        };
        let submitted = self.develop_full(&plan, recipe, output_policy, target, cancellation)?;
        frame.submission_time = submitted.elapsed();
        frame.queue_completion_nanos = Arc::new(AtomicU64::new(elapsed_nanos(submitted)));
        Ok(frame)
    }

    /// Check a Source 1:1 render of `recipe` and resolve what does not depend on the rendition.
    /// Its display texture takes `display_pixel_bytes` per pixel.
    pub(super) fn plan_full<'a>(
        &self,
        source: &'a crate::GpuSpatialFullSource,
        recipe: &EditRecipe,
        display_pixel_bytes: u64,
    ) -> Result<RenderPlan<FullImages<'a>>, GpuPreviewError> {
        Self::validate_recipe(recipe)?;
        if !source.matches_recipe(recipe) {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "full-resolution spatial source provenance does not match the recipe"
                    .into(),
            });
        }
        let description = &source.description;
        let color = source.render_color(recipe)?;
        let images = source.images_for(recipe)?;
        let orientation = recipe
            .geometry
            .orientation_override
            .unwrap_or(description.source_orientation());
        let (source_width, source_height) = description.source_dimensions();
        let (output_geometry, output_dimensions) =
            self.output_geometry((source_width, source_height), orientation, recipe)?;
        self.validate_full_output_size(source, output_dimensions, display_pixel_bytes)?;
        Ok(RenderPlan {
            images,
            color,
            source_dimensions: (source_width as u32, source_height as u32),
            output_geometry,
            output_dimensions,
        })
    }

    /// Develop a Source 1:1 render into `target`, in bands between which it can be cancelled.
    /// Returns the time at which its first band was submitted.
    pub(super) fn develop_full(
        &self,
        plan: &RenderPlan<FullImages<'_>>,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        target: RenderTarget<'_>,
        cancellation: &CancellationToken,
    ) -> Result<Instant, GpuPreviewError> {
        let planes = self.write_parameters(plan, recipe, output_policy, target.headroom)?;
        let refined = self.prepare_refined_masks(
            PresenceSource::Full(plan.images),
            plan.source_dimensions,
            recipe,
            &planes,
            self.budget,
            cancellation,
        )?;
        let presence = self.prepare_presence(
            PresenceSource::Full(plan.images),
            plan.source_dimensions,
            recipe,
            &planes,
            &refined.view,
            cancellation,
        )?;
        let mut coverage = BandCoverage::new(
            &self.device,
            &planes,
            plan.source_dimensions,
            plan.output_geometry,
            FULL_OUTPUT_BAND_ROWS,
            self.budget,
        )?;
        let bands = self.full_band_bindings(
            plan.images,
            coverage.view(),
            &refined.view,
            &presence.views,
            target,
        );
        let submitted = Instant::now();
        self.run_full_bands(&bands, &mut coverage, plan.output_dimensions, cancellation)?;
        Ok(submitted)
    }

    /// Check that the Source 1:1 output fits the device: its band dispatches
    /// within the workgroup limit, and the resident source plus the display
    /// texture within the GPU budget.
    fn validate_full_output_size(
        &self,
        source: &crate::GpuSpatialFullSource,
        output_dimensions: (u32, u32),
        display_pixel_bytes: u64,
    ) -> Result<(), GpuPreviewError> {
        let workgroups_x = output_dimensions.0.div_ceil(WORKGROUP_EDGE);
        let band_workgroups_y = FULL_OUTPUT_BAND_ROWS.div_ceil(WORKGROUP_EDGE);
        if workgroups_x > self.capabilities.max_compute_workgroups_per_dimension
            || band_workgroups_y > self.capabilities.max_compute_workgroups_per_dimension
        {
            return Err(GpuPreviewError::InvalidDimensions {
                width: output_dimensions.0 as usize,
                height: output_dimensions.1 as usize,
                reason: "full-resolution display dispatch exceeds the device workgroup limit"
                    .into(),
            });
        }
        let output_bytes =
            u64::from(output_dimensions.0) * u64::from(output_dimensions.1) * display_pixel_bytes;
        if source.estimated_bytes().saturating_add(output_bytes)
            > self.budget.limit().saturating_sub(64 * 1024)
        {
            return Err(GpuPreviewError::OverBudget {
                reason: "resident camera source and Source 1:1 display exceed the GPU budget"
                    .into(),
            });
        }
        Ok(())
    }

    /// The buffers and bind groups every band of a Source 1:1 render shares.
    fn full_band_bindings<'a>(
        &self,
        images: FullImages<'_>,
        coverage: Option<&wgpu::TextureView>,
        refined: &wgpu::TextureView,
        presence: &PresenceViews,
        target: RenderTarget<'a>,
    ) -> FullBandBindings<'a> {
        let pipeline = target.pipeline;
        let camera = self.camera_bindings(&pipeline.get_bind_group_layout(2), images);
        let band = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("full-resolution GPU display band"),
            size: 8,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lut = self.lut_view();
        let color = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("full-resolution GPU color bindings"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &self.color_entries(coverage, refined, &lut, presence),
        });
        let output = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("full-resolution GPU display binding"),
            layout: &pipeline.get_bind_group_layout(1),
            entries: &[target.textures, &[buffer_entry(8, &band)]].concat(),
        });
        FullBandBindings {
            pipeline,
            band,
            color,
            output,
            camera,
        }
    }

    /// The resident planes of `images` with their optics, for group 2 (`layout`) of a pipeline
    /// that develops color from them.
    pub(crate) fn camera_bindings(
        &self,
        layout: &wgpu::BindGroupLayout,
        images: FullImages<'_>,
    ) -> CameraBindings {
        let source = images.source;
        let buffer = |label, contents: &[u8], usage| {
            crate::memory::initialized_buffer(
                &self.device,
                &self.queue,
                &wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents,
                    usage,
                },
            )
        };
        let optics = buffer(
            "full-resolution GPU optics parameters",
            bytemuck::cast_slice(&crate::spatial::reduction::pack_optics_parameters(
                &source.planes.layout,
                source.description.optics().execution(),
            )),
            wgpu::BufferUsages::UNIFORM,
        );
        let failure = buffer(
            "full-resolution GPU spatial failure flag",
            &[0; 4],
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        let failure_staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("full-resolution GPU spatial failure readback"),
            size: 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut entries = Vec::from(source.planes.sampled_entries());
        entries.extend([buffer_entry(3, &optics), buffer_entry(4, &failure)]);
        entries.extend(images.copy_entries(&self.empty_detail));
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("full-resolution resident camera bindings"),
            layout,
            entries: &entries,
        });
        CameraBindings {
            group,
            failure,
            failure_staging,
        }
    }

    /// Develop the output in bands of [`FULL_OUTPUT_BAND_ROWS`], waiting for
    /// each band's failure flag. A cancelled render stops between bands.
    fn run_full_bands(
        &self,
        bands: &FullBandBindings<'_>,
        coverage: &mut BandCoverage,
        output_dimensions: (u32, u32),
        cancellation: &CancellationToken,
    ) -> Result<(), GpuPreviewError> {
        let workgroups_x = output_dimensions.0.div_ceil(WORKGROUP_EDGE);
        for first_row in (0..output_dimensions.1).step_by(FULL_OUTPUT_BAND_ROWS as usize) {
            if cancellation.is_cancelled() {
                return Err(GpuPreviewError::Cancelled);
            }
            let row_count = (output_dimensions.1 - first_row).min(FULL_OUTPUT_BAND_ROWS);
            self.queue.write_buffer(
                &bands.band,
                0,
                bytemuck::cast_slice(&[first_row, row_count]),
            );
            coverage.write_rows(&self.queue, &self.parameters, first_row, row_count);
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("full-resolution GPU display band"),
                });
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("full-resolution optics and display band"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(bands.pipeline);
                pass.set_bind_group(0, &bands.color, &[]);
                pass.set_bind_group(1, &bands.output, &[]);
                pass.set_bind_group(2, &bands.camera.group, &[]);
                pass.dispatch_workgroups(workgroups_x, row_count.div_ceil(WORKGROUP_EDGE), 1);
            }
            encoder.copy_buffer_to_buffer(
                &bands.camera.failure,
                0,
                &bands.camera.failure_staging,
                0,
                4,
            );
            self.queue.submit([encoder.finish()]);
            crate::spatial::reduction::read_failure(
                &self.device,
                &bands.camera.failure_staging,
                cancellation,
            )?;
        }
        Ok(())
    }

    fn render_with_clip_draft(
        &self,
        source: &GpuPreviewSource,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        reusable: Option<GpuPreviewFrame>,
        allow_stale_clip_white_balance: bool,
    ) -> Result<GpuPreviewFrame, GpuPreviewError> {
        let plan = self.plan_fit(source, recipe, allow_stale_clip_white_balance)?;
        let mut frame = match reusable {
            Some(mut frame) if frame.can_reuse(plan.source_dimensions, plan.output_dimensions) => {
                frame.textures_reused = true;
                frame
            }
            _ => self.create_frame(plan.source_dimensions, plan.output_dimensions)?,
        };
        let working = frame
            .working_view
            .as_ref()
            .expect("reduced preview frame has a linear working texture");
        let submitted = self.develop_fit(
            &plan,
            recipe,
            output_policy,
            RenderTarget {
                pipeline: &self.pipeline,
                textures: &[view_entry(1, working), view_entry(2, &frame.display_view)],
                headroom: None,
            },
        )?;
        frame.submission_time = submitted.elapsed();
        let completion = Arc::new(AtomicU64::new(0));
        let completion_writer = Arc::clone(&completion);
        self.queue.on_submitted_work_done(move || {
            completion_writer.store(elapsed_nanos(submitted).max(1), Ordering::Release);
        });
        frame.queue_completion_nanos = completion;
        Ok(frame)
    }

    /// Check a fit render of `recipe` and resolve what does not depend on the rendition.
    pub(super) fn plan_fit<'a>(
        &self,
        source: &'a GpuPreviewSource,
        recipe: &EditRecipe,
        allow_stale_clip_white_balance: bool,
    ) -> Result<RenderPlan<ReducedImages<'a>>, GpuPreviewError> {
        Self::validate_recipe(recipe)?;
        if !highlight_adjustments_match(source.highlight_adjustments(), recipe.raw.highlights) {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "the GPU source was prepared with different RAW highlight settings"
                    .to_owned(),
            });
        }
        if !optics_provenance_matches(source.optics_provenance(), &recipe.optics) {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "the GPU source was prepared with different lens-profile settings"
                    .to_owned(),
            });
        }
        let color = source.resolve_recipe_color(recipe, allow_stale_clip_white_balance)?;
        let images = source.images_for(recipe)?;
        let orientation = recipe
            .geometry
            .orientation_override
            .unwrap_or(source.source_orientation);
        let source_size = (
            usize::try_from(source.width).map_err(|_| GpuPreviewError::InvalidInput {
                reason: "source width does not fit this platform's usize".to_owned(),
            })?,
            usize::try_from(source.height).map_err(|_| GpuPreviewError::InvalidInput {
                reason: "source height does not fit this platform's usize".to_owned(),
            })?,
        );
        let (output_geometry, output_dimensions) =
            self.output_geometry(source_size, orientation, recipe)?;
        self.preview_workgroups(output_dimensions)?;
        Ok(RenderPlan {
            images,
            color,
            source_dimensions: (source.width, source.height),
            output_geometry,
            output_dimensions,
        })
    }

    /// Submit the one dispatch of a fit render into `target`, without waiting for it. Returns
    /// the time at which it was submitted.
    pub(super) fn develop_fit(
        &self,
        plan: &RenderPlan<ReducedImages<'_>>,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        target: RenderTarget<'_>,
    ) -> Result<Instant, GpuPreviewError> {
        let workgroups = self.preview_workgroups(plan.output_dimensions)?;
        let planes = self.write_parameters(plan, recipe, output_policy, target.headroom)?;
        let coverage = self
            .fit_coverage
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .update(
                &self.device,
                &self.queue,
                &planes,
                plan.source_dimensions,
                self.budget,
            )?;
        let refined = self.prepare_fit_refined_masks(
            plan.images,
            plan.source_dimensions,
            &plan.color,
            recipe,
            coverage.as_ref(),
        )?;
        let presence = self.prepare_fit_presence(
            plan.images,
            plan.source_dimensions,
            recipe,
            coverage.as_ref(),
            &refined,
        )?;
        let lut = self.lut_view();
        let mut entries = plan.images.entries(&self.empty_detail);
        entries.extend_from_slice(target.textures);
        entries.extend(self.color_entries(coverage.as_ref(), &refined, &lut, &presence));
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rohditor GPU preview bind group"),
            layout: &target.pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let submitted = Instant::now();
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rohditor GPU preview commands"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("rohditor GPU downstream preview pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(target.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(workgroups.0, workgroups.1, 1);
        }
        self.queue.submit([encoder.finish()]);
        Ok(submitted)
    }

    /// Reject recipes that fail validation or use a stage the GPU lacks.
    fn validate_recipe(recipe: &EditRecipe) -> Result<(), GpuPreviewError> {
        recipe.validate().map_err(invalid_input)?;
        Self::require_supported_stages(recipe)
    }

    /// The oriented, cropped output of a `source`-sized image, and its size
    /// once checked against the device's texture limits.
    fn output_geometry(
        &self,
        (source_width, source_height): (usize, usize),
        orientation: Orientation,
        recipe: &EditRecipe,
    ) -> Result<(OutputGeometry, (u32, u32)), GpuPreviewError> {
        let geometry = OutputGeometry::transformed(
            (source_width, source_height),
            orientation,
            recipe.geometry.keystone,
            recipe.geometry.straighten_degrees,
            recipe.geometry.crop,
        )
        .map_err(invalid_input)?;
        let (width, height) = geometry.output_dimensions();
        let dimensions = self.capabilities.validate_dimensions(width, height)?;
        Ok((geometry, dimensions))
    }

    /// Workgroups of one dispatch over the whole output, checked against the
    /// device limit.
    fn preview_workgroups(
        &self,
        (width, height): (u32, u32),
    ) -> Result<(u32, u32), GpuPreviewError> {
        let workgroups_x = width.div_ceil(WORKGROUP_EDGE);
        let workgroups_y = height.div_ceil(WORKGROUP_EDGE);
        let limit = self.capabilities.max_compute_workgroups_per_dimension;
        if workgroups_x > limit || workgroups_y > limit {
            return Err(GpuPreviewError::InvalidDimensions {
                width: width as usize,
                height: height as usize,
                reason: format!(
                    "requires {workgroups_x}x{workgroups_y} workgroups, but the shared device limit is {limit}"
                ),
            });
        }
        Ok((workgroups_x, workgroups_y))
    }

    /// Write the parameter block and the recipe's tables for one render, of the extended
    /// rendition when it has a `headroom`. Returns the brushes and raster masks that still need
    /// coverage planes.
    fn write_parameters<'recipe, Images>(
        &self,
        plan: &RenderPlan<Images>,
        recipe: &'recipe EditRecipe,
        output_policy: OutputPolicy,
        headroom: Option<f32>,
    ) -> Result<Vec<&'recipe rohditor_edit::MaskShape>, GpuPreviewError> {
        let mut parameters = build_parameters(
            plan.source_dimensions,
            plan.output_geometry,
            recipe,
            output_policy,
            DisplayColorSpace::SRGB,
            &plan.color,
            self.luts.active(recipe),
        );
        if let Some(headroom) = headroom {
            set_extended_rendition(&mut parameters, headroom);
            self.upload_extended_rendering(recipe, headroom)?;
        }
        self.queue
            .write_buffer(&self.parameters, 0, bytemuck::cast_slice(&parameters));
        self.upload_recipe_tables(
            recipe,
            plan.color.profile_look.as_ref(),
            plan.source_dimensions,
        )
    }

    /// Bindings 3 to 11 and 16, shared by every pipeline that develops color: parameters, the
    /// adjustment, base-rendering and profile tables, the mask coverage planes, the LUT
    /// ([`Self::lut_view`]), the presence textures, and the refined mask planes.
    pub(crate) fn color_entries<'a>(
        &'a self,
        coverage: Option<&'a wgpu::TextureView>,
        refined: &'a wgpu::TextureView,
        lut: &'a wgpu::TextureView,
        presence: &'a PresenceViews,
    ) -> [wgpu::BindGroupEntry<'a>; 10] {
        let [haze, clarity, texture] = presence.entries();
        [
            buffer_entry(3, &self.parameters),
            buffer_entry(4, &self.adjustment_tables),
            buffer_entry(5, &self.base_rendering_lut),
            buffer_entry(6, &self.profile_tables),
            view_entry(7, coverage.unwrap_or(&self.empty_coverage)),
            view_entry(8, lut),
            haze,
            clarity,
            texture,
            view_entry(16, refined),
        ]
    }

    /// Copy a display texture back and wait for it, for tests, diagnostics, or a
    /// one-shot picker sample. A frontend on the shared device displays
    /// [`GpuPreviewFrame::display_view`] directly instead; one that cannot uses
    /// [`Self::begin_display_readback`], which does not block.
    pub fn readback_display(
        &self,
        frame: &GpuPreviewFrame,
    ) -> Result<GpuDisplayReadback, GpuPreviewError> {
        let mut pending = self.begin_display_readback(frame)?;
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|error| GpuPreviewError::Readback {
                reason: format!("{error:?}"),
            })?;
        if !pending.poll_ready()? {
            return Err(GpuPreviewError::Readback {
                reason: "GPU readback did not complete after a blocking poll".to_owned(),
            });
        }
        pending.finish()
    }

    /// Submit the histogram count of a frame's display texture without waiting
    /// for it. Only the bins are read back.
    pub fn begin_histogram(&self, frame: &GpuPreviewFrame) -> GpuHistogramPending {
        let (width, height) = frame.output_dimensions;
        self.histogram.begin(&frame.display_view, width, height)
    }

    /// Submit a readback of a frame's display texture without waiting for it.
    /// The caller polls the device and the returned request; see
    /// [`GpuDisplayReadbackPending`].
    pub fn begin_display_readback(
        &self,
        frame: &GpuPreviewFrame,
    ) -> Result<GpuDisplayReadbackPending, GpuPreviewError> {
        begin_texture_readback(&self.device, &self.queue, &frame.display_texture)
    }

    /// Block until already-submitted queue work completes.
    ///
    /// The desktop UI does not call this method; it is intended for controlled
    /// benchmarks and diagnostics that need a completed wall-time sample.
    pub fn wait_for_queue(&self) -> Result<(), GpuPreviewError> {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|error| GpuPreviewError::Synchronization {
                reason: format!("{error:?}"),
            })?;
        Ok(())
    }

    fn create_frame(
        &self,
        source_dimensions: (u32, u32),
        output_dimensions: (u32, u32),
    ) -> Result<GpuPreviewFrame, GpuPreviewError> {
        let memory = crate::memory::Reservation::try_new(
            u64::from(source_dimensions.0) * u64::from(source_dimensions.1) * 8
                + u64::from(output_dimensions.0) * u64::from(output_dimensions.1) * 4,
            self.budget,
        )?;
        let working_texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rohditor GPU linear working preview"),
            size: extent(source_dimensions),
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
        let display_texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rohditor GPU sRGB preview"),
            size: extent(output_dimensions),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let working_view = working_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let display_view = display_texture.create_view(&wgpu::TextureViewDescriptor::default());
        Ok(GpuPreviewFrame {
            _memory: memory,
            _working_texture: Some(working_texture),
            working_view: Some(working_view),
            display_texture,
            display_view,
            source_dimensions,
            output_dimensions,
            submission_time: Duration::ZERO,
            queue_completion_nanos: Arc::new(AtomicU64::new(0)),
            textures_reused: false,
        })
    }

    fn create_display_frame(
        &self,
        source_dimensions: (u32, u32),
        output_dimensions: (u32, u32),
    ) -> Result<GpuPreviewFrame, GpuPreviewError> {
        let memory = crate::memory::Reservation::try_new(
            u64::from(output_dimensions.0) * u64::from(output_dimensions.1) * 4,
            self.budget,
        )?;
        let display_texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rohditor direct full-resolution GPU display"),
            size: extent(output_dimensions),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let display_view = display_texture.create_view(&wgpu::TextureViewDescriptor::default());
        Ok(GpuPreviewFrame {
            _memory: memory,
            _working_texture: None,
            working_view: None,
            display_texture,
            display_view,
            source_dimensions,
            output_dimensions,
            submission_time: Duration::ZERO,
            queue_completion_nanos: Arc::new(AtomicU64::new(0)),
            textures_reused: false,
        })
    }
}

pub(crate) fn extent((width, height): (u32, u32)) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

/// A checked render, apart from its rendition and the textures it writes.
pub(super) struct RenderPlan<Images> {
    images: Images,
    color: RenderColor,
    pub(super) source_dimensions: (u32, u32),
    output_geometry: OutputGeometry,
    pub(super) output_dimensions: (u32, u32),
}

/// What a render writes: the pipeline of its rendition, the textures that pipeline binds, and the
/// linear headroom of the extended rendition (`None` for SDR).
pub(super) struct RenderTarget<'a> {
    pub(super) pipeline: &'a wgpu::ComputePipeline,
    pub(super) textures: &'a [wgpu::BindGroupEntry<'a>],
    pub(super) headroom: Option<f32>,
}

/// The buffers and bind groups of one Source 1:1 render, shared by its bands.
struct FullBandBindings<'a> {
    pipeline: &'a wgpu::ComputePipeline,
    /// First row and row count of the band being developed.
    band: wgpu::Buffer,
    color: wgpu::BindGroup,
    output: wgpu::BindGroup,
    camera: CameraBindings,
}

/// Resident planes as a pipeline binds them, and the flag their optics raise on an invalid
/// footprint or sample.
pub(crate) struct CameraBindings {
    pub(crate) group: wgpu::BindGroup,
    pub(crate) failure: wgpu::Buffer,
    pub(crate) failure_staging: wgpu::Buffer,
}

/// The shaders of the downstream pass over a reduced source, and of the direct Source 1:1 pass
/// over resident camera planes. Each has an entry point per rendition.
pub(super) struct PreviewShaders {
    pub(super) fit: wgpu::ShaderModule,
    pub(super) full: wgpu::ShaderModule,
}

impl PreviewShaders {
    fn new(device: &wgpu::Device) -> Self {
        let fit = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rohditor GPU preview shader"),
            source: wgpu::ShaderSource::Wgsl(
                color_shader!("masks/reduced_detail.wgsl", "preview_output.wgsl").into(),
            ),
        });
        let full = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rohditor direct spatial display shader"),
            source: wgpu::ShaderSource::Wgsl(
                color_shader!(
                    "spatial/spatial.wgsl",
                    "spatial/detail_planes.wgsl",
                    "spatial/developed_sample.wgsl",
                    "spatial/full_output.wgsl"
                )
                .into(),
            ),
        });
        Self { fit, full }
    }
}

/// The two pipelines of the SDR rendition.
fn create_pipelines(
    device: &wgpu::Device,
    bind_group_layout: &wgpu::BindGroupLayout,
    shaders: &PreviewShaders,
) -> (wgpu::ComputePipeline, wgpu::ComputePipeline) {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("rohditor GPU preview pipeline layout"),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("rohditor GPU downstream preview"),
        layout: Some(&pipeline_layout),
        module: &shaders.fit,
        entry_point: Some("develop_preview"),
        compilation_options: wgpu::PipelineCompilationOptions::default(),
        cache: None,
    });
    let spatial_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("rohditor direct full-resolution spatial display"),
        layout: None,
        module: &shaders.full,
        entry_point: Some("develop_spatial_full"),
        compilation_options: Default::default(),
        cache: None,
    });
    (pipeline, spatial_pipeline)
}

/// A layout entry visible to the compute stage.
const fn compute_entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty,
        count: None,
    }
}

const fn sampled_plane() -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable: false },
        view_dimension: wgpu::TextureViewDimension::D2,
        multisampled: false,
    }
}

const fn write_only_texture(format: wgpu::TextureFormat) -> wgpu::BindingType {
    wgpu::BindingType::StorageTexture {
        access: wgpu::StorageTextureAccess::WriteOnly,
        format,
        view_dimension: wgpu::TextureViewDimension::D2,
    }
}

const fn buffer_binding(ty: wgpu::BufferBindingType) -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty,
        has_dynamic_offset: false,
        min_binding_size: None,
    }
}

const fn read_only_storage() -> wgpu::BindingType {
    buffer_binding(wgpu::BufferBindingType::Storage { read_only: true })
}

fn buffer_entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}

pub(crate) fn view_entry(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    }
}

pub(super) fn invalid_input(error: impl std::fmt::Display) -> GpuPreviewError {
    GpuPreviewError::InvalidInput {
        reason: error.to_string(),
    }
}

/// Time since `started`, saturated to `u64` nanoseconds.
fn elapsed_nanos(started: Instant) -> u64 {
    started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
}

#[cfg(test)]
#[path = "color_tests.rs"]
mod color_tests;
#[cfg(test)]
#[path = "mask_tests.rs"]
pub(crate) mod mask_tests;

#[cfg(test)]
#[path = "processor_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "geometry_tests.rs"]
mod geometry_tests;
