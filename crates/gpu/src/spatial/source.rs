use std::sync::Arc;

use rohditor_core::{
    CancellationToken, DemosaicedCameraSource, DetailContract, SpatialCompletionDescription,
};

use super::resources::ResidentLayout;
use super::working_base::WorkingBase;
use crate::preview::parameters::RenderColor;
use crate::{
    GpuPreviewError,
    memory::{MemoryBudget, Reservation},
};

pub(crate) struct ResidentCameraPlanes {
    _memory: Reservation,
    pub(crate) textures: [wgpu::Texture; 3],
    views: [wgpu::TextureView; 3],
    pub layout: ResidentLayout,
}

impl ResidentCameraPlanes {
    pub(crate) fn with_budget(
        device: &wgpu::Device,
        layout: ResidentLayout,
        budget: MemoryBudget,
    ) -> Result<Self, GpuPreviewError> {
        // Reserve before touching the driver. This includes display frames
        // retained by the UI while the worker prepares a replacement.
        let memory = Reservation::try_new(layout.resident_bytes, budget)?;
        let texture = |label| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: layout.tile_width,
                    height: layout.tile_height,
                    depth_or_array_layers: layout.layers,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::STORAGE_BINDING
                    | if cfg!(test) {
                        wgpu::TextureUsages::COPY_SRC
                    } else {
                        wgpu::TextureUsages::empty()
                    },
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let textures = [
            texture("resident camera red planes"),
            texture("resident camera green planes"),
            texture("resident camera blue planes"),
        ];
        let view = |texture: &wgpu::Texture, label| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some(label),
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                base_array_layer: 0,
                array_layer_count: Some(layout.layers),
                ..Default::default()
            })
        };
        let views = [
            view(&textures[0], "resident camera red view"),
            view(&textures[1], "resident camera green view"),
            view(&textures[2], "resident camera blue view"),
        ];
        Ok(Self {
            _memory: memory,
            textures,
            views,
            layout,
        })
    }

    pub fn sampled_entries(&self) -> [wgpu::BindGroupEntry<'_>; 3] {
        [
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&self.views[0]),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&self.views[1]),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&self.views[2]),
            },
        ]
    }

    /// The red, green and blue views, for storage bindings (or sampled ones outside binding 0).
    pub fn storage_views(&self) -> [&wgpu::TextureView; 3] {
        [&self.views[0], &self.views[1], &self.views[2]]
    }

    pub fn upload(
        &self,
        queue: &wgpu::Queue,
        source: &DemosaicedCameraSource,
        cancellation: &CancellationToken,
        mut drain_upload: impl FnMut() -> Result<(), GpuPreviewError>,
    ) -> Result<u64, GpuPreviewError> {
        let image = source.image();
        let mut packed = Vec::<f32>::new();
        let mut uploaded_bytes = 0_u64;
        for tile_y in 0..self.layout.rows {
            let top = tile_y * self.layout.tile_height;
            let height = self.layout.tile_height.min(self.layout.height - top);
            for tile_x in 0..self.layout.columns {
                let left = tile_x * self.layout.tile_width;
                let width = self.layout.tile_width.min(self.layout.width - left);
                let layer = tile_y * self.layout.columns + tile_x;
                let elements = usize::try_from(width)
                    .ok()
                    .and_then(|width| {
                        usize::try_from(height)
                            .ok()
                            .and_then(|height| width.checked_mul(height))
                    })
                    .ok_or_else(|| invalid("resident upload tile size overflowed"))?;
                packed
                    .try_reserve_exact(elements)
                    .map_err(|_| invalid("resident upload allocation failed"))?;
                for channel in 0..3 {
                    check_cancel(cancellation)?;
                    packed.clear();
                    for y in top..top + height {
                        let row = &image.data()[y as usize * image.row_stride()..];
                        for x in left..left + width {
                            let value = row[x as usize * 3 + channel];
                            if !value.is_finite() {
                                return Err(invalid("camera source contains non-finite samples"));
                            }
                            packed.push(value);
                        }
                    }
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &self.textures[channel],
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: 0,
                                y: 0,
                                z: layer,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        bytemuck::cast_slice(&packed),
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(width * 4),
                            rows_per_image: Some(height),
                        },
                        wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: 1,
                        },
                    );
                    // Keep at most one plane's staging allocation in flight.
                    // Drain even on cancellation before releasing its backing.
                    queue.submit([]);
                    drain_upload()?;
                    uploaded_bytes += u64::from(width) * u64::from(height) * 4;
                }
            }
        }
        check_cancel(cancellation)?;
        Ok(uploaded_bytes)
    }
}

