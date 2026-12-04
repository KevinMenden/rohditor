// The preview facade keeps the wgpu processor private to this crate.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

#[cfg(test)]
use half::f16;
use rohditor_color::{CHROMA_COMPRESS_EPSILON, CHROMA_COMPRESS_SEARCH_ITERATIONS};
use rohditor_core::{
    BASE_RENDERING_LUT_SIZE, CameraCalibration, CameraProfileKey, CancellationToken,
    CorrectionComponents, DemosaicedBase, LINEAR_REC2020_TO_XYZ_D65, Matrix3, OpticsProvenance,
    OutputGeometry, OutputPolicy, ProfileLook, ReconstructedPreview, XYZ_D65_TO_LINEAR_SRGB,
    base_rendering_lut, camera_profile_key, resolve_camera_colour, standard_base_rendering_lut,
};
use rohditor_demosaic::WhiteBalanceGains;
use rohditor_edit::{
    ChannelCurveLuts, CurveChannel, EditRecipe, HighlightAdjustments, LensProfileSelection,
    LightToneLut, RenderingProfileSelection, TONE_CURVE_LUT_SIZE, ToneCurveLut, WhiteBalance,
};
use rohditor_image::{LinearRgbSpace, Orientation};
use wgpu::util::DeviceExt;

use crate::histogram::{GpuHistogramCounter, GpuHistogramPending};
use crate::masks::coverage::{self, BandCoverage, FitCoverage};
use crate::masks::tables::{self, MaskTables};
use crate::{GpuCapabilities, GpuPreviewError};

// Export reuses private source provenance, uniform preparation, and LUT owners.
// Its public facade is independent of presentation and accepts any wgpu device.
#[path = "../export/mod.rs"]
mod export;
pub use export::{GpuExportProcessor, GpuExportResult};

const WORKGROUP_EDGE: u32 = 16;
/// A completed Source 1:1 band is the cancellation boundary. It is intentionally
/// small enough to keep the UI's shared queue responsive without adding a
/// full-resolution intermediate texture.
const FULL_OUTPUT_BAND_ROWS: u32 = 128;
// Keep this in sync with PreviewParameters in preview.wgsl. The vec2 crop
// origin begins after 17 scalar words and is therefore aligned to word 18.
// Output policy/version occupy words 20 and 21. Words 22 and 23 carry the
// shared chroma-compression search contract; vec4 values begin at word 24.
// Words 52..84 hold eight HSL vec4s (controls + shared hue center), 84..96
// hold grading vec4s, 96..100 hold flags and shared numerical constants, and
// 100..112 hold the camera chroma gains (nine) and their active flag, and
// 112..144 hold the DCP table headers and the ProPhoto matrices. Words 144..149
// are the mask words (masks/tables.rs); the struct is padded to sixteen bytes.
const PARAMETER_WORDS: usize = 152;

/// Float capacity of one DCP table in the shared table buffer: the largest
/// table the profile parser accepts, three floats per entry. The shader
/// derives its look-table offset from the same number.
const PROFILE_LOOK_TABLE_OFFSET_FLOATS: usize = rohditor_core::MAX_TABLE_ENTRIES * 3;

/// One uploaded, immutable camera-native preview source. White balance and the
/// camera transform are applied by the downstream shader when the retained
/// source's RAW-stage semantics allow it; clipped sources pin white balance to
/// the selection used to derive their channel ceilings.
pub struct GpuPreviewSource {
    // Conservatively retain the upload staging reservation with the source.
    _memory: crate::memory::Reservation,
    // A texture view does not make the source's ownership explicit. Keep the
    // texture alongside it so the source remains valid for every later edit.
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    width: u32,
    height: u32,
    source_orientation: Orientation,
    white_balance: WhiteBalance,
    highlight_adjustments: HighlightAdjustments,
    detail: Option<rohditor_core::DetailProvenance>,
    neural_denoise: Option<f32>,
    optics_provenance: Option<OpticsProvenance>,
    white_balance_dynamic: bool,
    white_balance_gains: WhiteBalanceGains,
    camera_to_linear_rec2020: Matrix3,
    calibration: Option<CameraCalibration>,
    highlight_camera_profile: CameraProfileKey,
}

impl GpuPreviewSource {
    /// Source dimensions before applying EXIF orientation.
    #[must_use]
    pub const fn source_dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// White-balance selection used when this source was first uploaded.
    #[must_use]
    pub const fn white_balance(&self) -> WhiteBalance {
        self.white_balance
    }

    /// Whether this source can resolve any recipe white balance on the GPU.
    #[must_use]
    pub const fn supports_dynamic_white_balance(&self) -> bool {
        self.white_balance_dynamic
    }

    /// RAW highlight operation that produced this immutable source.
    #[must_use]
    pub const fn highlight_adjustments(&self) -> HighlightAdjustments {
        self.highlight_adjustments
    }

    /// Lens correction provenance for the retained source, when enabled.
    #[must_use]
    pub fn optics_provenance(&self) -> Option<&OpticsProvenance> {
        self.optics_provenance.as_ref()
    }

    /// Whether the retained camera-native source was produced for the given
    /// optics recipe. This is used by the desktop before attempting a cheap
    /// downstream-only GPU rerender.
    #[must_use]
    pub fn optics_matches_recipe(&self, adjustments: &rohditor_edit::OpticsAdjustments) -> bool {
        optics_provenance_matches(self.optics_provenance(), adjustments)
    }

    /// Whether the source provenance permits evaluating the complete recipe
    /// without uploading a new camera-native texture.
    #[must_use]
    pub fn matches_recipe(&self, recipe: &EditRecipe) -> bool {
        self.matches_recipe_with_clip_draft(recipe, false)
    }

    /// Whether this source can provide an interactive white-balance draft.
    ///
    /// Clip derives its exact per-channel RAW ceilings from white balance, but
    /// the retained camera-native pixels are still a useful draft everywhere
    /// except already-clipped highlights. The desktop replaces this draft with
    /// an exact reconstruction when the gesture ends.
    #[must_use]
    pub fn supports_white_balance_draft(&self, recipe: &EditRecipe) -> bool {
        self.matches_recipe_with_clip_draft(recipe, true)
    }

    fn matches_recipe_with_clip_draft(
        &self,
        recipe: &EditRecipe,
        allow_stale_clip_white_balance: bool,
    ) -> bool {
        if self.detail != rohditor_core::DetailProvenance::for_recipe(recipe)
            || !rohditor_core::neural_denoise_matches(self.neural_denoise, recipe)
        {
            return false;
        }
        if !highlight_adjustments_match(self.highlight_adjustments, recipe.raw.highlights) {
            return false;
        }
        if self.calibration.is_none()
            && self.highlight_camera_profile != camera_profile_key(&recipe.color.camera_profile)
        {
            return false;
        }
        if !self.white_balance_dynamic && recipe.color.white_balance != self.white_balance {
            let clipped_camera_source = allow_stale_clip_white_balance
                && self.calibration.is_some()
                && self.highlight_adjustments.method == rohditor_edit::HighlightMethod::Clip
                && self.highlight_camera_profile
                    == camera_profile_key(&recipe.color.camera_profile);
            if !clipped_camera_source {
                return false;
            }
        }
        if self.highlight_adjustments.method == rohditor_edit::HighlightMethod::Clip
            && matches!(
                recipe.color.white_balance,
                WhiteBalance::TemperatureTint { .. }
            )
        {
            return self.highlight_camera_profile
                == camera_profile_key(&recipe.color.camera_profile);
        }
        true
    }

    fn resolve_recipe_colour(
        &self,
        recipe: &EditRecipe,
        allow_stale_clip_white_balance: bool,
    ) -> Result<(WhiteBalanceGains, Matrix3, Option<ProfileLook>), GpuPreviewError> {
        if !self.matches_recipe_with_clip_draft(recipe, allow_stale_clip_white_balance) {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "the GPU source provenance does not match the requested recipe".to_owned(),
            });
        }
        if let Some(calibration) = &self.calibration {
            let resolved = resolve_camera_colour(
                calibration,
                &recipe.color.camera_profile,
                recipe.color.white_balance,
            )
            .map_err(|error| GpuPreviewError::InvalidInput {
                reason: error.to_string(),
            })?;
            Ok((
                resolved.white_balance_gains,
                resolved.camera_to_linear_rec2020,
                resolved.profile_look,
            ))
        } else {
            // A source built from a CPU base already has its profile tables
            // applied, so the shader must not apply them again.
            Ok((
                self.white_balance_gains,
                self.camera_to_linear_rec2020,
                None,
            ))
        }
    }

    /// Estimated bytes occupied by the retained RGBA32Float source texture.
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(16)
    }
}

/// CPU-packed f32 upload payload for one immutable linear source.
///
/// Creating this payload performs no `wgpu` work, so the desktop worker can do
/// the conversion before handing it to the UI thread for the single GPU upload.
#[derive(Debug)]
pub struct GpuPreviewUpload {
    texels: Vec<f32>,
    width: u32,
    height: u32,
    source_orientation: Orientation,
    white_balance: WhiteBalance,
    highlight_adjustments: HighlightAdjustments,
    detail: Option<rohditor_core::DetailProvenance>,
    neural_denoise: Option<f32>,
    optics_provenance: Option<OpticsProvenance>,
    white_balance_dynamic: bool,
    white_balance_gains: WhiteBalanceGains,
    camera_to_linear_rec2020: Matrix3,
    calibration: Option<CameraCalibration>,
    highlight_camera_profile: CameraProfileKey,
}

impl GpuPreviewUpload {
    /// Pack a typed, camera-converted linear Rec.2020 base as RGBA32Float texels.
    pub fn from_demosaiced_base(base: &DemosaicedBase) -> Result<Self, GpuPreviewError> {
        Self::from_demosaiced_base_cancellable(base, &CancellationToken::new())
    }

    /// Pack a base while observing the desktop preview's cancellation token.
    pub fn from_demosaiced_base_cancellable(
        base: &DemosaicedBase,
        cancellation: &CancellationToken,
    ) -> Result<Self, GpuPreviewError> {
        let image = base.image();
        if image.space() != LinearRgbSpace::Rec2020D65 {
            return Err(GpuPreviewError::InvalidInput {
                reason: "the GPU boundary requires a linear Rec.2020/D65 base".to_owned(),
            });
        }
        let (width, height) = upload_dimensions(image.width(), image.height())?;
        let texels = pack_rgba32f(
            image.data(),
            image.width(),
            image.height(),
            image.row_stride(),
            cancellation,
        )?;
        Ok(Self {
            texels,
            width,
            height,
            source_orientation: base.source_orientation(),
            white_balance: base.white_balance(),
            highlight_adjustments: base.highlight_adjustments(),
            detail: base.detail(),
            neural_denoise: base.neural_denoise(),
            optics_provenance: base.optics_provenance().cloned(),
            white_balance_dynamic: false,
            white_balance_gains: WhiteBalanceGains::identity(),
            camera_to_linear_rec2020: Matrix3::identity(),
            calibration: None,
            highlight_camera_profile: base.camera_profile_key().clone(),
        })
    }

    /// Pack an immutable camera-native reconstruction and resolve its white
    /// balance as shader parameters. This is the interactive cache boundary.
    pub fn from_reconstructed_preview(
        reconstructed: &ReconstructedPreview,
        white_balance: WhiteBalance,
    ) -> Result<Self, GpuPreviewError> {
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights = reconstructed.highlight_adjustments();
        rohditor_core::DetailProvenance::write_settings(reconstructed.detail(), &mut recipe);
        recipe.color.camera_profile = reconstructed.profile_selection().clone();
        recipe.color.white_balance = white_balance;
        Self::from_reconstructed_preview_for_recipe(
            reconstructed,
            &recipe,
            &CancellationToken::new(),
        )
    }

