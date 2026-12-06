// Cache storage and key construction are exposed through one local facade.
use std::mem::size_of;
use std::sync::Arc;

use rohditor_core::{
    AREA_REDUCTION_ALGORITHM_VERSION, CameraProfileKey, CorrectionComponents, CpuPipeline,
    CpuPreviewWorkspace, DemosaicedBase, GamutMappingDiagnostics, MemoryEstimate,
    OPPOSED_ALGORITHM_VERSION, OPTICS_ALGORITHM_VERSION, OpticsProvenance, OutputPolicy,
    PreviewOptions, RawCropPolicy, ReconstructedPreview, WHITE_BALANCE_ALGORITHM_VERSION,
    camera_profile_key,
};
#[cfg(test)]
use rohditor_core::{DatabaseProvenance, LensProfileSummary};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{
    CurveChannel, DetailSettings, EditRecipe, HighlightMethod, LensProfileSelection,
    LocalAdjustments, MAX_LOCAL_DETAIL_VARIANTS, MaskLayer, RenderingProfileSelection,
    WhiteBalance,
};
use rohditor_image::{DisplayRgbImage, Orientation};
use rohditor_neural::ModelId;
use rohditor_raw::{RawFrame, SourceIdentity};

use crate::document::PreviewLane;

#[path = "spatial.rs"]
mod spatial;
pub use spatial::NeuralKey;

/// Explicit keys for the four preview cache levels defined in the roadmap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewCacheKeys {
    /// The lane whose levels these keys address; see [`PreviewCache`].
    lane: PreviewLane,
    decoded: DecodedRawKey,
    reconstructed: ReconstructedCameraRgbKey,
    demosaiced: DemosaicedBaseKey,
    adjusted: AdjustedPreviewKey,
}

impl PreviewCacheKeys {
    /// Address the levels of `lane`. Keys address the edited lane unless told otherwise.
    #[must_use]
    pub fn for_lane(mut self, lane: PreviewLane) -> Self {
        self.lane = lane;
        self
    }

    #[cfg(test)]
    pub fn new(
        document_id: u64,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
    ) -> Self {
        Self::new_with_optics(document_id, frame, recipe, options, None, None, None)
    }