/// Complete camera-native GPU source after the optional capture stage. A clone shares the planes.
#[derive(Clone)]
pub struct GpuCapturedSource {
    pub(crate) planes: Arc<ResidentCameraPlanes>,
    pub(crate) description: SpatialCompletionDescription,
    pub(crate) detail_contract: DetailContract,
    pub(crate) uploaded_bytes: u64,
}

impl GpuCapturedSource {
    #[must_use]
    pub fn dimensions(&self) -> (usize, usize) {
        self.description.source_dimensions()
    }

    #[must_use]
    pub fn estimated_bytes(&self) -> u64 {
        self.planes.layout.resident_bytes
    }

    #[must_use]
    pub const fn uploaded_bytes(&self) -> u64 {
        self.uploaded_bytes
    }

    pub(super) fn matches(
        &self,
        description: &SpatialCompletionDescription,
        detail_contract: &DetailContract,
    ) -> bool {
        self.description.shares_camera_source(description)
            && self.description.detail() == description.detail()
            && self.description.source_dimensions() == description.source_dimensions()
            && self.detail_contract.capture().settings() == detail_contract.capture().settings()
            && self.detail_contract.ceilings() == detail_contract.ceilings()
            && self.description.highlight_adjustments() == description.highlight_adjustments()
            && self.description.camera_profile_key() == description.camera_profile_key()
            && self.description.calibration() == description.calibration()
            && (description.highlight_adjustments().method != rohditor_edit::HighlightMethod::Clip
                || self.description.highlight_white_balance()
                    == description.highlight_white_balance())
    }
}

/// Reduced RGBA32Float source for the existing color processor: camera-native, or the working
/// base of a recipe with retouch spots. A clone shares the texture and its reservation.
#[derive(Clone)]
pub struct GpuSpatialPreview {
    pub(crate) _memory: Arc<Reservation>,
    pub(crate) texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
    pub(crate) description: SpatialCompletionDescription,
    /// Set when the spots are applied and the pixels are in the working space.
    pub(crate) working: Option<WorkingBase>,
    /// The same image developed with the detail settings of mask layers.
    pub(crate) detail_copies: Vec<GpuSpatialPreview>,
}

/// Full-resolution resident source evaluated directly into a display
/// or export output without a full RGBA working texture: camera-native, or
/// the working base of a recipe with retouch spots.
#[derive(Clone)]
pub struct GpuSpatialFullSource {
    pub(crate) planes: Arc<ResidentCameraPlanes>,
    pub(crate) description: SpatialCompletionDescription,
    /// Set when the spots are applied and the pixels are in the working space.
    pub(crate) working: Option<WorkingBase>,
    /// The same image developed with the detail settings of mask layers; see
    /// [`Self::with_detail_copies`].
    pub(crate) detail_copies: Vec<GpuSpatialFullSource>,
}

impl GpuSpatialFullSource {
    #[must_use]
    pub fn dimensions(&self) -> (usize, usize) {
        self.description.source_dimensions()
    }

    #[must_use]
    pub fn estimated_bytes(&self) -> u64 {
        let copies = self.detail_copies.iter().map(Self::estimated_bytes);
        self.planes.layout.resident_bytes + copies.sum::<u64>()
    }

    #[must_use]
    pub const fn description(&self) -> &SpatialCompletionDescription {
        &self.description
    }