    /// Pack a camera-native reconstruction for the exact current recipe. The
    /// reconstruction may reuse its camera-native pixels when the selected
    /// profile changes, so profile evaluation remains a downstream operation.
    pub fn from_reconstructed_preview_for_recipe(
        reconstructed: &ReconstructedPreview,
        recipe: &EditRecipe,
        cancellation: &CancellationToken,
    ) -> Result<Self, GpuPreviewError> {
        let image = reconstructed.image();
        if image.space() != LinearRgbSpace::CameraNative {
            return Err(GpuPreviewError::InvalidInput {
                reason: "the GPU camera source requires camera-native linear RGB".to_owned(),
            });
        }
        if !reconstructed.matches_capture_recipe(recipe) {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "capture sharpening does not match the prepared source".to_owned(),
            });
        }
        if !reconstructed.matches_highlight_recipe(recipe) {
            return Err(GpuPreviewError::BaseMismatch {
                reason:
                    "the GPU source was prepared with different RAW highlight or profile provenance"
                        .to_owned(),
            });
        }
        let resolved = resolve_camera_colour(
            reconstructed.calibration(),
            &recipe.color.camera_profile,
            recipe.color.white_balance,
        )
        .map_err(|error| GpuPreviewError::InvalidInput {
            reason: error.to_string(),
        })?;
        let gains = resolved.white_balance_gains;
        let white_balance = recipe.color.white_balance;
        let white_balance_dynamic = reconstructed.supports_dynamic_white_balance();
        if !white_balance_dynamic && white_balance != reconstructed.highlight_white_balance() {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "this clipped camera-native source cannot change white balance without a rebuild"
                    .to_owned(),
            });
        }
        let (width, height) = upload_dimensions(image.width(), image.height())?;
        let texels = pack_rgba32f(
            image.data(),
            image.width(),
            image.height(),
            image.row_stride(),
            cancellation,
        )?;
        Ok(Self {
            texels,
            width,
            height,
            source_orientation: reconstructed.source_orientation(),
            white_balance,
            highlight_adjustments: reconstructed.highlight_adjustments(),
            detail: reconstructed.detail(),
            neural_denoise: reconstructed.neural_denoise(),
            optics_provenance: reconstructed.optics_provenance().cloned(),
            white_balance_dynamic,
            white_balance_gains: gains,
            camera_to_linear_rec2020: resolved.camera_to_linear_rec2020,
            calibration: Some(reconstructed.calibration().clone()),
            highlight_camera_profile: reconstructed.camera_profile_key().clone(),
        })
    }

    /// Source dimensions before physical orientation.
    #[must_use]
    pub const fn source_dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// White-balance selection used when this upload was prepared.
    #[must_use]
    pub const fn white_balance(&self) -> WhiteBalance {
        self.white_balance
    }

    /// Whether the uploaded camera-native source can change white balance
    /// without another RAW-stage reconstruction.
    #[must_use]
    pub const fn supports_dynamic_white_balance(&self) -> bool {
        self.white_balance_dynamic
    }

    /// RAW highlight operation that produced this upload.
    #[must_use]
    pub const fn highlight_adjustments(&self) -> HighlightAdjustments {
        self.highlight_adjustments
    }
}

/// GPU textures produced by one downstream preview dispatch.
pub struct GpuPreviewFrame {
    _memory: crate::memory::Reservation,
    // Keep the linear texture alive for future stages even though the current
    // fused dispatch does not read it back in a second pass.
    _working_texture: Option<wgpu::Texture>,
    working_view: Option<wgpu::TextureView>,
    display_texture: wgpu::Texture,
    display_view: wgpu::TextureView,
    source_dimensions: (u32, u32),
    output_dimensions: (u32, u32),
    submission_time: Duration,
    queue_completion_nanos: Arc<AtomicU64>,
    textures_reused: bool,
}

impl std::fmt::Debug for GpuPreviewFrame {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GpuPreviewFrame")
            .field("source_dimensions", &self.source_dimensions)
            .field("output_dimensions", &self.output_dimensions)
            .field("estimated_bytes", &self.estimated_bytes())
            .field("textures_reused", &self.textures_reused)
            .finish_non_exhaustive()
    }
}

impl GpuPreviewFrame {
    /// The oriented display texture view, ready to sample on the shared device.
    /// A frontend registers this view with its own toolkit's renderer; it is
    /// never read back for normal display.
    #[must_use]
    pub const fn display_view(&self) -> &wgpu::TextureView {
        &self.display_view
    }

    /// Dimensions after physical orientation.
    #[must_use]
    pub const fn output_dimensions(&self) -> (u32, u32) {
        self.output_dimensions
    }

    /// CPU time spent encoding and submitting the dispatch. This is not a GPU
    /// execution measurement; timestamp-query availability is reported through
    /// [`GpuCapabilities`].
    #[must_use]
    pub const fn submission_time(&self) -> Duration {
        self.submission_time
    }

    /// Wall time until the shared queue reports all work submitted before this
    /// preview as complete. This includes queueing delay and is an intentionally
    /// conservative fallback when timestamp queries are unavailable.
    #[must_use]
    pub fn queue_completion_time(&self) -> Option<Duration> {
        let nanos = self.queue_completion_nanos.load(Ordering::Acquire);
        (nanos != 0).then(|| Duration::from_nanos(nanos))
    }

    /// Whether this dispatch reused both output textures from the prior frame.
    #[must_use]
    pub const fn textures_reused(&self) -> bool {
        self.textures_reused
    }

    /// Estimated bytes occupied by the working and display textures.
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        let working = self.working_view.as_ref().map_or(0, |_| {
            (self.source_dimensions.0 as usize)
                .saturating_mul(self.source_dimensions.1 as usize)
                .saturating_mul(8)
        });
        let display = (self.output_dimensions.0 as usize)
            .saturating_mul(self.output_dimensions.1 as usize)
            .saturating_mul(4);
        working.saturating_add(display)
    }

    fn can_reuse(&self, source_dimensions: (u32, u32), output_dimensions: (u32, u32)) -> bool {
        self.working_view.is_some()
            && self.source_dimensions == source_dimensions
            && self.output_dimensions == output_dimensions
    }

    fn can_reuse_display_only(&self, output_dimensions: (u32, u32)) -> bool {
        self.working_view.is_none() && self.output_dimensions == output_dimensions
    }
}

/// RGBA8 pixels obtained through an explicit test/diagnostics readback.
/// Normal desktop preview display never constructs this type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuDisplayReadback {
    /// Width of the oriented display image.
    pub width: u32,
    /// Height of the oriented display image.
    pub height: u32,
    /// Packed, row-major RGBA8 texels.
    pub rgba: Vec<u8>,
}

/// A display-texture readback in flight, behind [`GpuPreviewProcessor::readback_display`].
///
/// The request owns the staging buffer until the map callback reports that it
/// is ready.
pub(crate) struct GpuDisplayReadbackPending {
    buffer: wgpu::Buffer,
    width: u32,
    height: u32,
    unpadded_bytes_per_row: usize,
    padded_bytes_per_row: usize,
    ready: mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
}

impl GpuDisplayReadbackPending {
    /// Whether the GPU has completed the copy, so that [`Self::finish`] can follow. Must not be
    /// called again once it returned `true`.
    pub fn poll_ready(&mut self) -> Result<bool, GpuPreviewError> {
        let result = match self.ready.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return Ok(false),
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err(GpuPreviewError::Readback {
                    reason: "GPU readback completion channel closed unexpectedly".to_owned(),
                });
            }
        };
        result.map_err(|error| GpuPreviewError::Readback {
            reason: error.to_string(),
        })?;
        Ok(true)
    }

    /// Copy the pixels out after [`Self::poll_ready`] returned `true`. Takes several milliseconds
    /// for a large frame; may run on any thread.
    pub fn finish(self) -> Result<GpuDisplayReadback, GpuPreviewError> {
        let mapped = self.buffer.slice(..).get_mapped_range();
        let output_len = self
            .unpadded_bytes_per_row
            .checked_mul(self.height as usize)
            .ok_or_else(|| GpuPreviewError::Readback {
                reason: "readback output size overflowed".to_owned(),
            })?;
        let mut rgba = Vec::with_capacity(output_len);
        for row in mapped
            .chunks_exact(self.padded_bytes_per_row)
            .take(self.height as usize)
        {
            rgba.extend_from_slice(&row[..self.unpadded_bytes_per_row]);
        }
        drop(mapped);
        self.buffer.unmap();
        Ok(GpuDisplayReadback {
            width: self.width,
            height: self.height,
            rgba,
        })
    }
}