    pub fn new_for_pipeline(
        document_id: u64,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        pipeline: &CpuPipeline,
    ) -> Self {
        let optics_enabled = !matches!(recipe.optics.profile, LensProfileSelection::Off);
        let database_fingerprint = optics_enabled
            .then(|| {
                pipeline
                    .optics_service()
                    .map(|service| service.database_provenance().fingerprint)
            })
            .flatten();
        let provenance = pipeline.optics_cache_provenance(frame, recipe, options.render);
        let neural_model = pipeline
            .neural_model_id()
            .filter(|_| options.render.demosaic == DemosaicAlgorithm::Neural);
        Self::new_with_optics(
            document_id,
            frame,
            recipe,
            options,
            database_fingerprint,
            provenance.as_ref(),
            neural_model,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_with_optics(
        document_id: u64,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        database_fingerprint: Option<u64>,
        provenance: Option<&OpticsProvenance>,
        neural_model: Option<ModelId>,
    ) -> Self {
        let decoded = DecodedRawKey {
            document_id,
            source_identity: frame.info.source_identity,
            width: frame.info.width,
            height: frame.info.height,
            row_stride: frame.row_stride,
            samples: frame.mosaic.len(),
        };
        let reconstructed = ReconstructedCameraRgbKey {
            decoded: decoded.clone(),
            raw_crop_policy: options.render.raw_crop_policy,
            max_long_edge: options.max_long_edge,
            algorithm: options.render.demosaic,
            neural_denoise: neural_model.map(|_| recipe.noise_reduction.neural.to_bits()),
            neural_model,
            highlight: HighlightKey::from_recipe(recipe),
            optics: OpticsKey::from_frame_recipe(frame, recipe, database_fingerprint, provenance),
            // Bump when the retained source representation changes. The GPU
            // boundary now consumes camera-native samples rather than a
            // camera-converted base.
            reconstruction_version: 8,
            resampling_version: AREA_REDUCTION_ALGORITHM_VERSION,
            detail: DetailKey::from_recipe(recipe),
            defringe: DefringeKey::from_recipe(recipe),
        };
        let demosaiced = DemosaicedBaseKey {
            reconstructed: reconstructed.clone(),
            recipe_schema_version: recipe.schema_version,
            white_balance: WhiteBalanceKey::from(recipe.color.white_balance),
            camera_profile: camera_profile_key(&recipe.color.camera_profile),
            local_detail: rohditor_core::local_detail_variants(recipe)
                .into_iter()
                .map(DetailKey::from_settings)
                .collect(),
        };
        let matched_look = recipe.rendering.matched_look();
        let adjusted = AdjustedPreviewKey {
            demosaiced: demosaiced.clone(),
            rendering_profile: RenderingProfileKey::from(recipe.rendering.profile),
            camera_tone_bits: matched_look.as_ref().map(|look| {
                look.tone
                    .knots
                    .iter()
                    .flatten()
                    .map(|value| value.to_bits())
                    .collect()
            }),
            camera_chroma_bits: matched_look
                .as_ref()
                .and_then(|look| look.chroma)
                .map(|chroma| chroma.gains.iter().map(|gain| gain.to_bits()).collect()),
            exposure_bits: recipe.light.exposure_ev.to_bits(),
            contrast_bits: recipe.light.contrast.to_bits(),
            highlights_bits: recipe.light.highlights.to_bits(),
            shadows_bits: recipe.light.shadows.to_bits(),
            whites_bits: recipe.light.whites.to_bits(),
            blacks_bits: recipe.light.blacks.to_bits(),
            tone_curve_bits: recipe
                .light
                .tone_curve
                .points
                .iter()
                .flatten()
                .map(|value| value.to_bits())
                .collect(),
            channel_curve_bits: CurveChannel::ALL
                .iter()
                .flat_map(|&channel| &recipe.light.channel_curves.curve(channel).points)
                .flatten()
                .map(|value| value.to_bits())
                .collect(),
            saturation_bits: recipe.color.saturation.to_bits(),
            vibrance_bits: recipe.color.vibrance.to_bits(),
            hsl_bits: recipe
                .color
                .hsl
                .channels
                .iter()
                .flat_map(|channel| [channel.hue, channel.saturation, channel.luminance])
                .map(f32::to_bits)
                .collect(),
            presence_bits: [
                recipe.presence.texture.to_bits(),
                recipe.presence.clarity.to_bits(),
                recipe.presence.dehaze.to_bits(),
            ],
            local: LocalKey::from_local(&recipe.local),
            grading_bits: recipe
                .color
                .grading
                .shadows
                .into_iter()
                .chain(recipe.color.grading.midtones)
                .chain(recipe.color.grading.highlights)
                .map(f32::to_bits)
                .collect(),
            orientation: recipe
                .geometry
                .orientation_override
                .unwrap_or(frame.info.orientation),
            crop_bits: recipe.geometry.crop.map(|crop| {
                [
                    crop.left.to_bits(),
                    crop.top.to_bits(),
                    crop.right.to_bits(),
                    crop.bottom.to_bits(),
                ]
            }),
            output_policy: options.render.output_policy,
            output_policy_version: options.render.output_policy.algorithm_version(),
        };
        Self {
            lane: PreviewLane::Edited,
            decoded,
            reconstructed,
            demosaiced,
            adjusted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DecodedRawKey {
    document_id: u64,
    source_identity: Option<SourceIdentity>,
    width: usize,
    height: usize,
    row_stride: usize,
    samples: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ReconstructedCameraRgbKey {
    decoded: DecodedRawKey,
    raw_crop_policy: RawCropPolicy,
    max_long_edge: usize,
    algorithm: DemosaicAlgorithm,
    /// The model behind [`DemosaicAlgorithm::Neural`]; `None` for classic ones.
    neural_model: Option<ModelId>,
    /// Its denoise strength, which a neural camera source applies itself.
    neural_denoise: Option<u32>,
    highlight: HighlightKey,
    optics: OpticsKey,
    reconstruction_version: u8,
    resampling_version: u16,
    detail: DetailKey,
    /// Runs after optics, so it is not part of the cached capture (`detail`).
    defringe: Option<DefringeKey>,
}

/// Settings and algorithm versions of the source-resolution detail steps.
/// Inactive steps are `None`, so their parked values never change a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DetailKey {
    /// Median passes, version.
    false_color: Option<(u8, u16)>,
    /// Chroma strength, luminance strength and detail bits, version.
    noise_reduction: Option<([u32; 3], u16)>,
    capture_sharpening: Option<([u32; 3], u16)>,
}

impl DetailKey {
    fn from_recipe(recipe: &EditRecipe) -> Self {
        Self::from_settings(recipe.detail_settings())
    }

    fn from_settings(settings: DetailSettings) -> Self {
        let nr = settings.noise_reduction;
        let sharpening = settings.capture_sharpening;
        Self {
            false_color: settings.false_color.is_active().then_some((
                settings.false_color.steps,
                rohditor_core::FALSE_COLOR_ALGORITHM_VERSION,
            )),
            noise_reduction: nr.is_active().then_some((
                [
                    nr.chroma.to_bits(),
                    nr.luminance.to_bits(),
                    // Parked while luminance reduction is off.
                    if nr.luminance_active() {
                        nr.luminance_detail.to_bits()
                    } else {
                        0
                    },
                ],
                rohditor_core::NOISE_REDUCTION_ALGORITHM_VERSION,
            )),
            capture_sharpening: sharpening.is_active().then_some((
                [
                    sharpening.amount.to_bits(),
                    sharpening.radius.to_bits(),
                    sharpening.noise_protection.to_bits(),
                ],
                rohditor_core::CAPTURE_SHARPENING_ALGORITHM_VERSION,
            )),
        }
    }
}

/// Defringe settings and what its hue test depends on, `None` while off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DefringeKey {
    /// Purple amount, green amount, purple hue range, green hue range.
    settings: [u32; 6],
    /// Hue is judged through the camera's colour matrix.
    camera_profile: CameraProfileKey,
    version: u16,
}

impl DefringeKey {
    fn from_recipe(recipe: &EditRecipe) -> Option<Self> {
        let d = recipe.defringe;
        // A colour that is off ignores its hue range, so park the range.
        let hue = |active: bool, range: [f32; 2]| {
            if active {
                range.map(f32::to_bits)
            } else {
                [0; 2]
            }
        };
        let (purple, green) = (
            hue(d.purple_active(), d.purple_hue),
            hue(d.green_active(), d.green_hue),
        );
        d.is_active().then(|| Self {
            settings: [
                d.purple_amount.to_bits(),
                d.green_amount.to_bits(),
                purple[0],
                purple[1],
                green[0],
                green[1],
            ],
            camera_profile: camera_profile_key(&recipe.color.camera_profile),
            version: rohditor_core::DEFRINGE_ALGORITHM_VERSION,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OpticsKey {
    algorithm_version: u32,
    database_fingerprint: Option<u64>,
    plan_content_fingerprint: Option<u64>,
    profile: OpticsProfileKey,
    distortion: bool,
    vignetting: bool,
    chromatic_aberration: bool,
    applied: CorrectionComponents,
    automatic_scale_bits: Option<u32>,
    used_infinity_distance_fallback: bool,
    camera_make: String,
    camera_model: String,
    camera_clean_make: String,
    camera_clean_model: String,
    lens_make: Option<String>,
    lens_model: Option<String>,
    focal_length_bits: Option<u32>,
    aperture_bits: Option<u32>,
    focus_distance_bits: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OpticsProfileKey {
    Off,
    Automatic,
    Lensfun(String),
}

impl OpticsKey {
    fn from_frame_recipe(
        frame: &RawFrame,
        recipe: &EditRecipe,
        database_fingerprint: Option<u64>,
        provenance: Option<&OpticsProvenance>,
    ) -> Self {
        let profile = match &recipe.optics.profile {
            LensProfileSelection::Off => OpticsProfileKey::Off,
            LensProfileSelection::Automatic => OpticsProfileKey::Automatic,
            LensProfileSelection::Lensfun { profile_id } => {
                OpticsProfileKey::Lensfun(profile_id.clone())
            }
        };
        Self {
            algorithm_version: OPTICS_ALGORITHM_VERSION,
            database_fingerprint,
            plan_content_fingerprint: provenance.map(|value| value.content_fingerprint),
            profile,
            distortion: recipe.optics.distortion,
            vignetting: recipe.optics.vignetting,
            chromatic_aberration: recipe.optics.chromatic_aberration,
            applied: provenance.map_or(CorrectionComponents::none(), |value| value.applied),
            automatic_scale_bits: provenance.map(|value| value.scale.to_bits()),
            used_infinity_distance_fallback: provenance
                .is_some_and(|value| value.used_infinity_distance_fallback),
            camera_make: frame.info.make.clone(),
            camera_model: frame.info.model.clone(),
            camera_clean_make: frame.info.clean_make.clone(),
            camera_clean_model: frame.info.clean_model.clone(),
            lens_make: frame.info.capture.lens_make.clone(),
            lens_model: frame.info.capture.lens_model.clone(),
            focal_length_bits: frame
                .info
                .capture
                .focal_length
                .and_then(|value| value.as_f64())
                .map(|value| (value as f32).to_bits()),
            aperture_bits: frame
                .info
                .capture
                .aperture
                .and_then(|value| value.as_f64())
                .map(|value| (value as f32).to_bits()),
            focus_distance_bits: frame
                .info
                .capture
                .focus_distance
                .and_then(|value| value.as_f64())
                .map(|value| (value as f32).to_bits()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HighlightKey {
    Off,
    Clip {
        threshold_bits: u32,
        white_balance: WhiteBalanceKey,
        camera_profile: Option<CameraProfileKey>,
        white_balance_algorithm_version: u8,
    },
    Opposed {
        detection_threshold_bits: u32,
        algorithm_version: u8,
    },
}

impl HighlightKey {
    fn from_recipe(recipe: &EditRecipe) -> Self {
        match recipe.raw.highlights.method {
            HighlightMethod::Off => Self::Off,
            HighlightMethod::Clip => Self::Clip {
                threshold_bits: recipe.raw.highlights.clip.threshold.to_bits(),
                white_balance: WhiteBalanceKey::from(recipe.color.white_balance),
                camera_profile: matches!(
                    recipe.color.white_balance,
                    WhiteBalance::TemperatureTint { .. }
                )
                .then(|| camera_profile_key(&recipe.color.camera_profile)),
                white_balance_algorithm_version: WHITE_BALANCE_ALGORITHM_VERSION,
            },
            HighlightMethod::Opposed => Self::Opposed {
                detection_threshold_bits: recipe
                    .raw
                    .highlights
                    .opposed
                    .detection_threshold
                    .to_bits(),
                algorithm_version: OPPOSED_ALGORITHM_VERSION,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DemosaicedBaseKey {
    reconstructed: ReconstructedCameraRgbKey,
    recipe_schema_version: u32,
    white_balance: WhiteBalanceKey,
    camera_profile: CameraProfileKey,
    /// The detail settings of the copies blended into this base, not the masks that blend them:
    /// editing a mask's shape keeps the base.
    local_detail: Vec<DetailKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WhiteBalanceKey {
    AsShot,
    Manual {
        red_bits: u32,
        green_bits: u32,
        blue_bits: u32,
    },
    TemperatureTint {
        temperature_bits: u32,
        tint_bits: u32,
        algorithm_version: u8,
    },
}

impl From<WhiteBalance> for WhiteBalanceKey {
    fn from(value: WhiteBalance) -> Self {
        match value {
            WhiteBalance::AsShot => Self::AsShot,
            WhiteBalance::ManualMultipliers { red, green, blue } => Self::Manual {
                red_bits: red.to_bits(),
                green_bits: green.to_bits(),
                blue_bits: blue.to_bits(),
            },
            WhiteBalance::TemperatureTint { temperature, tint } => Self::TemperatureTint {
                temperature_bits: temperature.to_bits(),
                tint_bits: tint.to_bits(),
                algorithm_version: WHITE_BALANCE_ALGORITHM_VERSION,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AdjustedPreviewKey {
    demosaiced: DemosaicedBaseKey,
    rendering_profile: RenderingProfileKey,
    /// Fitted look, present only when the Matched profile will consume it.
    camera_tone_bits: Option<Vec<u32>>,
    camera_chroma_bits: Option<Vec<u32>>,
    exposure_bits: u32,
    contrast_bits: u32,
    highlights_bits: u32,
    shadows_bits: u32,
    whites_bits: u32,
    blacks_bits: u32,
    tone_curve_bits: Vec<u32>,
    /// Red, green and blue curve points in turn.
    channel_curve_bits: Vec<u32>,
    saturation_bits: u32,
    vibrance_bits: u32,
    hsl_bits: Vec<u32>,
    grading_bits: Vec<u32>,
    /// Texture, clarity and dehaze.
    presence_bits: [u32; 3],
    local: LocalKey,
    orientation: Orientation,
    crop_bits: Option<[u64; 4]>,
    output_policy: OutputPolicy,
    output_policy_version: Option<u16>,
}

/// The part of the mask layers that changes pixels: active layers in order, without the
/// names and ids the UI uses. Inactive layers are left out so toggling one on or off an
/// already-neutral recipe does not invalidate the cache.
#[derive(Debug, Clone, PartialEq)]
struct LocalKey(Vec<MaskLayer>);

// Recipes are validated before they reach the cache and hold only finite numbers, for which
// `==` is reflexive.
impl Eq for LocalKey {}

impl LocalKey {
    fn from_local(local: &LocalAdjustments) -> Self {
        Self(
            local
                .layers
                .iter()
                .filter(|layer| layer.is_active())
                .map(|layer| MaskLayer {
                    refine: Default::default(),
                    id: 0,
                    name: String::new(),
                    ..layer.clone()
                })
                .collect(),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenderingProfileKey {
    Neutral,
    Standard { process_version: u16 },
    Matched { process_version: u16 },
}

impl From<RenderingProfileSelection> for RenderingProfileKey {
    fn from(value: RenderingProfileSelection) -> Self {
        match value {
            RenderingProfileSelection::RohditorNeutral => Self::Neutral,
            RenderingProfileSelection::RohditorStandard { process_version } => {
                Self::Standard { process_version }
            }
            RenderingProfileSelection::RohditorMatched { process_version } => {
                Self::Matched { process_version }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PreviewCacheHits {
    pub decoded: bool,
    pub reconstructed: bool,
    pub demosaiced: bool,
    pub adjusted: bool,
}

#[derive(Debug)]
struct DecodedEntry {
    key: DecodedRawKey,
    frame: Arc<RawFrame>,
}

#[derive(Debug)]
struct ReconstructedEntry {
    key: ReconstructedCameraRgbKey,
    preview: ReconstructedPreview,
}

#[derive(Debug)]
struct LocalDetailEntry {
    key: ReconstructedCameraRgbKey,
    preview: ReconstructedPreview,
}

#[derive(Debug)]
struct DemosaicedEntry {
    key: DemosaicedBaseKey,
    base: DemosaicedBase,
}

#[derive(Debug)]
pub struct AdjustedPreviewEntry {
    key: AdjustedPreviewKey,
    pub image: DisplayRgbImage<u8>,
    pub memory: MemoryEstimate,
    pub output_gamut_diagnostics: GamutMappingDiagnostics,
}

/// The levels a lane keeps of its own: what depends on the lane's recipe.
#[derive(Debug, Default)]
struct LaneLevels {
    reconstructed: Option<ReconstructedEntry>,
    demosaiced: Option<DemosaicedEntry>,
    adjusted: Option<AdjustedPreviewEntry>,
}

/// Bounded one-document preview cache with deterministic cascading eviction.
/// Each conceptual level retains at most one value per lane.
///
/// The decoded frame, the spatial source, the local detail copies and the
/// workspace belong to the document. The reconstructed, demosaiced and adjusted
/// levels exist once for the edited lane and once for the comparison lane, so
/// rendering the before never evicts the edit's levels (or the other way
/// round). A lookup tries the lane's own level first and then the other
/// lane's: when both renders need the same reconstruction, base or picture, it
/// is computed once. A level is only ever stored in the lane that built it.
#[derive(Debug, Default)]
pub struct PreviewCache {
    spatial: spatial::SpatialCache,
    decoded: Option<DecodedEntry>,
    /// Reconstructions of the copies mask layers blend in, so changing one layer's detail
    /// sliders leaves the others' work alone. See [`Self::insert_local_detail`] for the bound.
    local_detail: Vec<LocalDetailEntry>,
    /// Indexed by [`PreviewLane::index`].
    lanes: [LaneLevels; 2],
    workspace: CpuPreviewWorkspace,
}

/// The lanes to look in for the levels of `lane`: its own first, then the other's.
const fn lookup_order(lane: PreviewLane) -> [usize; 2] {
    let own = lane.index();
    [own, 1 - own]
}

impl PreviewCache {
    pub fn configure_capture_device(
        &mut self,
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) {
        self.spatial
            .configure(adapter, device, queue, target_format);
    }
    pub fn capture_recovery(&self) -> Option<&str> {
        self.spatial.recovery.as_deref()
    }
    /// Install the current decoded source key and evict every level of the
    /// keys' lane whose explicit key no longer matches. The hits include the
    /// levels of the other lane that the request can reuse.
    pub fn prepare(&mut self, keys: &PreviewCacheKeys, frame: &Arc<RawFrame>) -> PreviewCacheHits {
        let decoded = self
            .decoded
            .as_ref()
            .is_some_and(|entry| entry.key == keys.decoded);
        if !decoded {
            self.spatial.clear_images();
            self.decoded = Some(DecodedEntry {
                key: keys.decoded.clone(),
                frame: Arc::clone(frame),
            });
            self.local_detail.clear();
            self.lanes = Default::default();
        }

        let hits = PreviewCacheHits {
            decoded,
            reconstructed: self.reconstructed(keys).is_some(),
            demosaiced: self.demosaiced(keys).is_some(),
            adjusted: self.adjusted(keys).is_some(),
        };

        // Each level's key contains the key of the level above, so a level
        // that no longer matches takes everything below it along.
        let own = &mut self.lanes[keys.lane.index()];
        if own
            .reconstructed
            .as_ref()
            .is_some_and(|entry| entry.key != keys.reconstructed)
        {
            *own = LaneLevels::default();
        }
        if own
            .demosaiced
            .as_ref()
            .is_some_and(|entry| entry.key != keys.demosaiced)
        {
            own.demosaiced = None;
            own.adjusted = None;
        }
        if own
            .adjusted
            .as_ref()
            .is_some_and(|entry| entry.key != keys.adjusted)
        {
            own.adjusted = None;
        }
        hits
    }

    /// Drop the levels of `lane`, for instance when a comparison ends. The
    /// other lane's levels, and the document's shared work, stay.
    pub fn release_lane(&mut self, lane: PreviewLane) {
        self.lanes[lane.index()] = LaneLevels::default();
    }

    /// Whether a finished neural camera source matches `key`.
    pub fn has_neural(&self, key: &NeuralKey) -> bool {
        self.spatial.has_neural(key)
    }

    /// Keep a neural camera source finished in the background. It is dropped
    /// (returning `false`) when the cache has moved on to another decoded
    /// frame meanwhile.
    pub fn install_neural(
        &mut self,
        keys: &PreviewCacheKeys,
        key: NeuralKey,
        source: rohditor_core::DemosaicedCameraSource,
    ) -> bool {
        let current = self
            .decoded
            .as_ref()
            .is_some_and(|entry| entry.key == keys.decoded);
        if current {
            self.spatial.install_neural(key, source);
        }
        current
    }

    pub fn reconstructed(&self, keys: &PreviewCacheKeys) -> Option<&ReconstructedPreview> {
        lookup_order(keys.lane).into_iter().find_map(|lane| {
            self.lanes[lane]
                .reconstructed
                .as_ref()
                .filter(|entry| entry.key == keys.reconstructed)
                .map(|entry| &entry.preview)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare_spatial(
        &mut self,
        pipeline: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        prefer_gpu: bool,
        cancellation: &rohditor_core::CancellationToken,
    ) -> Result<ReconstructedPreview, rohditor_core::PipelineError> {
        self.workspace = CpuPreviewWorkspace::default();
        let retained = self
            .resident_bytes()
            .saturating_sub(self.spatial.resident_bytes());
        self.spatial.prepare(
            pipeline,
            frame,
            recipe,
            options,
            keys,
            prefer_gpu,
            retained,
            cancellation,
        )
    }

    pub fn prepare_gpu_spatial(
        &mut self,
        pipeline: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        cancellation: &rohditor_core::CancellationToken,
    ) -> Result<
        (
            rohditor_gpu::GpuSpatialPreview,
            rohditor_gpu::SpatialMetrics,
        ),
        rohditor_gpu::GpuPreviewError,
    > {
        self.workspace = CpuPreviewWorkspace::default();
        self.local_detail.clear();
        self.lanes = Default::default();
        self.spatial
            .prepare_gpu(pipeline, frame, recipe, options, keys, cancellation)
    }

    pub fn prepare_gpu_full(
        &mut self,
        pipeline: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        cancellation: &rohditor_core::CancellationToken,
    ) -> Result<
        (
            rohditor_gpu::GpuSpatialFullSource,
            rohditor_gpu::SpatialMetrics,
        ),
        rohditor_gpu::GpuPreviewError,
    > {
        self.workspace = CpuPreviewWorkspace::default();
        self.local_detail.clear();
        self.lanes = Default::default();
        self.spatial
            .prepare_gpu_full(pipeline, frame, recipe, options, keys, cancellation)
    }

    pub fn render_gpu_full(
        &mut self,
        source: &rohditor_gpu::GpuSpatialFullSource,
        recipe: &EditRecipe,
        output_policy: rohditor_core::OutputPolicy,
        cancellation: &rohditor_core::CancellationToken,
    ) -> Result<rohditor_gpu::GpuPreviewFrame, rohditor_gpu::GpuPreviewError> {
        self.spatial
            .render_gpu_full(source, recipe, output_policy, cancellation)
    }

    pub fn select_cpu(&mut self) {
        self.spatial.release_gpu_images();
    }

    pub fn insert_reconstructed(&mut self, keys: &PreviewCacheKeys, preview: ReconstructedPreview) {
        self.lanes[keys.lane.index()] = LaneLevels {
            reconstructed: Some(ReconstructedEntry {
                key: keys.reconstructed.clone(),
                preview,
            }),
            ..LaneLevels::default()
        };
    }

    /// The reconstruction of a local detail copy; `keys` are those of its variant recipe.
    pub fn local_detail(&self, keys: &PreviewCacheKeys) -> Option<&ReconstructedPreview> {
        self.local_detail
            .iter()
            .find(|entry| entry.key == keys.reconstructed)
            .map(|entry| &entry.preview)
    }

    /// Develops a local detail copy from the retained camera source when there is one. Leaves
    /// the cached capture of the global settings in place.
    pub fn prepare_local_detail(
        &self,
        pipeline: &CpuPipeline,
        frame: &RawFrame,
        variant: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        cancellation: &rohditor_core::CancellationToken,
    ) -> Result<ReconstructedPreview, rohditor_core::PipelineError> {
        self.spatial
            .prepare_local_detail(pipeline, frame, variant, options, keys, cancellation)
    }

    /// Keeps one copy more than a recipe can use, so switching a layer off and on again is
    /// instant. To stay within that, the oldest copy that `needed` doesn't name is evicted: a
    /// slider drag on one layer must not push out the copy of another.
    pub fn insert_local_detail(
        &mut self,
        keys: &PreviewCacheKeys,
        preview: ReconstructedPreview,
        needed: &[PreviewCacheKeys],
    ) {
        if self.local_detail.len() > MAX_LOCAL_DETAIL_VARIANTS
            && let Some(unused) = self
                .local_detail
                .iter()
                .position(|entry| !needed.iter().any(|keys| keys.reconstructed == entry.key))
        {
            self.local_detail.remove(unused);
        }
        self.local_detail.push(LocalDetailEntry {
            key: keys.reconstructed.clone(),
            preview,
        });
    }

    pub fn demosaiced(&self, keys: &PreviewCacheKeys) -> Option<&DemosaicedBase> {
        self.demosaiced_entry(keys).map(|entry| &entry.base)
    }

    fn demosaiced_entry(&self, keys: &PreviewCacheKeys) -> Option<&DemosaicedEntry> {
        lookup_order(keys.lane).into_iter().find_map(|lane| {
            self.lanes[lane]
                .demosaiced
                .as_ref()
                .filter(|entry| entry.key == keys.demosaiced)
        })
    }

    pub fn insert_demosaiced(&mut self, keys: &PreviewCacheKeys, base: DemosaicedBase) {
        let own = &mut self.lanes[keys.lane.index()];
        own.demosaiced = Some(DemosaicedEntry {
            key: keys.demosaiced.clone(),
            base,
        });
        own.adjusted = None;
    }

    pub fn adjusted(&self, keys: &PreviewCacheKeys) -> Option<&AdjustedPreviewEntry> {
        lookup_order(keys.lane).into_iter().find_map(|lane| {
            self.lanes[lane]
                .adjusted
                .as_ref()
                .filter(|entry| entry.key == keys.adjusted)
        })
    }

    pub fn insert_adjusted(
        &mut self,
        keys: &PreviewCacheKeys,
        image: DisplayRgbImage<u8>,
        memory: MemoryEstimate,
        output_gamut_diagnostics: GamutMappingDiagnostics,
    ) {
        self.lanes[keys.lane.index()].adjusted = Some(AdjustedPreviewEntry {
            key: keys.adjusted.clone(),
            image,
            memory,
            output_gamut_diagnostics,
        });
    }

    pub fn base_and_workspace(
        &mut self,
        keys: &PreviewCacheKeys,
    ) -> Option<(&DemosaicedBase, &mut CpuPreviewWorkspace)> {
        let Self {
            lanes, workspace, ..
        } = self;
        lookup_order(keys.lane)
            .into_iter()
            .find_map(|lane| {
                lanes[lane]
                    .demosaiced
                    .as_ref()
                    .filter(|entry| entry.key == keys.demosaiced)
                    .map(|entry| &entry.base)
            })
            .map(|base| (base, workspace))
    }

    pub fn workspace_reusable(&self, keys: &PreviewCacheKeys) -> bool {
        self.demosaiced(keys)
            .is_some_and(|base| self.workspace.can_reuse(base))
    }

    pub fn clear_document(&mut self, document_id: u64) {
        if self
            .decoded
            .as_ref()
            .is_some_and(|entry| entry.key.document_id == document_id)
        {
            let mut spatial = std::mem::take(&mut self.spatial);
            spatial.clear_images();
            *self = Self {
                spatial,
                ..Self::default()
            };
        }
    }

    /// Deterministic total of retained CPU image buffers. This is deliberately
    /// distinct from process RSS and may count a decoded `Arc` also held by UI.
    pub fn resident_bytes(&self) -> usize {
        let decoded = self.decoded.as_ref().map_or(0, |entry| {
            entry.frame.mosaic.len().saturating_mul(size_of::<u16>())
        });
        let local_detail = self.local_detail.iter().fold(0, |bytes: usize, entry| {
            bytes.saturating_add(entry.preview.buffer_bytes())
        });
        let lanes = self.lanes.iter().fold(0, |bytes: usize, lane| {
            let reconstructed = lane
                .reconstructed
                .as_ref()
                .map_or(0, |entry| entry.preview.buffer_bytes());
            let demosaiced = lane
                .demosaiced
                .as_ref()
                .map_or(0, |entry| entry.base.buffer_bytes());
            let adjusted = lane
                .adjusted
                .as_ref()
                .map_or(0, |entry| entry.image.data().len());
            bytes
                .saturating_add(reconstructed)
                .saturating_add(demosaiced)
                .saturating_add(adjusted)
        });
        decoded
            .saturating_add(self.spatial.resident_bytes())
            .saturating_add(local_detail)
            .saturating_add(lanes)
            .saturating_add(self.workspace.buffer_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rohditor_camera_profile::{CalibrationIlluminant, MatrixCalibration, MatrixCameraProfile};
    use rohditor_image::{BayerPattern, Orientation};
    use rohditor_raw::{
        CaptureMetadata, CfaPattern, LevelPattern, PhotometricInterpretation, RawFileInfo,
    };

    #[test]
    fn spatial_cache_reuses_demosaic_capture_and_recomputes_after_eviction() {
        let mut frame = frame();
        frame.info.color_matrices = vec![rohditor_raw::CameraColorMatrix {
            illuminant: "D65".into(),
            values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            origin: rohditor_raw::CameraMatrixOrigin::DecoderDatabase,
        }];
        let frame = Arc::new(frame);
        let pipeline = CpuPipeline::default();
        let token = rohditor_core::CancellationToken::new();
        let mut recipe = EditRecipe::default();
        recipe.capture_sharpening.enabled = true;
        let mut options = PreviewOptions::default();
        let mut cache = PreviewCache::default();
        let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
        cache.prepare(&keys, &frame);
        let first = cache
            .prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token)
            .expect("initial spatial source");
        assert!(!first.timings().demosaic.is_zero());
        recipe.capture_sharpening.amount = 0.8;
        let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
        cache.prepare(&keys, &frame);
        let changed = cache
            .prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token)
            .expect("capture edit");
        assert!(changed.timings().demosaic.is_zero());
        assert!(!changed.timings().capture_sharpening.is_zero());
        options.max_long_edge = 3;
        let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
        cache.prepare(&keys, &frame);
        let reduced = cache
            .prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token)
            .expect("reduction edit");
        assert!(reduced.timings().demosaic.is_zero());
        assert!(reduced.timings().capture_sharpening.is_zero());
        recipe.optics.distortion = !recipe.optics.distortion;
        let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
        cache.prepare(&keys, &frame);
        let optics_only = cache
            .prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token)
            .expect("optics-only edit");
        assert!(optics_only.timings().demosaic.is_zero());
        assert!(optics_only.timings().capture_sharpening.is_zero());
        cache.clear_document(1);
        cache.prepare(&keys, &frame);
        let rebuilt = cache
            .prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token)
            .expect("evicted source");
        assert!(!rebuilt.timings().demosaic.is_zero());
        assert_eq!(rebuilt.image().data(), reduced.image().data());
        recipe.color.white_balance = WhiteBalance::ManualMultipliers {
            red: 1.6,
            green: 1.0,
            blue: 1.3,
        };
        let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
        cache.prepare(&keys, &frame);
        let changed = cache
            .prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token)
            .expect("Clip WB change");
        assert!(!changed.timings().demosaic.is_zero());
        assert!(changed.matches_highlight_recipe(&recipe));
        let keys = PreviewCacheKeys::new(2, &frame, &recipe, options);
        cache.prepare(&keys, &frame);
        token.cancel();
        assert!(matches!(
            cache.prepare_spatial(&pipeline, &frame, &recipe, options, &keys, false, &token),
            Err(rohditor_core::PipelineError::Cancelled)
        ));
    }

    #[test]
    fn presence_invalidates_only_adjusted_output() {
        let frame = frame();
        let recipe = EditRecipe::default();
        let options = PreviewOptions::default();
        let original = PreviewCacheKeys::new(1, &frame, &recipe, options);
        for index in 0..3 {
            let mut changed = recipe.clone();
            match index {
                0 => changed.presence.texture = 0.5,
                1 => changed.presence.clarity = 0.5,
                _ => changed.presence.dehaze = 0.5,
            }
            let keys = PreviewCacheKeys::new(1, &frame, &changed, options);
            assert_eq!(keys.decoded, original.decoded);
            assert_eq!(keys.reconstructed, original.reconstructed);
            assert_eq!(keys.demosaiced, original.demosaiced);
            assert_ne!(keys.adjusted, original.adjusted);
        }
    }

    #[test]
    fn hsl_and_grading_invalidate_only_adjusted_output() {
        let frame = frame();
        let recipe = EditRecipe::default();
        let options = PreviewOptions::default();
        let original = PreviewCacheKeys::new(1, &frame, &recipe, options);
        for index in 0..33 {
            let mut changed = recipe.clone();
            match index {
                0..24 => {
                    let band = &mut changed.color.hsl.channels[index / 3];
                    match index % 3 {
                        0 => band.hue = 0.5,
                        1 => band.saturation = 0.5,
                        _ => band.luminance = 0.5,
                    }
                }
                24..27 => changed.color.grading.shadows[index - 24] = 0.5,
                27..30 => changed.color.grading.midtones[index - 27] = 0.5,
                _ => changed.color.grading.highlights[index - 30] = 0.5,
            }
            let keys = PreviewCacheKeys::new(1, &frame, &changed, options);
            assert_eq!(keys.decoded, original.decoded);
            assert_eq!(keys.reconstructed, original.reconstructed);
            assert_eq!(keys.demosaiced, original.demosaiced);
            assert_ne!(keys.adjusted, original.adjusted);
        }
    }

    #[test]
    fn capture_settings_invalidate_reconstruction_and_downstream_but_retain_raw() {
        let frame = frame();
        let options = PreviewOptions::default();
        let mut recipe = EditRecipe::default();
        let off = PreviewCacheKeys::new(1, &frame, &recipe, options);
        recipe.capture_sharpening.radius = 0.8;
        assert_eq!(off, PreviewCacheKeys::new(1, &frame, &recipe, options));
        recipe.capture_sharpening.enabled = true;
        let on = PreviewCacheKeys::new(1, &frame, &recipe, options);
        assert_eq!(off.decoded, on.decoded);
        assert_ne!(off.reconstructed, on.reconstructed);
        for field in 0..3 {
            let mut changed = recipe.clone();
            match field {
                0 => changed.capture_sharpening.amount = 0.7,
                1 => changed.capture_sharpening.radius = 0.9,
                _ => changed.capture_sharpening.noise_protection = 0.8,
            }
            let keys = PreviewCacheKeys::new(1, &frame, &changed, options);
            assert_eq!(keys.decoded, on.decoded);
            assert_ne!(keys.reconstructed, on.reconstructed);
            assert_ne!(keys.demosaiced, on.demosaiced);
            assert_ne!(keys.adjusted, on.adjusted);
        }
        recipe.light.exposure_ev = 1.0;
        let creative = PreviewCacheKeys::new(1, &frame, &recipe, options);
        assert_eq!(creative.reconstructed, on.reconstructed);
        assert_eq!(creative.demosaiced, on.demosaiced);
        assert_ne!(creative.adjusted, on.adjusted);
    }

    #[test]
    fn noise_reduction_invalidates_reconstruction_and_downstream_but_retain_raw() {
        let frame = frame();
        let options = PreviewOptions::default();
        let mut recipe = EditRecipe::default();
        let off = PreviewCacheKeys::new(1, &frame, &recipe, options);
        let on = {
            recipe.noise_reduction.chroma = 0.4;
            PreviewCacheKeys::new(1, &frame, &recipe, options)
        };
        assert_eq!(off.decoded, on.decoded);
        assert_ne!(off.reconstructed, on.reconstructed);
        assert_ne!(off.demosaiced, on.demosaiced);
        assert_ne!(off.adjusted, on.adjusted);
        recipe.noise_reduction.chroma = 0.6;
        let stronger = PreviewCacheKeys::new(1, &frame, &recipe, options);
        assert_ne!(on.reconstructed, stronger.reconstructed);
        // The texture setting only matters while luminance reduction is on.
        recipe.noise_reduction.luminance_detail = 0.9;
        let parked = PreviewCacheKeys::new(1, &frame, &recipe, options);
        assert_eq!(stronger.reconstructed, parked.reconstructed);
        recipe.noise_reduction.luminance = 0.3;
        let luminance = PreviewCacheKeys::new(1, &frame, &recipe, options);
        assert_ne!(parked.reconstructed, luminance.reconstructed);
        recipe.noise_reduction.luminance_detail = 0.2;
        let texture = PreviewCacheKeys::new(1, &frame, &recipe, options);
        assert_ne!(luminance.reconstructed, texture.reconstructed);
        recipe.noise_reduction.luminance = 0.0;
        recipe.noise_reduction.luminance_detail = 0.5;
        // Downstream-only edits keep the captured source.
        recipe.light.exposure_ev = 1.0;
        let creative = PreviewCacheKeys::new(1, &frame, &recipe, options);
        assert_eq!(creative.reconstructed, stronger.reconstructed);
        assert_eq!(creative.demosaiced, stronger.demosaiced);
        assert_ne!(creative.adjusted, stronger.adjusted);
    }

    #[test]
    fn false_color_invalidates_reconstruction_and_downstream_but_retains_raw() {
        let frame = frame();
        let options = PreviewOptions::default();
        let mut recipe = EditRecipe::default();
        let off = PreviewCacheKeys::new(1, &frame, &recipe, options);
        recipe.false_color.steps = 2;
        let on = PreviewCacheKeys::new(1, &frame, &recipe, options);
        assert_eq!(off.decoded, on.decoded);
        assert_ne!(off.reconstructed, on.reconstructed);
        assert_ne!(off.demosaiced, on.demosaiced);
        assert_ne!(off.adjusted, on.adjusted);
        recipe.false_color.steps = 3;
        let more = PreviewCacheKeys::new(1, &frame, &recipe, options);
        assert_ne!(on.reconstructed, more.reconstructed);
        // Downstream-only edits keep the captured source.
        recipe.light.exposure_ev = 1.0;
        let creative = PreviewCacheKeys::new(1, &frame, &recipe, options);
        assert_eq!(creative.reconstructed, more.reconstructed);
        assert_eq!(creative.demosaiced, more.demosaiced);
        assert_ne!(creative.adjusted, more.adjusted);
    }

    #[test]
    fn noise_reduction_recomputes_only_the_detail_stage() {
        let mut frame = frame();
        frame.info.color_matrices = vec![rohditor_raw::CameraColorMatrix {
            illuminant: "D65".into(),
            values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            origin: rohditor_raw::CameraMatrixOrigin::DecoderDatabase,
        }];
        let frame = Arc::new(frame);
        let pipeline = CpuPipeline::default();
        let token = rohditor_core::CancellationToken::new();
        let options = PreviewOptions::default();
        let mut cache = PreviewCache::default();
        let mut recipe = EditRecipe::default();
        let prepare = |recipe: &EditRecipe, cache: &mut PreviewCache| {
            let keys = PreviewCacheKeys::new(1, &frame, recipe, options);
            cache.prepare(&keys, &frame);
            cache
                .prepare_spatial(&pipeline, &frame, recipe, options, &keys, false, &token)
                .expect("spatial source")
        };
        let off = prepare(&recipe, &mut cache);
        assert!(off.timings().chroma_noise_reduction.is_zero());
        assert!(off.timings().luminance_noise_reduction.is_zero());
        recipe.noise_reduction.chroma = 0.5;
        let on = prepare(&recipe, &mut cache);
        assert!(on.timings().demosaic.is_zero(), "demosaic is reused");
        assert!(!on.timings().chroma_noise_reduction.is_zero(), "NR ran");
        assert!(on.detail().is_some_and(|d| d.noise_reduction.is_some()));
        // Same settings again, and a downstream edit: the captured source stays.
        recipe.light.exposure_ev = 0.5;
        let creative = prepare(&recipe, &mut cache);
        assert!(creative.timings().demosaic.is_zero());
        assert!(creative.timings().chroma_noise_reduction.is_zero());
        recipe.noise_reduction.chroma = 0.7;
        let stronger = prepare(&recipe, &mut cache);
        assert!(!stronger.timings().chroma_noise_reduction.is_zero());
        // Luminance reduction joins the same cached stage.
        recipe.noise_reduction.luminance = 0.4;
        let luminance = prepare(&recipe, &mut cache);
        assert!(luminance.timings().demosaic.is_zero(), "demosaic is reused");
        assert!(
            luminance
                .detail()
                .and_then(|d| d.noise_reduction)
                .is_some_and(|n| n.luminance == 0.4)
        );
        // False colour runs first in the same stage and is reused like the rest.
        recipe.false_color.steps = 2;
        let false_color = prepare(&recipe, &mut cache);
        assert!(
            false_color.timings().demosaic.is_zero(),
            "demosaic is reused"
        );
        assert!(
            !false_color.timings().false_color.is_zero(),
            "false colour ran"
        );
        assert!(
            false_color
                .detail()
                .is_some_and(|d| d.false_color.is_some())
        );
        recipe.light.exposure_ev = 0.25;
        let creative = prepare(&recipe, &mut cache);
        assert!(creative.timings().false_color.is_zero());
        // Defringe runs after optics: it re-runs alone, on the cached capture.
        recipe.defringe.purple_amount = 0.5;
        let defringe = prepare(&recipe, &mut cache);
        assert!(defringe.timings().demosaic.is_zero(), "demosaic is reused");
        assert!(
            defringe.timings().false_color.is_zero(),
            "capture is reused"
        );
        assert!(!defringe.timings().defringe.is_zero(), "defringe ran");
        recipe.defringe.purple_amount = 0.9;
        let stronger = prepare(&recipe, &mut cache);
        assert!(
            stronger.timings().false_color.is_zero(),
            "capture is reused"
        );
        assert!(!stronger.timings().defringe.is_zero());
    }

    #[test]
    fn defringe_invalidates_the_reconstruction_but_not_the_captured_detail() {
        let frame = frame();
        let options = PreviewOptions::default();
        let mut recipe = EditRecipe::default();
        let off = PreviewCacheKeys::new(1, &frame, &recipe, options);
        recipe.defringe.green_amount = 0.4;
        let on = PreviewCacheKeys::new(1, &frame, &recipe, options);
        assert_eq!(off.decoded, on.decoded);
        assert_ne!(off.reconstructed, on.reconstructed);
        assert_ne!(off.demosaiced, on.demosaiced);
        assert_ne!(off.adjusted, on.adjusted);
        // The capture cache is keyed on the detail steps alone.
        assert_eq!(off.reconstructed.detail, on.reconstructed.detail);
        // The parked range of a colour that is off does not matter...
        recipe.defringe.purple_hue = [100.0, 150.0];
        let parked = PreviewCacheKeys::new(1, &frame, &recipe, options);
        assert_eq!(on.reconstructed, parked.reconstructed);
        // ...but an active colour's range does.
        recipe.defringe.green_hue = [100.0, 150.0];
        let moved = PreviewCacheKeys::new(1, &frame, &recipe, options);
        assert_ne!(on.reconstructed, moved.reconstructed);
    }

    pub(super) fn frame() -> RawFrame {
        RawFrame {
            info: RawFileInfo {
                format: "fixture".to_owned(),
                make: "Rohditor".to_owned(),
                model: "cache fixture".to_owned(),
                clean_make: "Rohditor".to_owned(),
                clean_model: "cache fixture".to_owned(),
                source_size_bytes: 0,
                source_identity: None,
                width: 2,
                height: 2,
                components_per_pixel: 1,
                source_bits_per_sample: Some(12),
                decoded_bits_per_sample: 16,
                compression: None,
                active_area: None,
                crop_area: None,
                photometric_interpretation: PhotometricInterpretation::Cfa {
                    pattern: CfaPattern {
                        name: BayerPattern::Rggb.name().to_owned(),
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
                white_levels: vec![1.0; 4],
                as_shot_white_balance: [Some(2.0), Some(1.0), Some(1.5), None],
                xyz_to_camera: [[0.0; 3]; 4],
                color_matrices: Vec::new(),
                orientation: Orientation::Normal,
                capture: CaptureMetadata::default(),
                embedded_preview: None,
            },
            row_stride: 2,
            mosaic: Arc::from([0_u16, 0, 0, 0]),
        }
    }

    fn keys(recipe: &EditRecipe) -> PreviewCacheKeys {
        PreviewCacheKeys::new(7, &frame(), recipe, PreviewOptions::default())
    }

    fn keys_with_output_policy(
        recipe: &EditRecipe,
        output_policy: OutputPolicy,
    ) -> PreviewCacheKeys {
        let mut options = PreviewOptions::default();
        options.render.output_policy = output_policy;
        PreviewCacheKeys::new(7, &frame(), recipe, options)
    }

    #[test]
    fn highlight_cache_key_tracks_only_the_dependencies_of_reconstruction() {
        let mut off = EditRecipe::default();
        off.raw.highlights.method = HighlightMethod::Off;
        let mut off_wb = off.clone();
        off_wb.color.white_balance = WhiteBalance::ManualMultipliers {
            red: 1.2,
            green: 1.0,
            blue: 0.8,
        };
        let off_keys = keys(&off);
        let off_wb_keys = keys(&off_wb);
        assert_eq!(off_keys.reconstructed, off_wb_keys.reconstructed);
        assert_ne!(off_keys.demosaiced, off_wb_keys.demosaiced);

        let mut off_threshold = off.clone();
        off_threshold.raw.highlights.clip.threshold = 1.25;
        assert_eq!(off_keys.reconstructed, keys(&off_threshold).reconstructed);

        let mut clip = off.clone();
        clip.raw.highlights.method = HighlightMethod::Clip;
        let clip_keys = keys(&clip);
        assert_ne!(off_keys.reconstructed, clip_keys.reconstructed);

        let same_clip_keys = keys(&clip);
        assert_eq!(clip_keys.reconstructed, same_clip_keys.reconstructed);

        let mut clip_wb = clip.clone();
        clip_wb.color.white_balance = off_wb.color.white_balance;
        assert_ne!(clip_keys.reconstructed, keys(&clip_wb).reconstructed);

        let mut clip_threshold = clip.clone();
        clip_threshold.raw.highlights.clip.threshold = 1.25;
        assert_ne!(clip_keys.reconstructed, keys(&clip_threshold).reconstructed);

        let mut opposed = off.clone();
        opposed.raw.highlights.method = HighlightMethod::Opposed;
        let opposed_keys = keys(&opposed);
        assert_ne!(clip_keys.reconstructed, opposed_keys.reconstructed);
        assert_ne!(off_keys.reconstructed, opposed_keys.reconstructed);
        assert_eq!(opposed_keys.reconstructed, keys(&opposed).reconstructed);
        assert_eq!(
            opposed_keys.reconstructed,
            keys(&{
                let mut changed_wb = opposed.clone();
                changed_wb.color.white_balance = off_wb.color.white_balance;
                changed_wb
            })
            .reconstructed
        );
        let mut opposed_threshold = opposed;
        opposed_threshold.raw.highlights.opposed.detection_threshold = 1.25;
        assert_ne!(
            opposed_keys.reconstructed,
            keys(&opposed_threshold).reconstructed
        );
    }

    #[test]
    fn rendering_profile_invalidates_only_adjusted_pixels_and_keys_process_version() {
        let standard = EditRecipe::default();
        let mut neutral = standard.clone();
        neutral.rendering.profile = RenderingProfileSelection::RohditorNeutral;

        let standard_keys = keys(&standard);
        let neutral_keys = keys(&neutral);
        assert_eq!(standard_keys.decoded, neutral_keys.decoded);
        assert_eq!(standard_keys.reconstructed, neutral_keys.reconstructed);
        assert_eq!(standard_keys.demosaiced, neutral_keys.demosaiced);
        assert_ne!(standard_keys.adjusted, neutral_keys.adjusted);

        let mut future_process = standard;
        future_process.rendering.profile = RenderingProfileSelection::RohditorStandard {
            process_version: rohditor_edit::ROHDITOR_STANDARD_PROCESS_VERSION + 1,
        };
        assert_ne!(
            standard_keys.adjusted,
            keys(&future_process).adjusted,
            "pixel-producing process versions must not share adjusted cache entries"
        );
    }

    #[test]
    fn fitted_camera_look_invalidates_adjusted_pixels_only_for_the_matched_profile() {
        let mut matched = EditRecipe::default();
        matched.rendering.profile = RenderingProfileSelection::MATCHED;
        let unfitted = keys(&matched);

        let mut fitted = matched.clone();
        fitted.rendering.camera_tone = Some(rohditor_edit::CameraTone {
            knots: vec![[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]],
        });
        let fitted_keys = keys(&fitted);
        assert_eq!(unfitted.demosaiced, fitted_keys.demosaiced);
        assert_ne!(unfitted.adjusted, fitted_keys.adjusted);

        let mut colored = fitted.clone();
        colored.rendering.camera_chroma = Some(rohditor_edit::CameraChroma {
            gains: [1.2; rohditor_edit::CAMERA_CHROMA_KNOTS],
        });
        assert_ne!(fitted_keys.adjusted, keys(&colored).adjusted);

        // Standard ignores a stored look, so it must keep sharing its entry.
        let mut standard = colored.clone();
        standard.rendering.profile = RenderingProfileSelection::STANDARD;
        assert_eq!(
            keys(&standard).adjusted,
            keys(&EditRecipe::default()).adjusted
        );
    }

    #[test]
    fn output_gamut_policy_invalidates_only_adjusted_pixels_and_keys_version() {
        let recipe = EditRecipe::default();
        let clip = keys_with_output_policy(&recipe, OutputPolicy::ClipToSrgb);
        let compressed = keys_with_output_policy(&recipe, OutputPolicy::ChromaCompressToSrgb);
        assert_eq!(clip.decoded, compressed.decoded);
        assert_eq!(clip.reconstructed, compressed.reconstructed);
        assert_eq!(clip.demosaiced, compressed.demosaiced);
        assert_ne!(clip.adjusted, compressed.adjusted);
        assert_eq!(
            compressed.adjusted.output_policy_version,
            Some(rohditor_core::CHROMA_COMPRESS_ALGORITHM_VERSION)
        );
    }

    #[test]
    fn optics_cache_key_tracks_profile_plan_database_and_capture_inputs() {
        let mut recipe = EditRecipe::default();
        recipe.optics.profile = LensProfileSelection::Automatic;
        let provenance = optics_provenance(11, 22, 1.25, true);
        let base = OpticsKey::from_frame_recipe(&frame(), &recipe, Some(11), Some(&provenance));

        let mut changed_database = provenance.clone();
        changed_database.database.fingerprint = 12;
        assert_ne!(
            base,
            OpticsKey::from_frame_recipe(&frame(), &recipe, Some(12), Some(&changed_database),)
        );

        let mut changed_plan = provenance.clone();
        changed_plan.content_fingerprint = 23;
        assert_ne!(
            base,
            OpticsKey::from_frame_recipe(&frame(), &recipe, Some(11), Some(&changed_plan),)
        );

        let mut changed_flags = recipe.clone();
        changed_flags.optics.vignetting = false;
        assert_ne!(
            base,
            OpticsKey::from_frame_recipe(&frame(), &changed_flags, Some(11), Some(&provenance),)
        );

        let mut changed_capture = frame();
        changed_capture.info.capture.focal_length = Some(rohditor_raw::RationalValue {
            numerator: 35,
            denominator: 1,
        });
        assert_ne!(
            base,
            OpticsKey::from_frame_recipe(&changed_capture, &recipe, Some(11), Some(&provenance),)
        );

        let mut changed_aperture = frame();
        changed_aperture.info.capture.aperture = Some(rohditor_raw::RationalValue {
            numerator: 28,
            denominator: 10,
        });
        assert_ne!(
            base,
            OpticsKey::from_frame_recipe(&changed_aperture, &recipe, Some(11), Some(&provenance),)
        );

        let mut changed_focus = frame();
        changed_focus.info.capture.focus_distance = Some(rohditor_raw::RationalValue {
            numerator: 10,
            denominator: 1,
        });
        assert_ne!(
            base,
            OpticsKey::from_frame_recipe(&changed_focus, &recipe, Some(11), Some(&provenance),)
        );

        let mut changed_scale = provenance.clone();
        changed_scale.scale = 1.5;
        assert_ne!(
            base,
            OpticsKey::from_frame_recipe(&frame(), &recipe, Some(11), Some(&changed_scale),)
        );

        let mut changed_fallback = provenance.clone();
        changed_fallback.used_infinity_distance_fallback = false;
        assert_ne!(
            base,
            OpticsKey::from_frame_recipe(&frame(), &recipe, Some(11), Some(&changed_fallback),)
        );

        let mut changed_algorithm = base.clone();
        changed_algorithm.algorithm_version += 1;
        assert_ne!(base, changed_algorithm);

        let mut explicit = recipe;
        explicit.optics.profile = LensProfileSelection::Lensfun {
            profile_id: "lensfun:fixture:explicit".to_owned(),
        };
        assert_ne!(
            base,
            OpticsKey::from_frame_recipe(&frame(), &explicit, Some(11), Some(&provenance),)
        );
    }

    fn optics_provenance(
        database_fingerprint: u64,
        content_fingerprint: u64,
        scale: f32,
        fallback: bool,
    ) -> OpticsProvenance {
        OpticsProvenance {
            profile: LensProfileSummary {
                id: "lensfun:fixture".to_owned(),
                camera: "Camera".to_owned(),
                lens: "Lens".to_owned(),
                mount: "Mount".to_owned(),
                available: CorrectionComponents {
                    distortion: true,
                    vignetting: true,
                    chromatic_aberration: true,
                },
            },
            database: DatabaseProvenance {
                source: "fixture".to_owned(),
                snapshot: "test".to_owned(),
                fingerprint: database_fingerprint,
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
            used_infinity_distance_fallback: fallback,
            scale,
            content_fingerprint,
        }
    }

    #[test]
    fn profile_cache_dependencies_follow_the_clip_temperature_exception() {
        let first = camera_profile(0.0, 'a');
        let second = camera_profile(0.1, 'b');

        let mut automatic = EditRecipe::default();
        automatic.raw.highlights.method = HighlightMethod::Off;
        let mut selected = automatic.clone();
        selected.color.camera_profile =
            rohditor_edit::CameraProfileSelection::Matrix(first.clone());
        assert_eq!(
            keys(&automatic).reconstructed,
            keys(&selected).reconstructed,
        );
        assert_ne!(keys(&automatic).demosaiced, keys(&selected).demosaiced);

        let mut selected_other = selected.clone();
        selected_other.color.camera_profile =
            rohditor_edit::CameraProfileSelection::Matrix(second.clone());
        assert_eq!(
            keys(&selected).reconstructed,
            keys(&selected_other).reconstructed,
        );
        assert_ne!(keys(&selected).demosaiced, keys(&selected_other).demosaiced);

        automatic.raw.highlights.method = HighlightMethod::Clip;
        automatic.color.white_balance = WhiteBalance::AsShot;
        selected = automatic.clone();
        selected.color.camera_profile =
            rohditor_edit::CameraProfileSelection::Matrix(first.clone());
        selected_other = selected.clone();
        selected_other.color.camera_profile =
            rohditor_edit::CameraProfileSelection::Matrix(second.clone());
        assert_eq!(
            keys(&selected).reconstructed,
            keys(&selected_other).reconstructed,
        );

        // #67: Opposed is the only camera-native reconstruction left; the
        // former LocalRatios/Opposed loop is this direct check.
        let mut dynamic = EditRecipe::default();
        dynamic.raw.highlights.method = HighlightMethod::Opposed;
        dynamic.color.white_balance = WhiteBalance::TemperatureTint {
            temperature: 5_500.0,
            tint: 0.1,
        };
        let mut dynamic_other = dynamic.clone();
        dynamic.color.camera_profile = rohditor_edit::CameraProfileSelection::Matrix(first.clone());
        dynamic_other.color.camera_profile =
            rohditor_edit::CameraProfileSelection::Matrix(second.clone());
        assert_eq!(
            keys(&dynamic).reconstructed,
            keys(&dynamic_other).reconstructed,
            "Opposed should reuse camera-native RGB"
        );

        let mut clipped_temperature = EditRecipe::default();
        clipped_temperature.raw.highlights.method = HighlightMethod::Clip;
        clipped_temperature.color.white_balance = WhiteBalance::TemperatureTint {
            temperature: 5_500.0,
            tint: 0.1,
        };
        clipped_temperature.color.camera_profile =
            rohditor_edit::CameraProfileSelection::Matrix(first);
        let mut clipped_temperature_other = clipped_temperature.clone();
        clipped_temperature_other.color.camera_profile =
            rohditor_edit::CameraProfileSelection::Matrix(second);
        assert_ne!(
            keys(&clipped_temperature).reconstructed,
            keys(&clipped_temperature_other).reconstructed,
        );
    }

    #[test]
    fn temperature_tint_cache_keys_carry_the_conversion_version() {
        let mut recipe = EditRecipe::default();
        recipe.color.white_balance = WhiteBalance::TemperatureTint {
            temperature: 5_500.0,
            tint: 0.1,
        };
        assert!(matches!(
            keys(&recipe).demosaiced.white_balance,
            WhiteBalanceKey::TemperatureTint {
                algorithm_version: WHITE_BALANCE_ALGORITHM_VERSION,
                ..
            }
        ));
        recipe.raw.highlights.method = HighlightMethod::Clip;
        assert!(matches!(
            keys(&recipe).reconstructed.highlight,
            HighlightKey::Clip {
                white_balance_algorithm_version: WHITE_BALANCE_ALGORITHM_VERSION,
                ..
            }
        ));
    }

    fn camera_profile(matrix_offset: f32, digest: char) -> MatrixCameraProfile {
        MatrixCameraProfile {
            format_version: 1,
            source_sha256: digest.to_string().repeat(64),
            name: "Cache profile".to_owned(),
            camera_model: "Rohditor cache fixture".to_owned(),
            copyright: None,
            calibrations: vec![MatrixCalibration {
                illuminant: CalibrationIlluminant::D65,
                xyz_to_camera: [
                    [1.0 + matrix_offset, 0.0, 0.0],
                    [0.0, 1.0, 0.0],
                    [0.0, 0.0, 1.0],
                ],
                forward_camera_to_xyz_d50: None,
                hue_sat_map: None,
            }],
            look_table: None,
            tone_curve: None,
        }
    }
}