    #[must_use]
    pub fn optics_provenance(&self) -> Option<&rohditor_core::OpticsProvenance> {
        self.description.optics().provenance()
    }

    #[must_use]
    pub fn optics_matches_recipe(&self, adjustments: &rohditor_edit::OpticsAdjustments) -> bool {
        crate::preview::upload::optics_provenance_matches(self.optics_provenance(), adjustments)
    }

    /// The camera color a render of `recipe` still has to apply to the pixels.
    pub(crate) fn render_color(
        &self,
        recipe: &rohditor_edit::EditRecipe,
    ) -> Result<RenderColor, GpuPreviewError> {
        if self.working.is_some() {
            return Ok(RenderColor::working_space());
        }
        rohditor_core::resolve_camera_color(
            self.description.calibration(),
            &recipe.color.camera_profile,
            recipe.color.white_balance,
        )
        .map(RenderColor::from)
        .map_err(|error| invalid(&error.to_string()))
    }

    /// Whether the source was developed with `recipe`'s capture, defringe,
    /// highlight, optics, camera-profile and retouch settings, and holds the
    /// copies its mask layers need, so that only the downstream stages remain. A clipped source also pins the white
    /// balance its channel ceilings were derived with.
    pub(crate) fn matches_recipe(&self, recipe: &rohditor_edit::EditRecipe) -> bool {
        let description = &self.description;
        description.matches_capture_recipe(recipe)
            && description.defringe() == rohditor_core::DefringeProvenance::for_recipe(recipe)
            && crate::preview::upload::highlight_adjustments_match(
                description.highlight_adjustments(),
                recipe.raw.highlights,
            )
            && self.optics_matches_recipe(&recipe.optics)
            && description.camera_profile_key()
                == &rohditor_core::camera_profile_key(&recipe.color.camera_profile)
            && (description.highlight_adjustments().method != rohditor_edit::HighlightMethod::Clip
                || description.highlight_white_balance() == recipe.color.white_balance)
            && WorkingBase::matches_recipe(self.working.as_ref(), recipe)
            && self.has_detail_copies(recipe)
    }
}

impl std::fmt::Debug for GpuSpatialFullSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GpuSpatialFullSource")
            .field("dimensions", &self.dimensions())
            .field("optics", &self.optics_provenance())
            .finish_non_exhaustive()
    }
}

impl GpuSpatialPreview {
    /// This preview with `copies` of it, each developed with other detail settings
    /// ([`rohditor_core::local_detail_variants`]) but otherwise with the same recipe.
    ///
    /// # Errors
    /// [`GpuPreviewError::BaseMismatch`] when a copy has another size or color space.
    pub fn with_detail_copies(
        mut self,
        copies: Vec<GpuSpatialPreview>,
    ) -> Result<Self, GpuPreviewError> {
        if copies.iter().any(|copy| {
            copy.dimensions() != self.dimensions()
                || copy.optics_provenance() != self.optics_provenance()
                || copy.working.is_some() != self.working.is_some()
        }) {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "a local detail copy does not match its preview source".into(),
            });
        }
        self.detail_copies = copies;
        Ok(self)
    }

    /// GPU bytes of the preview and its copies.
    #[must_use]
    pub fn estimated_bytes(&self) -> u64 {
        let copies = self.detail_copies.iter().map(Self::estimated_bytes);
        self._memory.bytes() + copies.sum::<u64>()
    }

    #[must_use]
    pub fn dimensions(&self) -> (usize, usize) {
        self.description.target_dimensions()
    }

    #[must_use]
    pub fn optics_provenance(&self) -> Option<&rohditor_core::OpticsProvenance> {
        self.description.optics().provenance()
    }

    #[must_use]
    pub const fn description(&self) -> &SpatialCompletionDescription {
        &self.description
    }
}

impl std::fmt::Debug for GpuSpatialPreview {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GpuSpatialPreview")
            .field("dimensions", &self.dimensions())
            .field("optics", &self.optics_provenance())
            .finish_non_exhaustive()
    }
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