/// Downstream GPU preview processor using the device and queue created by the
/// frontend. It intentionally never creates a second adapter or device.
pub struct GpuPreviewProcessor {
    _memory: crate::memory::Reservation,
    device: wgpu::Device,
    queue: wgpu::Queue,
    capabilities: GpuCapabilities,
    pipeline: wgpu::ComputePipeline,
    spatial_pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    parameters: wgpu::Buffer,
    base_rendering_lut: wgpu::Buffer,
    pub(crate) profile_tables: wgpu::Buffer,
    /// The global Light tone LUT and the mask tables (`masks.wgsl`).
    adjustment_tables: wgpu::Buffer,
    /// Bound when a recipe has no brushes or raster masks.
    empty_coverage: wgpu::TextureView,
    /// Brush planes of the fit preview, kept between renders. `render` takes `&self`.
    fit_coverage: Mutex<FitCoverage>,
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
        let capabilities = GpuCapabilities::detect(adapter, device, target_format);
        capabilities.validate_preview_support()?;

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rohditor GPU preview bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba16Float,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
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
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rohditor GPU preview pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rohditor GPU preview shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../preview.wgsl"),
                    "\n",
                    include_str!("../color_adjustments.wgsl"),
                    "\n",
                    include_str!("../masks/masks.wgsl"),
                    "\n",
                    include_str!("../preview_output.wgsl")
                )
                .into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("rohditor GPU downstream preview"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("develop_preview"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        let spatial_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rohditor direct spatial display shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../preview.wgsl"),
                    "\n",
                    include_str!("../color_adjustments.wgsl"),
                    "\n",
                    include_str!("../masks/masks.wgsl"),
                    "\n",
                    include_str!("../spatial/spatial.wgsl"),
                    "\n",
                    include_str!("../spatial/full_output.wgsl")
                )
                .into(),
            ),
        });
        let spatial_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("rohditor direct full-resolution spatial display"),
            layout: None,
            module: &spatial_shader,
            entry_point: Some("develop_spatial_full"),
            compilation_options: Default::default(),
            cache: None,
        });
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
        let base_rendering_lut = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rohditor shared base-rendering LUT"),
            size: (BASE_RENDERING_LUT_SIZE * size_of::<f32>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(
            &base_rendering_lut,
            0,
            bytemuck::cast_slice(standard_base_rendering_lut().values()),
        );
        let profile_tables = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rohditor DCP profile tables"),
            size: (2 * PROFILE_LOOK_TABLE_OFFSET_FLOATS * size_of::<f32>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Ok(Self {
            device: device.clone(),
            _memory: crate::memory::Reservation::try_new(
                64 * 1024 + tables::TABLE_BYTES,
                crate::spatial::resources::DEFAULT_BUDGET,
            )?,
            queue: queue.clone(),
            capabilities,
            pipeline,
            spatial_pipeline,
            bind_group_layout,
            parameters,
            base_rendering_lut,
            profile_tables,
            adjustment_tables,
            empty_coverage: coverage::empty_view(device),
            fit_coverage: Mutex::default(),
            histogram: GpuHistogramCounter::new(device, queue),
        })
    }

    /// Facts about the shared adapter/device and preview format support.
    #[must_use]
    pub const fn capabilities(&self) -> &GpuCapabilities {
        &self.capabilities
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
        if let Some(look) = look {
            self.upload_profile_tables(look);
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

    /// Upload a DCP profile's tables. The shader reads the header words in the
    /// parameter block, so stale table data is harmless when a profile without
    /// tables follows: its headers mark both tables absent.
    fn upload_profile_tables(&self, look: &ProfileLook) {
        for (table, float_offset) in [
            (&look.hue_sat_map, 0),
            (&look.look_table, PROFILE_LOOK_TABLE_OFFSET_FLOATS),
        ] {
            if let Some(table) = table {
                self.queue.write_buffer(
                    &self.profile_tables,
                    (float_offset * size_of::<f32>()) as u64,
                    bytemuck::cast_slice(&table.deltas),
                );
            }
        }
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
            crate::spatial::resources::DEFAULT_BUDGET,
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
            _memory: memory,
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
            white_balance_gains: upload.white_balance_gains,
            camera_to_linear_rec2020: upload.camera_to_linear_rec2020,
            calibration: upload.calibration,
            highlight_camera_profile: upload.highlight_camera_profile,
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
        {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "spatial GPU source provenance does not match the recipe".into(),
            });
        }
        let resolved = resolve_camera_colour(
            description.calibration(),
            &recipe.color.camera_profile,
            recipe.color.white_balance,
        )
        .map_err(|error| GpuPreviewError::InvalidInput {
            reason: error.to_string(),
        })?;
        let (width, height) = description.target_dimensions();
        let (width, height) = upload_dimensions(width, height)?;
        let white_balance_dynamic =
            description.highlight_adjustments().method != rohditor_edit::HighlightMethod::Clip;
        Ok(GpuPreviewSource {
            _memory: preview._memory,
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
            white_balance_gains: resolved.white_balance_gains,
            camera_to_linear_rec2020: resolved.camera_to_linear_rec2020,
            calibration: Some(description.calibration().clone()),
            highlight_camera_profile: description.camera_profile_key().clone(),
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
    /// display texture. Optics and downstream colour processing remain on the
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
        if cancellation.is_cancelled() {
            return Err(GpuPreviewError::Cancelled);
        }
        let scopes = crate::error_scopes::ErrorScopes::push(&self.device);
        let result =
            self.render_spatial_full_inner(source, recipe, output_policy, reusable, cancellation);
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
        recipe
            .validate()
            .map_err(|error| GpuPreviewError::InvalidInput {
                reason: error.to_string(),
            })?;
        Self::require_supported_stages(recipe)?;
        let description = &source.description;
        if !description.matches_capture_recipe(recipe)
            || description.defringe() != rohditor_core::DefringeProvenance::for_recipe(recipe)
            || !highlight_adjustments_match(
                description.highlight_adjustments(),
                recipe.raw.highlights,
            )
            || !optics_provenance_matches(description.optics().provenance(), &recipe.optics)
            || description.camera_profile_key() != &camera_profile_key(&recipe.color.camera_profile)
            || (description.highlight_adjustments().method == rohditor_edit::HighlightMethod::Clip
                && description.highlight_white_balance() != recipe.color.white_balance)
        {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "full-resolution spatial source provenance does not match the recipe"
                    .into(),
            });
        }
        let resolved = resolve_camera_colour(
            description.calibration(),
            &recipe.color.camera_profile,
            recipe.color.white_balance,
        )
        .map_err(|error| GpuPreviewError::InvalidInput {
            reason: error.to_string(),
        })?;
        let (source_width, source_height) = description.source_dimensions();
        let orientation = recipe
            .geometry
            .orientation_override
            .unwrap_or(description.source_orientation());
        let output_geometry = OutputGeometry::new(
            source_width,
            source_height,
            orientation,
            recipe.geometry.crop,
        )
        .map_err(|error| GpuPreviewError::InvalidInput {
            reason: error.to_string(),
        })?;
        let output_dimensions = self.capabilities.validate_dimensions(
            output_geometry.output_dimensions().0,
            output_geometry.output_dimensions().1,
        )?;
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
        let source_dimensions = (source_width as u32, source_height as u32);
        let output_bytes = u64::from(output_dimensions.0) * u64::from(output_dimensions.1) * 4;
        if source
            .planes
            .layout
            .resident_bytes
            .saturating_add(output_bytes)
            > crate::spatial::resources::DEFAULT_BUDGET.saturating_sub(64 * 1024)
        {
            return Err(GpuPreviewError::OverBudget {
                reason: "resident camera source and Source 1:1 display exceed the GPU budget"
                    .into(),
            });
        }
        let (mut frame, textures_reused) = match reusable {
            Some(frame) if frame.can_reuse_display_only(output_dimensions) => (frame, true),
            _ => (
                self.create_display_frame(source_dimensions, output_dimensions)?,
                false,
            ),
        };
        frame.textures_reused = textures_reused;

        let parameters = build_parameters(
            source_dimensions,
            orientation,
            output_geometry,
            recipe,
            output_policy,
            resolved.white_balance_gains,
            resolved.camera_to_linear_rec2020,
            resolved.profile_look.as_ref(),
        );
        self.queue
            .write_buffer(&self.parameters, 0, bytemuck::cast_slice(&parameters));
        let planes =
            self.upload_recipe_tables(recipe, resolved.profile_look.as_ref(), source_dimensions)?;
        let mut coverage = BandCoverage::new(
            &self.device,
            &planes,
            source_dimensions,
            output_geometry,
            FULL_OUTPUT_BAND_ROWS,
            crate::spatial::resources::DEFAULT_BUDGET,
        )?;
        let optics = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("full-resolution GPU optics parameters"),
                contents: bytemuck::cast_slice(&crate::spatial::reduction::pack_optics_parameters(
                    &source.planes.layout,
                    description.optics().execution(),
                )),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let failure = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("full-resolution GPU spatial failure flag"),
                contents: &[0; 4],
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            });
        let failure_staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("full-resolution GPU spatial failure readback"),
            size: 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let band = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("full-resolution GPU display band"),
            size: 8,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let colour_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("full-resolution GPU colour bindings"),
            layout: &self.spatial_pipeline.get_bind_group_layout(0),
            entries: &[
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
                    resource: wgpu::BindingResource::TextureView(
                        coverage.view().unwrap_or(&self.empty_coverage),
                    ),
                },
            ],
        });
        let output_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("full-resolution GPU display binding"),
            layout: &self.spatial_pipeline.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(&frame.display_view),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: band.as_entire_binding(),
                },
            ],
        });
        let plane_entries = source.planes.sampled_entries();
        let spatial_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("full-resolution resident camera bindings"),
            layout: &self.spatial_pipeline.get_bind_group_layout(2),
            entries: &[
                plane_entries[0].clone(),
                plane_entries[1].clone(),
                plane_entries[2].clone(),
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: optics.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: failure.as_entire_binding(),
                },
            ],
        });
        let submitted = Instant::now();
        for first_row in (0..output_dimensions.1).step_by(FULL_OUTPUT_BAND_ROWS as usize) {
            if cancellation.is_cancelled() {
                return Err(GpuPreviewError::Cancelled);
            }
            let row_count = (output_dimensions.1 - first_row).min(FULL_OUTPUT_BAND_ROWS);
            self.queue
                .write_buffer(&band, 0, bytemuck::cast_slice(&[first_row, row_count]));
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
                pass.set_pipeline(&self.spatial_pipeline);
                pass.set_bind_group(0, &colour_bind_group, &[]);
                pass.set_bind_group(1, &output_bind_group, &[]);
                pass.set_bind_group(2, &spatial_bind_group, &[]);
                pass.dispatch_workgroups(workgroups_x, row_count.div_ceil(WORKGROUP_EDGE), 1);
            }
            encoder.copy_buffer_to_buffer(&failure, 0, &failure_staging, 0, 4);
            self.queue.submit([encoder.finish()]);
            crate::spatial::reduction::read_failure(&self.device, &failure_staging, cancellation)?;
        }
        frame.submission_time = submitted.elapsed();
        let completion = Arc::new(AtomicU64::new(0));
        completion.store(
            submitted.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64,
            Ordering::Release,
        );
        frame.queue_completion_nanos = completion;
        Ok(frame)
    }

    fn render_with_clip_draft(
        &self,
        source: &GpuPreviewSource,
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
        reusable: Option<GpuPreviewFrame>,
        allow_stale_clip_white_balance: bool,
    ) -> Result<GpuPreviewFrame, GpuPreviewError> {
        recipe
            .validate()
            .map_err(|error| GpuPreviewError::InvalidInput {
                reason: error.to_string(),
            })?;
        Self::require_supported_stages(recipe)?;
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
        let (white_balance_gains, camera_to_linear_rec2020, profile_look) =
            source.resolve_recipe_colour(recipe, allow_stale_clip_white_balance)?;
        let orientation = recipe
            .geometry
            .orientation_override
            .unwrap_or(source.source_orientation);
        let source_width =
            usize::try_from(source.width).map_err(|_| GpuPreviewError::InvalidInput {
                reason: "source width does not fit this platform's usize".to_owned(),
            })?;
        let source_height =
            usize::try_from(source.height).map_err(|_| GpuPreviewError::InvalidInput {
                reason: "source height does not fit this platform's usize".to_owned(),
            })?;
        let output_geometry = OutputGeometry::new(
            source_width,
            source_height,
            orientation,
            recipe.geometry.crop,
        )
        .map_err(|error| GpuPreviewError::InvalidInput {
            reason: error.to_string(),
        })?;
        let (output_width, output_height) = output_geometry.output_dimensions();
        let (output_width, output_height) = self
            .capabilities
            .validate_dimensions(output_width, output_height)?;
        let workgroups_x = output_width.div_ceil(WORKGROUP_EDGE);
        let workgroups_y = output_height.div_ceil(WORKGROUP_EDGE);
        if workgroups_x > self.capabilities.max_compute_workgroups_per_dimension
            || workgroups_y > self.capabilities.max_compute_workgroups_per_dimension
        {
            return Err(GpuPreviewError::InvalidDimensions {
                width: output_width as usize,
                height: output_height as usize,
                reason: format!(
                    "requires {workgroups_x}x{workgroups_y} workgroups, but the shared device limit is {}",
                    self.capabilities.max_compute_workgroups_per_dimension
                ),
            });
        }
        let source_dimensions = (source.width, source.height);
        let output_dimensions = (output_width, output_height);
        let (mut frame, textures_reused) = match reusable {
            Some(frame) if frame.can_reuse(source_dimensions, output_dimensions) => (frame, true),
            _ => (
                self.create_frame(source_dimensions, output_dimensions)?,
                false,
            ),
        };
        frame.textures_reused = textures_reused;

        let parameters = build_parameters(
            source_dimensions,
            orientation,
            output_geometry,
            recipe,
            output_policy,
            white_balance_gains,
            camera_to_linear_rec2020,
            profile_look.as_ref(),
        );
        self.queue
            .write_buffer(&self.parameters, 0, bytemuck::cast_slice(&parameters));
        let planes = self.upload_recipe_tables(recipe, profile_look.as_ref(), source_dimensions)?;
        let coverage = self
            .fit_coverage
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .update(
                &self.device,
                &self.queue,
                &planes,
                source_dimensions,
                crate::spatial::resources::DEFAULT_BUDGET,
            )?;
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rohditor GPU preview bind group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&source.view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        frame
                            .working_view
                            .as_ref()
                            .expect("reduced preview frame has a linear working texture"),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&frame.display_view),
                },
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
                    resource: wgpu::BindingResource::TextureView(
                        coverage.as_ref().unwrap_or(&self.empty_coverage),
                    ),
                },
            ],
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
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(workgroups_x, workgroups_y, 1);
        }
        self.queue.submit([encoder.finish()]);
        frame.submission_time = submitted.elapsed();
        let completion = Arc::new(AtomicU64::new(0));
        let completion_writer = Arc::clone(&completion);
        self.queue.on_submitted_work_done(move || {
            let elapsed_nanos = submitted.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
            completion_writer.store(elapsed_nanos.max(1), Ordering::Release);
        });
        frame.queue_completion_nanos = completion;
        Ok(frame)
    }

    /// Explicitly copy a display texture back for tests, diagnostics, or a
    /// one-shot picker sample. Normal UI display must use
    /// [`GpuPreviewFrame::display_view`] directly instead.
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

    /// Submit a display-texture readback without waiting for completion.
    fn begin_display_readback(
        &self,
        frame: &GpuPreviewFrame,
    ) -> Result<GpuDisplayReadbackPending, GpuPreviewError> {
        let (width, height) = frame.output_dimensions;
        let unpadded_bytes_per_row = usize::try_from(width)
            .ok()
            .and_then(|width| width.checked_mul(4))
            .ok_or_else(|| GpuPreviewError::Readback {
                reason: "RGBA8 row byte count overflowed".to_owned(),
            })?;
        let alignment = usize::try_from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT).map_err(|_| {
            GpuPreviewError::Readback {
                reason: "GPU row alignment does not fit in memory".to_owned(),
            }
        })?;
        let padded_bytes_per_row = unpadded_bytes_per_row
            .checked_add(alignment - 1)
            .map(|value| value / alignment * alignment)
            .ok_or_else(|| GpuPreviewError::Readback {
                reason: "padded row byte count overflowed".to_owned(),
            })?;
        let buffer_size = u64::try_from(padded_bytes_per_row)
            .ok()
            .and_then(|row| row.checked_mul(u64::from(height)))
            .ok_or_else(|| GpuPreviewError::Readback {
                reason: "readback buffer size overflowed".to_owned(),
            })?;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rohditor GPU preview asynchronous readback"),
            size: buffer_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rohditor GPU preview readback commands"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &frame.display_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(u32::try_from(padded_bytes_per_row).map_err(|_| {
                        GpuPreviewError::Readback {
                            reason: "padded row byte count does not fit wgpu".to_owned(),
                        }
                    })?),
                    rows_per_image: Some(height),
                },
            },
            extent((width, height)),
        );
        self.queue.submit([encoder.finish()]);
        let (ready_sender, ready_receiver) = mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                drop(ready_sender.send(result));
            });
        Ok(GpuDisplayReadbackPending {
            buffer,
            width,
            height,
            unpadded_bytes_per_row,
            padded_bytes_per_row,
            ready: ready_receiver,
        })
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
            crate::spatial::resources::DEFAULT_BUDGET,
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
            crate::spatial::resources::DEFAULT_BUDGET,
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

fn extent((width, height): (u32, u32)) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

fn highlight_adjustments_match(
    retained: HighlightAdjustments,
    requested: HighlightAdjustments,
) -> bool {
    if retained.method != requested.method {
        return false;
    }
    match requested.method {
        rohditor_edit::HighlightMethod::Off => true,
        rohditor_edit::HighlightMethod::Clip => {
            retained.clip.threshold.to_bits() == requested.clip.threshold.to_bits()
        }
        rohditor_edit::HighlightMethod::Opposed => {
            retained.opposed.detection_threshold.to_bits()
                == requested.opposed.detection_threshold.to_bits()
        }
    }
}

