//! Typed CPU-to-GPU upload preparation and source provenance.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rohditor_core::{
    CameraProfileKey, CancellationToken, CorrectionComponents, DemosaicedBase, OpticsProvenance,
    ReconstructedPreview, camera_profile_key, resolve_camera_color,
};
use rohditor_edit::{
    EditRecipe, HighlightAdjustments, LensProfileSelection, RetouchSpot, WhiteBalance,
};
use rohditor_image::{CameraCalibration, LinearRgbSpace, Orientation};

use super::parameters::RenderColor;
use crate::{GpuPreviewError, GpuSpatialPreview};

static NEXT_SOURCE_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_source_id() -> u64 {
    NEXT_SOURCE_ID.fetch_add(1, Ordering::Relaxed)
}

/// One uploaded, immutable camera-native preview source. White balance and the
/// camera transform are applied by the downstream shader when the retained
/// source's RAW-stage semantics allow it; clipped sources pin white balance to
/// the selection used to derive their channel ceilings.
pub struct GpuPreviewSource {
    // Conservatively retain the upload staging reservation with the source.
    pub(crate) _memory: Arc<crate::memory::Reservation>,
    /// Monotonic identity for caches keyed by uploaded source contents.
    pub(crate) id: u64,
    // A texture view does not make the source's ownership explicit. Keep the
    // texture alongside it so the source remains valid for every later edit.
    pub(crate) _texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) source_orientation: Orientation,
    pub(crate) white_balance: WhiteBalance,
    pub(crate) highlight_adjustments: HighlightAdjustments,
    pub(crate) detail: Option<rohditor_core::DetailProvenance>,
    pub(crate) neural_denoise: Option<f32>,
    pub(crate) optics_provenance: Option<OpticsProvenance>,
    pub(crate) white_balance_dynamic: bool,
    pub(crate) calibration: Option<CameraCalibration>,
    pub(crate) highlight_camera_profile: CameraProfileKey,
    /// The visible retouch spots already applied to the pixels.
    pub(crate) spots: Vec<RetouchSpot>,
    /// The same image developed with the detail settings of mask layers.
    pub(crate) detail_copies: Vec<GpuSpatialPreview>,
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
            || !self.spots.iter().eq(recipe.retouch.active_spots())
            || !self.has_detail_copies(recipe)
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

    pub(crate) fn resolve_recipe_color(
        &self,
        recipe: &EditRecipe,
        allow_stale_clip_white_balance: bool,
    ) -> Result<RenderColor, GpuPreviewError> {
        if !self.matches_recipe_with_clip_draft(recipe, allow_stale_clip_white_balance) {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "the GPU source provenance does not match the requested recipe".to_owned(),
            });
        }
        if let Some(calibration) = &self.calibration {
            let resolved = resolve_camera_color(
                calibration,
                &recipe.color.camera_profile,
                recipe.color.white_balance,
            )
            .map_err(|error| GpuPreviewError::InvalidInput {
                reason: error.to_string(),
            })?;
            Ok(RenderColor::from(resolved))
        } else {
            // Built from a CPU base or retouched: the camera color is in the pixels.
            Ok(RenderColor::working_space())
        }
    }

    /// Estimated bytes occupied by the retained RGBA32Float source texture and its local detail
    /// copies.
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(16)
            .saturating_mul(1 + self.detail_copies.len())
    }
}

/// CPU-packed f32 upload payload for one immutable linear source.
///
/// Creating this payload performs no `wgpu` work, so the desktop worker can do
/// the conversion before handing it to the UI thread for the single GPU upload.
#[derive(Debug)]
pub struct GpuPreviewUpload {
    pub(crate) texels: Vec<f32>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) source_orientation: Orientation,
    pub(crate) white_balance: WhiteBalance,
    pub(crate) highlight_adjustments: HighlightAdjustments,
    pub(crate) detail: Option<rohditor_core::DetailProvenance>,
    pub(crate) neural_denoise: Option<f32>,
    pub(crate) optics_provenance: Option<OpticsProvenance>,
    pub(crate) white_balance_dynamic: bool,
    pub(crate) calibration: Option<CameraCalibration>,
    pub(crate) highlight_camera_profile: CameraProfileKey,
    /// The visible retouch spots already applied to the pixels.
    pub(crate) spots: Vec<RetouchSpot>,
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
            calibration: None,
            highlight_camera_profile: base.camera_profile_key().clone(),
            spots: base.retouch().active_spots().cloned().collect(),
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
        // The shader applies the color; a camera without one fails here, on the worker.
        resolve_camera_color(
            reconstructed.calibration(),
            &recipe.color.camera_profile,
            recipe.color.white_balance,
        )
        .map_err(|error| GpuPreviewError::InvalidInput {
            reason: error.to_string(),
        })?;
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
            calibration: Some(reconstructed.calibration().clone()),
            highlight_camera_profile: reconstructed.camera_profile_key().clone(),
            spots: Vec::new(),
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

pub(crate) fn highlight_adjustments_match(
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
        LensProfileSelection::Embedded => {
            provenance.profile.id == rohditor_core::EMBEDDED_PROFILE_ID
        }
        LensProfileSelection::Lensfun { profile_id } => provenance.profile.id == *profile_id,
        LensProfileSelection::Off => false,
    }
}

pub(crate) fn upload_dimensions(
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

pub(crate) fn pack_rgba32f(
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