pub(crate) fn optics_provenance_matches(
    provenance: Option<&OpticsProvenance>,
    adjustments: &rohditor_edit::OpticsAdjustments,
) -> bool {
    let Some(provenance) = provenance else {
        return matches!(adjustments.profile, LensProfileSelection::Off);
    };
    if matches!(adjustments.profile, LensProfileSelection::Off) {
        return false;
    }
    let requested = CorrectionComponents {
        distortion: adjustments.distortion,
        vignetting: adjustments.vignetting,
        chromatic_aberration: adjustments.chromatic_aberration,
    };
    if provenance.requested != requested {
        return false;
    }
    match &adjustments.profile {
        LensProfileSelection::Automatic => true,
        LensProfileSelection::Lensfun { profile_id } => provenance.profile.id == *profile_id,
        LensProfileSelection::Off => false,
    }
}

fn upload_dimensions(
    source_width: usize,
    source_height: usize,
) -> Result<(u32, u32), GpuPreviewError> {
    let width = u32::try_from(source_width).map_err(|_| GpuPreviewError::InvalidDimensions {
        width: source_width,
        height: source_height,
        reason: "width does not fit into the RGBA32Float upload extent".to_owned(),
    })?;
    let height = u32::try_from(source_height).map_err(|_| GpuPreviewError::InvalidDimensions {
        width: source_width,
        height: source_height,
        reason: "height does not fit into the RGBA32Float upload extent".to_owned(),
    })?;
    if width == 0 || height == 0 {
        return Err(GpuPreviewError::InvalidDimensions {
            width: source_width,
            height: source_height,
            reason: "GPU upload textures must have non-zero dimensions".to_owned(),
        });
    }
    Ok((width, height))
}

fn pack_rgba32f(
    data: &[f32],
    width: usize,
    height: usize,
    row_stride: usize,
    cancellation: &CancellationToken,
) -> Result<Vec<f32>, GpuPreviewError> {
    let width_samples = width
        .checked_mul(3)
        .ok_or_else(|| GpuPreviewError::InvalidDimensions {
            width,
            height,
            reason: "RGB source row size overflowed".to_owned(),
        })?;
    let texels = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| GpuPreviewError::InvalidDimensions {
            width,
            height,
            reason: "RGBA32Float upload allocation overflowed".to_owned(),
        })?;
    texels
        .checked_mul(size_of::<f32>())
        .filter(|bytes| *bytes <= isize::MAX as usize)
        .ok_or_else(|| GpuPreviewError::InvalidDimensions {
            width,
            height,
            reason: "RGBA32Float upload byte size overflowed".to_owned(),
        })?;
    let mut packed = Vec::with_capacity(texels);
    for row in data.chunks(row_stride).take(height) {
        if cancellation.is_cancelled() {
            return Err(GpuPreviewError::Cancelled);
        }
        if row.len() < width_samples {
            return Err(GpuPreviewError::InvalidInput {
                reason: "linear base row stride is shorter than its active RGB samples".to_owned(),
            });
        }
        for pixel in row[..width_samples].as_chunks::<3>().0 {
            let mut encoded = [0.0_f32; 4];
            for (channel, value) in pixel.iter().copied().enumerate() {
                if !value.is_finite() {
                    return Err(GpuPreviewError::InvalidInput {
                        reason: "linear base contains non-finite camera-native samples".to_owned(),
                    });
                }
                // Half-float rounding can erase near-neutral hue before HSL.
                encoded[channel] = value;
            }
            encoded[3] = 1.0;
            packed.extend(encoded);
        }
    }
    if packed.len() != texels {
        return Err(GpuPreviewError::InvalidInput {
            reason: "linear base does not contain the declared number of rows".to_owned(),
        });
    }
    Ok(packed)
}

#[allow(clippy::too_many_arguments)]
fn build_parameters(
    source_dimensions: (u32, u32),
    orientation: Orientation,
    output_geometry: OutputGeometry,
    recipe: &EditRecipe,
    output_policy: OutputPolicy,
    white_balance_gains: WhiteBalanceGains,
    camera_to_linear_rec2020: Matrix3,
    profile_look: Option<&ProfileLook>,
) -> [u32; PARAMETER_WORDS] {
    let rec2020_to_srgb = LINEAR_REC2020_TO_XYZ_D65.then(XYZ_D65_TO_LINEAR_SRGB);
    let mut words = [0_u32; PARAMETER_WORDS];
    words[0] = recipe.light.exposure_ev.exp2().to_bits();
    words[1] = rendering_profile_code(recipe.rendering.profile);
    words[2] = recipe.color.saturation.to_bits();
    words[3] = recipe.color.vibrance.to_bits();
    words[4] = recipe.light.highlights.to_bits();
    words[5] = recipe.light.shadows.to_bits();
    words[6] = recipe.light.whites.to_bits();
    words[7] = recipe.light.blacks.to_bits();
    // The curves themselves are LUTs in adjustment_tables.
    words[8] = u32::from(!recipe.light.tone_curve.is_identity());
    // One bit for each channel with a curve; words 10 and 11 are unused.
    words[9] = CurveChannel::ALL
        .iter()
        .filter(|&&channel| !recipe.light.channel_curves.curve(channel).is_identity())
        .fold(0, |bits, channel| bits | (1 << channel.index()));
    words[12] = orientation_code(orientation);
    words[13] = source_dimensions.0;
    words[14] = source_dimensions.1;
    let output_dimensions = output_geometry.output_dimensions();
    words[15] =
        u32::try_from(output_dimensions.0).expect("GPU output width was validated as a u32");
    words[16] =
        u32::try_from(output_dimensions.1).expect("GPU output height was validated as a u32");
    let crop = output_geometry.crop();
    // Word 17 aligns crop_origin: vec2<u32> to eight bytes. Words 22 and 23
    // complete the next sixteen-byte uniform slot before white_balance.
    words[18] = u32::try_from(crop.left).expect("GPU crop origin was dimension-validated");
    words[19] = u32::try_from(crop.top).expect("GPU crop origin was dimension-validated");
    words[20] = output_policy_code(output_policy);
    words[21] = u32::from(output_policy.algorithm_version().unwrap_or(0));
    words[22] = CHROMA_COMPRESS_SEARCH_ITERATIONS;
    words[23] = CHROMA_COMPRESS_EPSILON.to_bits();
    words[24] = white_balance_gains.red.to_bits();
    words[25] = white_balance_gains.green.to_bits();
    words[26] = white_balance_gains.blue.to_bits();
    write_matrix_rows(&mut words[28..40], camera_to_linear_rec2020);
    write_matrix_rows(&mut words[40..52], rec2020_to_srgb);
    for (index, channel) in recipe.color.hsl.channels.iter().enumerate() {
        let offset = 52 + index * 4;
        words[offset..offset + 4].copy_from_slice(
            &[
                channel.hue,
                channel.saturation,
                channel.luminance,
                rohditor_core::HSL_CHANNEL_CENTERS[index],
            ]
            .map(f32::to_bits),
        );
    }
    let grading = &recipe.color.grading;
    for (index, channels) in [grading.shadows, grading.midtones, grading.highlights]
        .into_iter()
        .enumerate()
    {
        let offset = 84 + index * 4;
        words[offset..offset + 3].copy_from_slice(&channels.map(f32::to_bits));
    }
    words[96] =
        if recipe.color.hsl.channels.iter().any(|channel| {
            channel.hue != 0.0 || channel.saturation != 0.0 || channel.luminance != 0.0
        }) {
            1.0_f32
        } else {
            0.0_f32
        }
        .to_bits();
    words[97] = if grading.shadows != [0.0; 3]
        || grading.midtones != [0.0; 3]
        || grading.highlights != [0.0; 3]
    {
        1.0_f32
    } else {
        0.0_f32
    }
    .to_bits();
    words[98] = rohditor_core::HSL_HUE_SHIFT_PER_FULL_VALUE.to_bits();
    words[99] = f32::EPSILON.to_bits();
    if let Some(chroma) = recipe.rendering.matched_look().and_then(|look| look.chroma) {
        for (index, gain) in chroma.gains.iter().enumerate() {
            words[100 + index] = gain.to_bits();
        }
        words[111] = 1.0_f32.to_bits();
    }
    if let Some(look) = profile_look {
        for (slot, table) in [(112, &look.hue_sat_map), (116, &look.look_table)] {
            if let Some(table) = table {
                words[slot] = table.hue_divisions;
                words[slot + 1] = table.sat_divisions;
                words[slot + 2] = table.val_divisions;
                words[slot + 3] = u32::from(table.srgb_encoded);
            }
        }
        write_matrix_rows(
            &mut words[120..132],
            Matrix3::new(look.to_prophoto.values()),
        );
        write_matrix_rows(
            &mut words[132..144],
            Matrix3::new(look.from_prophoto.values()),
        );
    }
    let masks = tables::parameter_words(recipe);
    words[tables::PARAMETER_WORD..tables::PARAMETER_WORD + masks.len()].copy_from_slice(&masks);
    words
}

fn output_policy_code(output_policy: OutputPolicy) -> u32 {
    match output_policy {
        OutputPolicy::ClipToSrgb => 0,
        OutputPolicy::ChromaCompressToSrgb => 1,
    }
}

fn rendering_profile_code(profile: RenderingProfileSelection) -> u32 {
    match profile {
        RenderingProfileSelection::RohditorNeutral => 0,
        RenderingProfileSelection::RohditorStandard { .. }
        | RenderingProfileSelection::RohditorMatched { .. } => 1,
    }
}

fn write_matrix_rows(destination: &mut [u32], matrix: Matrix3) {
    for (row_index, row) in matrix.values().into_iter().enumerate() {
        let offset = row_index * 4;
        destination[offset] = row[0].to_bits();
        destination[offset + 1] = row[1].to_bits();
        destination[offset + 2] = row[2].to_bits();
        destination[offset + 3] = 0;
    }
}

fn orientation_code(orientation: Orientation) -> u32 {
    match orientation {
        Orientation::Normal | Orientation::Unknown => 0,
        Orientation::HorizontalFlip => 1,
        Orientation::Rotate180 => 2,
        Orientation::VerticalFlip => 3,
        Orientation::Transpose => 4,
        Orientation::Rotate90 => 5,
        Orientation::Transverse => 6,
        Orientation::Rotate270 => 7,
    }
}

#[cfg(test)]
#[path = "color_tests.rs"]
mod color_tests;
#[cfg(test)]
#[path = "mask_tests.rs"]
mod mask_tests;

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

    use rohditor_core::{CpuPipeline, DatabaseProvenance, LensProfileSummary, PreviewOptions};
    use rohditor_edit::{CameraProfileSelection, HighlightMethod, NormalizedCropRect, ToneCurve};
    use rohditor_raw::{
        CameraColorMatrix, CaptureMetadata, CfaPattern, LevelPattern, PhotometricInterpretation,
        RawDecoder, RawFileInfo, RawFrame, RawlerDecoder,
    };

    use super::*;

    #[test]
    fn shader_parameters_match_the_cpu_orientation_and_transform_contract() {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 1.0;
        recipe.light.contrast = -0.5;
        recipe.light.highlights = 0.2;
        recipe.light.shadows = -0.3;
        recipe.light.whites = 0.1;
        recipe.light.blacks = -0.1;
        recipe.light.tone_curve = ToneCurve::through(&[[0.2, 0.25], [0.8, 0.77]]);
        recipe.light.channel_curves.red = ToneCurve::through(&[[0.4, 0.5]]);
        recipe.light.channel_curves.blue = ToneCurve::through(&[[0.6, 0.5]]);
        recipe.color.saturation = 1.25;
        recipe.color.vibrance = 0.4;
        recipe.geometry.orientation_override = Some(Orientation::Rotate90);
        let geometry =
            OutputGeometry::new(7, 5, Orientation::Rotate90, None).expect("full-frame geometry");
        let parameters = build_parameters(
            (7, 5),
            Orientation::Rotate90,
            geometry,
            &recipe,
            OutputPolicy::ChromaCompressToSrgb,
            WhiteBalanceGains {
                red: 1.0,
                green: 1.0,
                blue: 1.0,
            },
            Matrix3::identity(),
            None,
        );
        assert_eq!(parameters[8], 1, "luminance curve is active");
        assert_eq!(parameters[9], 0b101, "red and blue curves are active");
        assert_eq!(parameters[12], 5);
        assert_eq!(parameters[13..17], [7, 5, 5, 7]);
        assert_eq!(parameters[20], 1);
        assert_eq!(
            parameters[21],
            u32::from(rohditor_color::CHROMA_COMPRESS_ALGORITHM_VERSION)
        );
        assert_eq!(parameters[22], CHROMA_COMPRESS_SEARCH_ITERATIONS);
        assert_eq!(f32::from_bits(parameters[23]), CHROMA_COMPRESS_EPSILON);
        assert_eq!(parameters.len(), PARAMETER_WORDS);
        assert_eq!(parameters[18..20], [0, 0]);
        assert_eq!(f32::from_bits(parameters[24]), 1.0);
        assert_eq!(f32::from_bits(parameters[25]), 1.0);
        assert_eq!(f32::from_bits(parameters[26]), 1.0);
        assert_eq!(parameters[27], 0);
        assert_eq!(
            parameters[28..32],
            [1.0_f32.to_bits(), 0.0_f32.to_bits(), 0.0_f32.to_bits(), 0]
        );
        assert_eq!(f32::from_bits(parameters[0]), 2.0);
        assert_eq!(parameters[1], 1);
        assert_eq!(f32::from_bits(parameters[2]), 1.25);
        assert_eq!(f32::from_bits(parameters[3]), 0.4);
        assert_eq!(f32::from_bits(parameters[4]), 0.2);
        assert_eq!(f32::from_bits(parameters[7]), -0.1);
        assert_eq!(parameters[8], 1, "the tone curve is active");

        recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
        let neutral_geometry =
            OutputGeometry::new(7, 5, Orientation::Rotate90, None).expect("full-frame geometry");
        let neutral_parameters = build_parameters(
            (7, 5),
            Orientation::Rotate90,
            neutral_geometry,
            &recipe,
            OutputPolicy::ClipToSrgb,
            WhiteBalanceGains {
                red: 1.0,
                green: 1.0,
                blue: 1.0,
            },
            Matrix3::identity(),
            None,
        );
        assert_eq!(neutral_parameters[1], 0);
        assert_eq!(neutral_parameters[20], 0);
        assert_eq!(neutral_parameters[21], 0);
    }

    #[test]
    fn packs_rgb_rows_without_copying_padding() {
        let data = vec![
            0.0, 0.5, 1.0, 0.25, 0.75, 0.125, 99.0, 99.0, 99.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 99.0,
            99.0, 99.0,
        ];
        let packed =
            pack_rgba32f(&data, 2, 2, 9, &CancellationToken::new()).expect("valid padded rows");
        assert_eq!(packed.len(), 16);
        assert_eq!(packed[0], 0.0);
        assert_eq!(packed[4], 0.25);
        assert_eq!(packed[8], 0.1);
        assert_eq!(packed[15], 1.0);
    }

    #[test]
    fn source_upload_rejects_non_finite_values_and_preserves_near_neutral_hue() {
        let non_finite = [f32::NAN, 0.5, 0.5];
        assert!(pack_rgba32f(&non_finite, 1, 1, 3, &CancellationToken::new()).is_err());
        let near_neutral = [0.5001, 0.5, 0.5];
        let packed = pack_rgba32f(&near_neutral, 1, 1, 3, &CancellationToken::new())
            .expect("finite source should pack without quantization");
        assert_eq!(&packed[..3], &near_neutral);
        assert_ne!(packed[0], packed[1]);
    }

    #[test]
    fn gpu_capability_predicate_supports_hsl_and_grading() {
        let mut recipe = EditRecipe::default();
        assert!(GpuPreviewProcessor::supports_recipe(&recipe));

        recipe.color.hsl.channels[0].hue = 0.1;
        assert!(GpuPreviewProcessor::supports_recipe(&recipe));

        recipe = EditRecipe::default();
        recipe.color.grading.highlights[2] = 0.1;
        assert!(GpuPreviewProcessor::supports_recipe(&recipe));
    }

    #[test]
    fn gpu_capability_predicate_refuses_presence() {
        let mut recipe = EditRecipe::default();
        recipe.presence.texture = 0.1;
        assert!(!GpuPreviewProcessor::supports_recipe(&recipe));
        recipe.presence.texture = 0.0;
        assert!(GpuPreviewProcessor::supports_recipe(&recipe));
    }

    #[test]
    fn clipped_reconstruction_upload_rejects_dynamic_white_balance() {
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights.method = HighlightMethod::Clip;
        let frame = synthetic_frame(Orientation::Normal);
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(&frame, &recipe, PreviewOptions::default())
            .expect("synthetic clipped reconstruction should develop");

        let upload = GpuPreviewUpload::from_reconstructed_preview(
            &reconstructed,
            recipe.color.white_balance,
        )
        .expect("clipped camera-native source should pack");
        assert!(!upload.supports_dynamic_white_balance());
        assert_eq!(upload.white_balance(), recipe.color.white_balance);
        assert_eq!(upload.highlight_adjustments(), recipe.raw.highlights);

        let mut changed = recipe;
        changed.color.white_balance = WhiteBalance::ManualMultipliers {
            red: 1.2,
            green: 1.0,
            blue: 0.8,
        };
        assert!(matches!(
            GpuPreviewUpload::from_reconstructed_preview(
                &reconstructed,
                changed.color.white_balance
            ),
            Err(GpuPreviewError::BaseMismatch { .. })
        ));
    }

    #[test]
    fn opposed_reconstruction_upload_keeps_dynamic_white_balance() {
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights.method = HighlightMethod::Opposed;
        let frame = synthetic_frame(Orientation::Normal);
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(&frame, &recipe, PreviewOptions::default())
            .expect("synthetic Opposed reconstruction should develop");

        let upload = GpuPreviewUpload::from_reconstructed_preview(
            &reconstructed,
            recipe.color.white_balance,
        )
        .expect("Opposed camera-native source should pack");
        assert!(upload.supports_dynamic_white_balance());

        let changed = WhiteBalance::ManualMultipliers {
            red: 1.2,
            green: 1.0,
            blue: 0.8,
        };
        let changed_upload = GpuPreviewUpload::from_reconstructed_preview(&reconstructed, changed)
            .expect("dynamic white balance should remain supported");
        assert_eq!(
            changed_upload.highlight_adjustments(),
            recipe.raw.highlights
        );
    }

    #[test]
    #[ignore = "requires a locally available Vulkan-capable GPU; run cargo test -p rohditor-gpu -- --ignored"]
    fn gpu_capture_sharpened_source_matches_cpu_and_rejects_stale_settings() {
        let _gpu_test_guard = gpu_test_guard();
        let Some(processor) = gpu_test_processor_with_hardware_requirement(false) else {
            return;
        };
        let frame = synthetic_frame(Orientation::Normal);
        let mut recipe = EditRecipe::default();
        recipe.capture_sharpening.enabled = true;
        let options = PreviewOptions {
            max_long_edge: 8,
            ..PreviewOptions::default()
        };
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(&frame, &recipe, options)
            .expect("capture sharpening fixture should succeed");
        let source = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview_for_recipe(
                    &reconstructed,
                    &recipe,
                    &CancellationToken::new(),
                )
                .expect("capture sharpening fixture should succeed"),
            )
            .expect("capture sharpening fixture should succeed");
        let gpu = processor
            .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
            .expect("capture sharpening fixture should succeed");
        assert_gpu_reconstructed_frame_matches_cpu(&processor, &frame, options, &recipe, &gpu);
        recipe.capture_sharpening.radius = 0.8;
        assert!(!source.matches_recipe(&recipe));
        assert!(!source.supports_white_balance_draft(&recipe));
        assert!(
            processor
                .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
                .is_err()
        );
        assert!(
            GpuPreviewUpload::from_reconstructed_preview_for_recipe(
                &reconstructed,
                &recipe,
                &CancellationToken::new()
            )
            .is_err()
        );
    }

    #[test]
    #[ignore = "requires a locally available Vulkan-capable GPU"]
    fn gpu_preview_matches_cpu_reference_for_every_exif_orientation() {
        let _gpu_test_guard = gpu_test_guard();
        let Some(processor) = gpu_test_processor() else {
            return;
        };
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 0.8;
        recipe.light.contrast = -0.35;
        recipe.color.saturation = 1.4;
        for orientation in all_test_orientations() {
            let frame = synthetic_frame(orientation);
            let options = PreviewOptions {
                max_long_edge: 8,
                ..PreviewOptions::default()
            };
            let reconstructed = CpuPipeline::default()
                .prepare_preview_reconstruction(&frame, &recipe, options)
                .expect("synthetic reconstruction should develop");
            let source = processor
                .upload_prepared(
                    GpuPreviewUpload::from_reconstructed_preview(
                        &reconstructed,
                        recipe.color.white_balance,
                    )
                    .expect("camera-native source upload should work"),
                )
                .expect("camera-native source should upload");
            let gpu = processor
                .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
                .expect("GPU preview should render");
            assert_gpu_reconstructed_frame_matches_cpu(&processor, &frame, options, &recipe, &gpu);
        }
    }

    #[test]
    #[ignore = "requires a locally available Vulkan-capable GPU; run cargo test -p rohditor-gpu -- --ignored"]
    fn gpu_chroma_compression_matches_cpu_reference() {
        let _gpu_test_guard = gpu_test_guard();
        let Some(processor) = gpu_test_processor() else {
            return;
        };
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 2.0;
        recipe.color.saturation = 2.0;
        let frame = synthetic_frame(Orientation::Normal);
        let mut options = PreviewOptions {
            max_long_edge: 8,
            ..PreviewOptions::default()
        };
        options.render.output_policy = OutputPolicy::ChromaCompressToSrgb;
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(&frame, &recipe, options)
            .expect("synthetic reconstruction should develop");
        let source = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview(
                    &reconstructed,
                    recipe.color.white_balance,
                )
                .expect("camera-native source upload should work"),
            )
            .expect("camera-native source should upload");
        let gpu = processor
            .render(&source, &recipe, OutputPolicy::ChromaCompressToSrgb, None)
            .expect("GPU chroma-compressed preview should render");
        assert_gpu_reconstructed_frame_matches_cpu(&processor, &frame, options, &recipe, &gpu);
    }

    /// A matrix profile for the synthetic fixture camera carrying a hue/sat map
    /// and a look table with deliberately uneven, asymmetric deltas.
    fn profile_with_tables(
        hue_sat_encoding: bool,
        look_value_divisions: u32,
    ) -> rohditor_camera_profile::MatrixCameraProfile {
        use rohditor_camera_profile::{
            CalibrationIlluminant, MatrixCalibration, MatrixCameraProfile, ProfileTable,
        };
        let table = |hue: u32, sat: u32, val: u32, srgb_encoded: bool, seed: f32| ProfileTable {
            hue_divisions: hue,
            sat_divisions: sat,
            val_divisions: val,
            srgb_encoded,
            deltas: (0..hue * sat * val)
                .map(|index| {
                    let phase = index as f32 * 0.7 + seed;
                    [
                        18.0 * phase.sin(),
                        1.0 + 0.35 * (phase * 1.3).cos(),
                        1.0 + 0.2 * (phase * 0.9).sin(),
                    ]
                })
                .collect(),
        };
        MatrixCameraProfile {
            format_version: 1,
            source_sha256: "b".repeat(64),
            name: "GPU table fixture".to_owned(),
            camera_model: "GPU fixture".to_owned(),
            copyright: None,
            calibrations: vec![MatrixCalibration {
                illuminant: CalibrationIlluminant::D65,
                xyz_to_camera: [
                    [3.2406, -1.5372, -0.4986],
                    [-0.9689, 1.8758, 0.0415],
                    [0.0557, -0.2040, 1.0570],
                ],
                forward_camera_to_xyz_d50: None,
                hue_sat_map: Some(table(12, 4, 1, hue_sat_encoding, 0.3)),
            }],
            look_table: Some(table(6, 3, look_value_divisions, false, 1.1)),
            tone_curve: None,
        }
    }

    #[test]
    #[ignore = "requires a locally available Vulkan-capable GPU; run cargo test -p rohditor-gpu -- --ignored"]
    fn gpu_profile_tables_match_cpu_reference_and_do_not_leak_between_renders() {
        let _gpu_test_guard = gpu_test_guard();
        let Some(processor) = gpu_test_processor() else {
            return;
        };
        let frame = synthetic_frame(Orientation::Normal);
        let options = PreviewOptions {
            max_long_edge: 16,
            ..PreviewOptions::default()
        };
        let plain = standard_dynamic_recipe();
        let mut recipes = Vec::new();
        for (hue_sat_encoding, look_value_divisions) in [(false, 1), (true, 3)] {
            let mut recipe = plain.clone();
            recipe.color.camera_profile = CameraProfileSelection::Matrix(profile_with_tables(
                hue_sat_encoding,
                look_value_divisions,
            ));
            recipes.push(recipe);
        }
        // The plain recipe is rendered last: stale table data from the earlier
        // renders must not affect a profile without tables.
        recipes.push(plain);
        for recipe in &recipes {
            let reconstructed = CpuPipeline::default()
                .prepare_preview_reconstruction(&frame, recipe, options)
                .expect("synthetic reconstruction should develop");
            let source = processor
                .upload_prepared(
                    GpuPreviewUpload::from_reconstructed_preview(
                        &reconstructed,
                        recipe.color.white_balance,
                    )
                    .expect("camera-native source upload should work"),
                )
                .expect("camera-native source should upload");
            let gpu = processor
                .render(&source, recipe, OutputPolicy::ClipToSrgb, None)
                .expect("GPU preview with profile tables should render");
            let stats =
                gpu_reconstructed_frame_parity_stats(&processor, &frame, options, recipe, &gpu);
            assert!(
                stats.max_abs <= 2,
                "max CPU/GPU difference was {} sRGB codes (CPU {}, GPU {})",
                stats.max_abs,
                stats.max_cpu,
                stats.max_gpu
            );
        }
    }

    #[test]
    fn shader_table_offset_matches_the_rust_buffer_layout() {
        assert!(include_str!("../preview.wgsl").contains(&format!(
            "PROFILE_LOOK_TABLE_OFFSET: u32 = {PROFILE_LOOK_TABLE_OFFSET_FLOATS}u"
        )));
    }

    #[test]
    #[ignore = "requires a locally available Vulkan adapter; CPU rasterizers provide structural validation"]
    fn gpu_shader_and_uniform_contract_validate_on_available_vulkan_adapter() {
        let _gpu_test_guard = gpu_test_guard();
        let processor = gpu_test_processor_with_hardware_requirement(false)
            .expect("the requested structural Vulkan adapter should be accepted");
        assert_eq!(
            processor.parameters.size(),
            (PARAMETER_WORDS * size_of::<u32>()) as u64
        );
    }

    #[test]
    #[ignore = "requires a locally available Vulkan-capable GPU; run cargo test -p rohditor-gpu -- --ignored"]
    fn gpu_crop_matches_cpu_for_all_orientations_and_reuses_compatible_output_textures() {
        let _gpu_test_guard = gpu_test_guard();
        let Some(processor) = gpu_test_processor() else {
            return;
        };
        let options = PreviewOptions {
            max_long_edge: 8,
            ..PreviewOptions::default()
        };
        let base_recipe = EditRecipe::default();
        for orientation in all_test_orientations() {
            let frame = synthetic_frame(orientation);
            let reconstructed = CpuPipeline::default()
                .prepare_preview_reconstruction(&frame, &base_recipe, options)
                .expect("synthetic reconstruction should develop");
            let source = processor
                .upload_prepared(
                    GpuPreviewUpload::from_reconstructed_preview_for_recipe(
                        &reconstructed,
                        &base_recipe,
                        &CancellationToken::new(),
                    )
                    .expect("camera-native source upload should work"),
                )
                .expect("camera-native source should upload");
            let mut recipe = EditRecipe::default();
            recipe.geometry.crop = Some(NormalizedCropRect {
                left: 0.125,
                top: 0.125,
                right: 0.625,
                bottom: 0.625,
            });
            let first = processor
                .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
                .expect("cropped GPU preview should render");
            assert_gpu_reconstructed_frame_matches_cpu(
                &processor, &frame, options, &recipe, &first,
            );

            recipe.geometry.crop = Some(NormalizedCropRect {
                left: 0.25,
                top: 0.25,
                right: 0.75,
                bottom: 0.75,
            });
            let second = processor
                .render(&source, &recipe, OutputPolicy::ClipToSrgb, Some(first))
                .expect("shifted crop should render from the resident source");
            assert!(second.textures_reused());
            assert_gpu_reconstructed_frame_matches_cpu(
                &processor, &frame, options, &recipe, &second,
            );
        }
    }

    #[test]
    #[ignore = "requires a locally available Vulkan-capable GPU; run cargo test -p rohditor-gpu -- --ignored"]
    fn gpu_preview_control_matrix_reports_cpu_parity() {
        let _gpu_test_guard = gpu_test_guard();
        let Some(processor) = gpu_test_processor() else {
            return;
        };
        let controls = gpu_control_matrix();
        let options = PreviewOptions {
            max_long_edge: 16,
            ..PreviewOptions::default()
        };
        let base_recipe = standard_dynamic_recipe();
        let mut aggregate = vec![GpuParityStats::default(); controls.len()];
        let mut queue_samples = Vec::with_capacity(controls.len() * 8);
        let mut submission_samples = Vec::with_capacity(controls.len() * 8);

        for orientation in all_test_orientations() {
            let frame = synthetic_frame(orientation);
            let reconstructed = CpuPipeline::default()
                .prepare_preview_reconstruction(&frame, &base_recipe, options)
                .expect("synthetic reconstruction should develop");
            let source = processor
                .upload_prepared(
                    GpuPreviewUpload::from_reconstructed_preview(
                        &reconstructed,
                        WhiteBalance::AsShot,
                    )
                    .expect("camera-native source upload should work"),
                )
                .expect("camera-native source should upload");
            let mut reusable = None;

            for (control_index, (label, recipe)) in controls.iter().enumerate() {
                let gpu = processor
                    .render(&source, recipe, OutputPolicy::ClipToSrgb, reusable.take())
                    .unwrap_or_else(|error| panic!("{label} should render: {error}"));
                processor
                    .wait_for_queue()
                    .expect("GPU control matrix dispatch should complete");
                let stats =
                    gpu_reconstructed_frame_parity_stats(&processor, &frame, options, recipe, &gpu);
                assert!(
                    stats.max_abs <= 2,
                    "{label} orientation {orientation:?}: max CPU/GPU difference was {} sRGB codes at pixel {}, channel {} (CPU {}, GPU {}; mean {:.3})",
                    stats.max_abs,
                    stats.max_pixel,
                    stats.max_channel,
                    stats.max_cpu,
                    stats.max_gpu,
                    stats.mean_abs()
                );
                aggregate[control_index].merge(stats);
                queue_samples.push(
                    gpu.queue_completion_time()
                        .expect("queue callback should publish a completion time"),
                );
                submission_samples.push(gpu.submission_time());
                reusable = Some(gpu);
            }
        }

        queue_samples.sort_unstable();
        submission_samples.sort_unstable();
        let queue_median = queue_samples[queue_samples.len() / 2];
        let queue_max = queue_samples.last().copied().unwrap_or(Duration::ZERO);
        let submission_median = submission_samples[submission_samples.len() / 2];
        for ((label, _), stats) in controls.iter().zip(&aggregate) {
            eprintln!(
                "GPU control parity: {label}, samples={}, max_abs={}, mean_abs={:.3}, over_two={}",
                stats.samples,
                stats.max_abs,
                stats.mean_abs(),
                stats.over_two,
            );
        }
        eprintln!(
            "GPU control matrix: {} controls x 8 orientations, queue median={:.3} ms, max={:.3} ms, encode+submit median={:.3} ms",
            controls.len(),
            queue_median.as_secs_f64() * 1_000.0,
            queue_max.as_secs_f64() * 1_000.0,
            submission_median.as_secs_f64() * 1_000.0,
        );
    }

    #[test]
    #[ignore = "requires a locally available Vulkan-capable GPU; run cargo test -p rohditor-gpu -- --ignored"]
    fn camera_native_gpu_source_applies_white_balance_without_reupload() {
        let _gpu_test_guard = gpu_test_guard();
        let Some(processor) = gpu_test_processor() else {
            return;
        };
        let frame = synthetic_frame(Orientation::Normal);
        let options = PreviewOptions {
            max_long_edge: 8,
            ..PreviewOptions::default()
        };
        let initial_recipe = standard_dynamic_recipe();
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(&frame, &initial_recipe, options)
            .expect("synthetic reconstruction should develop");
        let source = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview(&reconstructed, WhiteBalance::AsShot)
                    .expect("camera-native source upload should work"),
            )
            .expect("camera-native source should upload");
        let first = processor
            .render(&source, &initial_recipe, OutputPolicy::ClipToSrgb, None)
            .expect("initial GPU preview should render");
        let mut adjusted_recipe = standard_dynamic_recipe();
        adjusted_recipe.color.white_balance = WhiteBalance::ManualMultipliers {
            red: 0.75,
            green: 1.0,
            blue: 1.35,
        };
        adjusted_recipe.light.exposure_ev = 0.4;
        let second = processor
            .render(
                &source,
                &adjusted_recipe,
                OutputPolicy::ClipToSrgb,
                Some(first),
            )
            .expect("white balance should be a resident GPU edit");
        assert!(second.textures_reused());
        assert_gpu_reconstructed_frame_matches_cpu(
            &processor,
            &frame,
            options,
            &adjusted_recipe,
            &second,
        );
    }

    #[test]
    #[ignore = "requires a locally available Vulkan-capable GPU; run cargo test -p rohditor-gpu -- --ignored"]
    fn clipped_gpu_source_renders_an_interactive_white_balance_draft() {
        let _gpu_test_guard = gpu_test_guard();
        let Some(processor) = gpu_test_processor() else {
            return;
        };
        let frame = synthetic_frame(Orientation::Normal);
        let options = PreviewOptions {
            max_long_edge: 8,
            ..PreviewOptions::default()
        };
        let initial_recipe = EditRecipe::default();
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(&frame, &initial_recipe, options)
            .expect("synthetic clipped reconstruction should develop");
        let source = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview_for_recipe(
                    &reconstructed,
                    &initial_recipe,
                    &CancellationToken::new(),
                )
                .expect("clipped camera-native source should pack"),
            )
            .expect("clipped camera-native source should upload");
        let first = processor
            .render(&source, &initial_recipe, OutputPolicy::ClipToSrgb, None)
            .expect("initial clipped preview should render");

        let mut adjusted = initial_recipe;
        adjusted.color.white_balance = WhiteBalance::TemperatureTint {
            temperature: 5_000.0,
            tint: 0.05,
        };
        assert!(!source.matches_recipe(&adjusted));
        assert!(source.supports_white_balance_draft(&adjusted));
        let draft = processor
            .render_white_balance_draft(&source, &adjusted, OutputPolicy::ClipToSrgb, Some(first))
            .expect("white balance draft should render on the resident source");
        assert!(draft.textures_reused());
    }

    #[test]
    #[ignore = "requires a locally available Vulkan-capable GPU; run cargo test -p rohditor-gpu -- --ignored"]
    fn resident_gpu_source_accepts_downstream_edits_without_a_reupload() {
        let _gpu_test_guard = gpu_test_guard();
        let Some(processor) = gpu_test_processor() else {
            return;
        };
        let frame = synthetic_frame(Orientation::Normal);
        let initial_recipe = EditRecipe::default();
        let base = CpuPipeline::default()
            .prepare_preview_base(
                &frame,
                &initial_recipe,
                PreviewOptions {
                    max_long_edge: 8,
                    ..PreviewOptions::default()
                },
            )
            .expect("synthetic base should develop");
        let source = processor
            .upload_base(&base)
            .expect("base upload should work");
        let first = processor
            .render(&source, &initial_recipe, OutputPolicy::ClipToSrgb, None)
            .expect("initial GPU preview should render");
        assert!(!first.textures_reused());
        let mut adjusted_recipe = EditRecipe::default();
        adjusted_recipe.light.exposure_ev = 1.1;
        adjusted_recipe.light.contrast = 0.3;
        adjusted_recipe.color.saturation = 0.8;
        let second = processor
            .render(
                &source,
                &adjusted_recipe,
                OutputPolicy::ClipToSrgb,
                Some(first),
            )
            .expect("resident source should render downstream edits");
        assert!(second.textures_reused());
        assert_gpu_frame_matches_cpu(&processor, &base, &adjusted_recipe, &second);
    }

    #[test]
    #[ignore = "requires the private Sony ARW corpus and a Vulkan-capable GPU"]
    fn private_arw_gpu_preview_matches_cpu_reference_within_two_srgb_codes() {
        let _gpu_test_guard = gpu_test_guard();
        let Some(processor) = gpu_test_processor() else {
            return;
        };
        let source = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/private/DSC00851.ARW");
        if !source.is_file() {
            eprintln!(
                "skipping private GPU parity test because {} is unavailable",
                source.display()
            );
            return;
        }
        let decoder = RawlerDecoder::default();
        let mut session = decoder.open(&source).expect("private ARW should open");
        let frame = session.decode().expect("private ARW should decode");
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 0.65;
        recipe.light.contrast = -0.2;
        recipe.color.saturation = 1.15;
        recipe.color.white_balance = WhiteBalance::ManualMultipliers {
            red: 0.85,
            green: 1.0,
            blue: 1.15,
        };
        let options = PreviewOptions::default();
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(&frame, &recipe, options)
            .expect("private preview reconstruction should develop");
        let source = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview(
                    &reconstructed,
                    recipe.color.white_balance,
                )
                .expect("private camera-native source should pack"),
            )
            .expect("private camera-native source should upload");
        let gpu = processor
            .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
            .expect("private GPU preview should render");
        let stats =
            gpu_reconstructed_frame_parity_stats(&processor, &frame, options, &recipe, &gpu);
        assert!(
            stats.max_abs <= 2,
            "private ARW maximum CPU/GPU difference was {} sRGB codes (mean {:.3})",
            stats.max_abs,
            stats.mean_abs()
        );
        eprintln!(
            "GPU private ARW parity: {}x{}, max_abs={}, mean_abs={:.3}, over_two={}",
            gpu.output_dimensions().0,
            gpu.output_dimensions().1,
            stats.max_abs,
            stats.mean_abs(),
            stats.over_two,
        );
    }

    #[test]
    #[ignore = "requires the private Sony ARW corpus, the RawTherapee reference DCPs, and a Vulkan-capable GPU"]
    fn private_arw_gpu_matches_cpu_with_a_real_adobe_dcp() {
        let _gpu_test_guard = gpu_test_guard();
        let Some(processor) = gpu_test_processor() else {
            return;
        };
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let source = root.join("private/DSC00851.ARW");
        let dcp = root.join(
            "generated/reference/tools/rawtherapee/squashfs-root/usr/bin/dcpprofiles/SONY ILCE-6400.dcp",
        );
        if !source.is_file() || !dcp.is_file() {
            eprintln!("skipping real-DCP GPU parity: corpus or reference DCP is unavailable");
            return;
        }
        let profile = rohditor_camera_profile::parse_dcp_file(&dcp).expect("real DCP should parse");
        let decoder = RawlerDecoder::default();
        let frame = decoder
            .open(&source)
            .expect("private ARW should open")
            .decode()
            .expect("private ARW should decode");
        let options = PreviewOptions::default();
        for (label, selection) in [
            ("automatic", CameraProfileSelection::Automatic),
            ("real DCP", CameraProfileSelection::Matrix(profile)),
        ] {
            let mut recipe = EditRecipe::default();
            recipe.color.camera_profile = selection;
            let reconstructed = CpuPipeline::default()
                .prepare_preview_reconstruction(&frame, &recipe, options)
                .expect("private preview reconstruction should develop");
            let upload = processor
                .upload_prepared(
                    GpuPreviewUpload::from_reconstructed_preview(
                        &reconstructed,
                        recipe.color.white_balance,
                    )
                    .expect("private camera-native source should pack"),
                )
                .expect("private camera-native source should upload");
            let gpu = processor
                .render(&upload, &recipe, OutputPolicy::ClipToSrgb, None)
                .expect("private GPU preview should render");
            let stats =
                gpu_reconstructed_frame_parity_stats(&processor, &frame, options, &recipe, &gpu);
            eprintln!(
                "{label}: max_abs={}, mean_abs={:.3}, over_two={}",
                stats.max_abs,
                stats.mean_abs(),
                stats.over_two
            );
            assert!(
                stats.max_abs <= 2,
                "{label}: GPU differs from the CPU reference"
            );
        }
    }

    #[test]
    #[ignore = "requires the private Sony ARW corpus and a Vulkan-capable GPU"]
    fn private_arw_gpu_control_matrix_reports_cpu_parity() {
        let _gpu_test_guard = gpu_test_guard();
        let Some(processor) = gpu_test_processor() else {
            return;
        };
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/private/DSC00851.ARW");
        if !path.is_file() {
            eprintln!(
                "skipping private GPU control matrix because {} is unavailable",
                path.display()
            );
            return;
        }
        let decoder = RawlerDecoder::default();
        let mut session = decoder.open(&path).expect("private ARW should open");
        let frame = session.decode().expect("private ARW should decode");
        let options = PreviewOptions::default();
        let base_recipe = standard_dynamic_recipe();
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(&frame, &base_recipe, options)
            .expect("private preview reconstruction should develop");
        let source = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview(&reconstructed, WhiteBalance::AsShot)
                    .expect("private camera-native source should pack"),
            )
            .expect("private camera-native source should upload");
        let controls = gpu_control_matrix();
        let mut aggregate = vec![GpuParityStats::default(); controls.len()];
        let mut queue_samples = Vec::with_capacity(controls.len());
        let mut submission_samples = Vec::with_capacity(controls.len());
        let mut reusable = None;

        for (control_index, (label, recipe)) in controls.iter().enumerate() {
            let gpu = processor
                .render(&source, recipe, OutputPolicy::ClipToSrgb, reusable.take())
                .unwrap_or_else(|error| panic!("{label} should render: {error}"));
            processor
                .wait_for_queue()
                .expect("private GPU control matrix dispatch should complete");
            let stats =
                gpu_reconstructed_frame_parity_stats(&processor, &frame, options, recipe, &gpu);
            assert!(
                stats.max_abs <= 2,
                "private {label}: max CPU/GPU difference was {} sRGB codes at pixel {}, channel {} (CPU {}, GPU {}; mean {:.3})",
                stats.max_abs,
                stats.max_pixel,
                stats.max_channel,
                stats.max_cpu,
                stats.max_gpu,
                stats.mean_abs()
            );
            aggregate[control_index].merge(stats);
            queue_samples.push(
                gpu.queue_completion_time()
                    .expect("queue callback should publish a completion time"),
            );
            submission_samples.push(gpu.submission_time());
            reusable = Some(gpu);
        }

        queue_samples.sort_unstable();
        submission_samples.sort_unstable();
        for ((label, _), stats) in controls.iter().zip(&aggregate) {
            eprintln!(
                "GPU private control parity: {label}, samples={}, max_abs={}, mean_abs={:.3}, over_two={}",
                stats.samples,
                stats.max_abs,
                stats.mean_abs(),
                stats.over_two,
            );
        }
        eprintln!(
            "GPU private control matrix: {}x{}, {} controls, queue median={:.3} ms, max={:.3} ms, encode+submit median={:.3} ms",
            reusable
                .as_ref()
                .map_or(0, |frame| frame.output_dimensions().0),
            reusable
                .as_ref()
                .map_or(0, |frame| frame.output_dimensions().1),
            controls.len(),
            queue_samples[queue_samples.len() / 2].as_secs_f64() * 1_000.0,
            queue_samples
                .last()
                .map_or(0.0, |sample| sample.as_secs_f64() * 1_000.0),
            submission_samples[submission_samples.len() / 2].as_secs_f64() * 1_000.0,
        );
    }

    #[test]
    #[ignore = "requires the private Sony ARW corpus and a Vulkan-capable GPU"]
    fn private_arw_cached_gpu_adjustment_performance_is_reported() {
        let _gpu_test_guard = gpu_test_guard();
        let Some(processor) = gpu_test_processor() else {
            return;
        };
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/private/DSC00851.ARW");
        if !path.is_file() {
            eprintln!(
                "skipping private GPU measurement because {} is unavailable",
                path.display()
            );
            return;
        }
        let decoder = RawlerDecoder::default();
        let mut session = decoder.open(&path).expect("private ARW should open");
        let frame = session.decode().expect("private ARW should decode");
        let options = PreviewOptions::default();
        let base_recipe = standard_dynamic_recipe();
        let reconstructed = CpuPipeline::default()
            .prepare_preview_reconstruction(&frame, &base_recipe, options)
            .expect("private preview reconstruction should develop");
        let source = processor
            .upload_prepared(
                GpuPreviewUpload::from_reconstructed_preview(&reconstructed, WhiteBalance::AsShot)
                    .expect("private camera-native source should pack"),
            )
            .expect("private camera-native source should upload");
        let mut gpu_frame = processor
            .render(&source, &base_recipe, OutputPolicy::ClipToSrgb, None)
            .expect("initial GPU preview should render");
        processor
            .wait_for_queue()
            .expect("initial GPU preview should complete");
        let mut samples = Vec::new();

        for index in 1..=40 {
            let mut recipe = standard_dynamic_recipe();
            recipe.color.white_balance = WhiteBalance::ManualMultipliers {
                red: 0.8 + index as f32 / 200.0,
                green: 1.0,
                blue: 1.2 - index as f32 / 200.0,
            };
            recipe.light.exposure_ev = index as f32 / 20.0 - 1.0;
            recipe.light.contrast = index as f32 / 80.0;
            recipe.color.saturation = 0.75 + index as f32 / 80.0;
            gpu_frame = processor
                .render(&source, &recipe, OutputPolicy::ClipToSrgb, Some(gpu_frame))
                .expect("cached GPU adjustment should render");
            processor
                .wait_for_queue()
                .expect("cached GPU adjustment should complete");
            assert!(gpu_frame.textures_reused());
            samples.push(
                gpu_frame
                    .queue_completion_time()
                    .expect("queue callback should publish a completion time"),
            );
        }

        samples.sort_unstable();
        let median = samples[samples.len() / 2];
        let worst = samples.last().copied().unwrap_or(Duration::ZERO);
        let resident_bytes = source
            .estimated_bytes()
            .saturating_add(gpu_frame.estimated_bytes());
        eprintln!(
            "GPU resident-source measurement: {}x{}, completion median={:.3} ms, max={:.3} ms, encode+submit={:.3} ms, textures={:.1} MiB",
            gpu_frame.output_dimensions().0,
            gpu_frame.output_dimensions().1,
            median.as_secs_f64() * 1_000.0,
            worst.as_secs_f64() * 1_000.0,
            gpu_frame.submission_time().as_secs_f64() * 1_000.0,
            resident_bytes as f64 / 1_048_576.0,
        );
    }

    /// The reference RADV stack is reliable for these tests one device at a
    /// time, but concurrent device creation can destabilize the driver. Keep
    /// this guard local to opt-in hardware tests; production preview work is
    pub(crate) fn gpu_test_guard() -> MutexGuard<'static, ()> {
        static GPU_TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        GPU_TEST_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn gpu_test_processor() -> Option<GpuPreviewProcessor> {
        gpu_test_processor_with_hardware_requirement(true)
    }

    fn gpu_test_processor_with_hardware_requirement(
        require_hardware: bool,
    ) -> Option<GpuPreviewProcessor> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
        }))
        .expect("a Vulkan adapter is required for the GPU parity test");
        let adapter_info = adapter.get_info();
        if require_hardware && matches!(adapter_info.device_type, wgpu::DeviceType::Cpu) {
            eprintln!("skipping GPU parity test because Vulkan selected a CPU rasterizer");
            return None;
        }
        eprintln!(
            "GPU validation uses {} ({:?}, {:?})",
            adapter_info.name, adapter_info.backend, adapter_info.device_type
        );
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("rohditor GPU parity test"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            ..wgpu::DeviceDescriptor::default()
        }))
        .expect("could not create a Vulkan device for the GPU parity test");
        Some(
            GpuPreviewProcessor::new(&adapter, &device, &queue, wgpu::TextureFormat::Rgba8Unorm)
                .expect("the selected GPU must support the Rohditor preview formats"),
        )
    }

    fn assert_gpu_frame_matches_cpu(
        processor: &GpuPreviewProcessor,
        base: &DemosaicedBase,
        recipe: &EditRecipe,
        gpu: &GpuPreviewFrame,
    ) {
        let cpu = CpuPipeline::default()
            .render_preview_from_base(base, recipe, PreviewOptions::default().render.output_policy)
            .expect("CPU reference should render")
            .image;
        let readback = processor
            .readback_display(gpu)
            .expect("GPU display texture should be readable for parity testing");
        let stats = measure_u8_parity((cpu.width(), cpu.height()), cpu.data(), &readback);
        assert!(
            stats.max_abs <= 2,
            "maximum CPU/GPU difference was {} sRGB codes (mean {:.3})",
            stats.max_abs,
            stats.mean_abs()
        );
    }

    fn assert_gpu_reconstructed_frame_matches_cpu(
        processor: &GpuPreviewProcessor,
        frame: &RawFrame,
        options: PreviewOptions,
        recipe: &EditRecipe,
        gpu: &GpuPreviewFrame,
    ) {
        let stats = gpu_reconstructed_frame_parity_stats(processor, frame, options, recipe, gpu);
        assert!(
            stats.max_abs <= 2,
            "maximum CPU/GPU difference was {} sRGB codes (mean {:.3})",
            stats.max_abs,
            stats.mean_abs()
        );
    }

    fn gpu_reconstructed_frame_parity_stats(
        processor: &GpuPreviewProcessor,
        frame: &RawFrame,
        options: PreviewOptions,
        recipe: &EditRecipe,
        gpu: &GpuPreviewFrame,
    ) -> GpuParityStats {
        let cpu = CpuPipeline::default()
            .render_preview(frame, recipe, options)
            .expect("CPU reference should render")
            .image;
        let readback = processor
            .readback_display(gpu)
            .expect("GPU display texture should be readable for parity testing");
        measure_u8_parity((cpu.width(), cpu.height()), cpu.data(), &readback)
    }

    #[derive(Debug, Default, Clone, Copy)]
    struct GpuParityStats {
        max_abs: u8,
        max_pixel: u64,
        max_channel: u8,
        max_cpu: u8,
        max_gpu: u8,
        total_abs: u64,
        samples: u64,
        over_two: u64,
    }

    impl GpuParityStats {
        fn merge(&mut self, other: Self) {
            if other.max_abs > self.max_abs {
                self.max_abs = other.max_abs;
                self.max_pixel = other.max_pixel;
                self.max_channel = other.max_channel;
                self.max_cpu = other.max_cpu;
                self.max_gpu = other.max_gpu;
            }
            self.total_abs = self.total_abs.saturating_add(other.total_abs);
            self.samples = self.samples.saturating_add(other.samples);
            self.over_two = self.over_two.saturating_add(other.over_two);
        }

        fn mean_abs(self) -> f64 {
            if self.samples == 0 {
                0.0
            } else {
                self.total_abs as f64 / self.samples as f64
            }
        }
    }

    fn measure_u8_parity(
        dimensions: (usize, usize),
        cpu: &[u8],
        gpu: &GpuDisplayReadback,
    ) -> GpuParityStats {
        let pixel_count = dimensions
            .0
            .checked_mul(dimensions.1)
            .expect("test dimensions should fit");
        assert_eq!(cpu.len(), pixel_count * 3);
        assert_eq!(
            gpu.rgba.len(),
            pixel_count * 4,
            "GPU readback dimensions should match its byte length"
        );
        assert_eq!(
            (
                usize::try_from(gpu.width).expect("fits"),
                usize::try_from(gpu.height).expect("fits"),
            ),
            dimensions
        );
        let mut stats = GpuParityStats::default();
        for (pixel_index, (cpu_pixel, gpu_pixel)) in cpu
            .as_chunks::<3>()
            .0
            .iter()
            .zip(gpu.rgba.as_chunks::<4>().0.iter())
            .enumerate()
        {
            for channel in 0..3 {
                let difference = i16::from(cpu_pixel[channel]) - i16::from(gpu_pixel[channel]);
                let absolute = difference.unsigned_abs() as u8;
                if absolute > stats.max_abs {
                    stats.max_abs = absolute;
                    stats.max_pixel = pixel_index as u64;
                    stats.max_channel = channel as u8;
                    stats.max_cpu = cpu_pixel[channel];
                    stats.max_gpu = gpu_pixel[channel];
                }
                stats.total_abs += u64::from(absolute);
                stats.samples += 1;
                if absolute > 2 {
                    stats.over_two += 1;
                }
            }
        }
        stats
    }

    pub(super) fn gpu_control_matrix() -> Vec<(&'static str, EditRecipe)> {
        let mut controls = vec![
            ("standard", standard_dynamic_recipe()),
            ("neutral", neutral_recipe()),
        ];
        // The base-rendering table is shared by every render, so Matched must
        // overwrite it and the following Standard render must restore it.
        let mut recipe = standard_dynamic_recipe();
        recipe.rendering.profile = RenderingProfileSelection::MATCHED;
        recipe.rendering.camera_tone = Some(rohditor_edit::CameraTone {
            knots: vec![
                [0.0, 0.0],
                [0.1, 0.03],
                [0.4, 0.62],
                [0.75, 0.9],
                [1.0, 1.0],
            ],
        });
        controls.push(("matched", recipe));
        controls.push(("standard_after_matched", standard_dynamic_recipe()));
        let mut recipe = standard_dynamic_recipe();
        recipe.rendering.profile = RenderingProfileSelection::MATCHED;
        recipe.rendering.camera_tone = Some(rohditor_edit::CameraTone::static_fallback());
        recipe.rendering.camera_chroma = Some(rohditor_edit::CameraChroma {
            gains: [1.7, 1.5, 1.3, 1.2, 1.0, 0.9, 0.7, 0.6, 0.5],
        });
        controls.push(("matched_chroma", recipe));
        // No fitted look at all: the static fallback pair.
        let mut recipe = standard_dynamic_recipe();
        recipe.rendering.profile = RenderingProfileSelection::MATCHED;
        controls.push(("matched_fallback", recipe));
        controls.push(("standard_after_chroma", standard_dynamic_recipe()));

        let mut recipe = neutral_recipe();
        recipe.light.exposure_ev = 0.8;
        controls.push(("exposure", recipe));

        let mut recipe = neutral_recipe();
        recipe.light.contrast = -0.35;
        controls.push(("contrast", recipe));

        let mut recipe = neutral_recipe();
        recipe.light.highlights = 0.6;
        controls.push(("highlights", recipe));

        let mut recipe = neutral_recipe();
        recipe.light.shadows = -0.55;
        controls.push(("shadows", recipe));

        let mut recipe = neutral_recipe();
        recipe.light.whites = 0.45;
        controls.push(("whites", recipe));

        let mut recipe = neutral_recipe();
        recipe.light.blacks = -0.45;
        controls.push(("blacks", recipe));

        let mut recipe = neutral_recipe();
        // Asymmetric: lifted toe, lowered midtones, a strong shoulder.
        recipe.light.tone_curve =
            ToneCurve::through(&[[0.12, 0.2], [0.45, 0.38], [0.7, 0.76], [0.92, 0.9]]);
        controls.push(("tone_curve", recipe));

        let mut recipe = neutral_recipe();
        // Asymmetric: all three curves differ, so a swapped pair of channels would show.
        recipe.light.channel_curves.red = ToneCurve::through(&[[0.2, 0.3], [0.7, 0.72]]);
        recipe.light.channel_curves.green = ToneCurve::through(&[[0.5, 0.42]]);
        recipe.light.channel_curves.blue = ToneCurve::through(&[[0.15, 0.08], [0.85, 0.93]]);
        controls.push(("channel_curves", recipe));

        let mut recipe = neutral_recipe();
        // The luminance curve and a single channel curve together.
        recipe.light.tone_curve = ToneCurve::through(&[[0.3, 0.4], [0.75, 0.7]]);
        recipe.light.channel_curves.blue = ToneCurve::through(&[[0.4, 0.5]]);
        controls.push(("tone_and_channel_curves", recipe));

        let mut recipe = neutral_recipe();
        recipe.color.saturation = 1.35;
        controls.push(("saturation", recipe));

        let mut recipe = neutral_recipe();
        recipe.color.vibrance = 0.65;
        controls.push(("vibrance", recipe));

        let mut recipe = neutral_recipe();
        recipe.color.white_balance = WhiteBalance::ManualMultipliers {
            red: 0.78,
            green: 1.0,
            blue: 1.28,
        };
        controls.push(("white_balance_manual", recipe));

        let mut recipe = neutral_recipe();
        recipe.color.white_balance = WhiteBalance::TemperatureTint {
            temperature: 4_800.0,
            tint: 0.2,
        };
        controls.push(("white_balance_temperature", recipe));

        let mut recipe = standard_dynamic_recipe();
        recipe.light.exposure_ev = 0.65;
        recipe.light.contrast = -0.25;
        recipe.light.highlights = 0.35;
        recipe.light.shadows = -0.3;
        recipe.light.whites = 0.25;
        recipe.light.blacks = -0.2;
        recipe.light.tone_curve = ToneCurve::through(&[[0.25, 0.3], [0.6, 0.58], [0.85, 0.88]]);
        recipe.light.channel_curves.red = ToneCurve::through(&[[0.5, 0.55]]);
        recipe.light.channel_curves.blue = ToneCurve::through(&[[0.5, 0.46]]);
        recipe.color.saturation = 1.2;
        recipe.color.vibrance = 0.35;
        recipe.color.white_balance = WhiteBalance::ManualMultipliers {
            red: 0.84,
            green: 1.0,
            blue: 1.16,
        };
        recipe.color.hsl.channels[0].hue = 0.3;
        recipe.color.hsl.channels[3].saturation = -0.4;
        recipe.color.hsl.channels[5].luminance = 0.2;
        recipe.color.grading.shadows = [0.3, -0.2, 0.1];
        recipe.color.grading.midtones = [-0.2, 0.1, 0.3];
        recipe.color.grading.highlights = [0.2, 0.1, -0.3];
        controls.push(("combined_supported", recipe));
        let mut recipe = neutral_recipe();
        recipe.color.hsl.channels[0].hue = -0.4;
        recipe.color.hsl.channels[3].saturation = 0.5;
        recipe.color.hsl.channels[5].luminance = -0.3;
        controls.push(("hsl", recipe));
        let mut recipe = neutral_recipe();
        recipe.color.grading.shadows = [0.5, -0.5, 0.25];
        recipe.color.grading.midtones = [-0.4, 0.3, 0.2];
        recipe.color.grading.highlights = [0.2, -0.3, 0.4];
        controls.push(("grading", recipe));
        controls
    }

    pub(super) fn neutral_recipe() -> EditRecipe {
        let mut recipe = standard_dynamic_recipe();
        recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
        recipe
    }

    fn standard_dynamic_recipe() -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights.method = HighlightMethod::Off;
        recipe
    }

    fn all_test_orientations() -> [Orientation; 8] {
        [
            Orientation::Normal,
            Orientation::HorizontalFlip,
            Orientation::Rotate180,
            Orientation::VerticalFlip,
            Orientation::Transpose,
            Orientation::Rotate90,
            Orientation::Transverse,
            Orientation::Rotate270,
        ]
    }

    #[test]
    fn optics_source_provenance_must_match_the_requested_recipe() {
        let off = EditRecipe::default();
        assert!(optics_provenance_matches(None, &off.optics));

        let mut automatic = off.clone();
        automatic.optics.profile = LensProfileSelection::Automatic;
        assert!(!optics_provenance_matches(None, &automatic.optics));

        let provenance = test_optics_provenance();
        assert!(optics_provenance_matches(
            Some(&provenance),
            &automatic.optics
        ));

        let mut explicit = automatic.clone();
        explicit.optics.profile = LensProfileSelection::Lensfun {
            profile_id: provenance.profile.id.clone(),
        };
        assert!(optics_provenance_matches(
            Some(&provenance),
            &explicit.optics
        ));

        explicit.optics.profile = LensProfileSelection::Lensfun {
            profile_id: "lensfun:other".to_owned(),
        };
        assert!(!optics_provenance_matches(
            Some(&provenance),
            &explicit.optics
        ));

        explicit.optics.profile = LensProfileSelection::Automatic;
        explicit.optics.vignetting = false;
        assert!(!optics_provenance_matches(
            Some(&provenance),
            &explicit.optics
        ));
    }

    fn test_optics_provenance() -> OpticsProvenance {
        OpticsProvenance {
            profile: LensProfileSummary {
                id: "lensfun:fixture".to_owned(),
                camera: "Fixture camera".to_owned(),
                lens: "Fixture lens".to_owned(),
                mount: "Fixture mount".to_owned(),
                available: CorrectionComponents {
                    distortion: true,
                    vignetting: true,
                    chromatic_aberration: true,
                },
            },
            database: DatabaseProvenance {
                source: "fixture".to_owned(),
                snapshot: "test".to_owned(),
                fingerprint: 1,
            },
            requested: CorrectionComponents {
                distortion: true,
                vignetting: true,
                chromatic_aberration: true,
            },
            applied: CorrectionComponents {
                distortion: true,
                vignetting: true,
                chromatic_aberration: true,
            },
            used_infinity_distance_fallback: false,
            scale: 1.0,
            content_fingerprint: 2,
        }
    }

    pub(crate) fn synthetic_frame(orientation: Orientation) -> RawFrame {
        let width = 8;
        let height = 6;
        let mosaic = (0..width * height)
            .map(|index| match (index / width % 2, index % width % 2) {
                (0, 0) => 18_000 + u16::try_from(index * 137).expect("small fixture"),
                (1, 1) => 35_000 + u16::try_from(index * 89).expect("small fixture"),
                _ => 26_000 + u16::try_from(index * 101).expect("small fixture"),
            })
            .collect::<Vec<_>>();
        RawFrame {
            info: RawFileInfo {
                format: "synthetic".to_owned(),
                make: "Rohditor".to_owned(),
                model: "GPU fixture".to_owned(),
                clean_make: "Rohditor".to_owned(),
                clean_model: "GPU fixture".to_owned(),
                source_size_bytes: 4,
                source_identity: None,
                width,
                height,
                components_per_pixel: 1,
                source_bits_per_sample: Some(16),
                decoded_bits_per_sample: 16,
                compression: None,
                active_area: None,
                crop_area: None,
                photometric_interpretation: PhotometricInterpretation::Cfa {
                    pattern: CfaPattern {
                        name: "RGGB".to_owned(),
                        width: 2,
                        height: 2,
                    },
                },
                black_levels: LevelPattern {
                    values: vec![0.0; 4],
                    repeat_width: 2,
                    repeat_height: 2,
                    components_per_pixel: 1,
                },
                white_levels: vec![u16::MAX.into()],
                as_shot_white_balance: [Some(1.0); 4],
                xyz_to_camera: [[0.0; 3]; 4],
                color_matrices: vec![CameraColorMatrix {
                    illuminant: "D65".to_owned(),
                    values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                    origin: rohditor_raw::CameraMatrixOrigin::DecoderDatabase,
                }],
                orientation,
                capture: CaptureMetadata::default(),
                embedded_preview: None,
            },
            row_stride: width,
            mosaic: Arc::from(mosaic),
        }
    }
}
