//! The keys of the preview cache levels: what each cached value depends on.
//!
//! A level is reused only while its key is unchanged, so a key holds exactly the inputs
//! (recipe sections, algorithm versions, source identity) that change that level's pixels.
//! Parked or cosmetic settings are left out so they never invalidate the cache.

#[cfg(test)]
use rohditor_core::PluginSet;
use rohditor_core::{
    AREA_REDUCTION_ALGORITHM_VERSION, CameraProfileKey, CorrectionComponents, CpuPipeline, LutSet,
    OPPOSED_ALGORITHM_VERSION, OPTICS_ALGORITHM_VERSION, OpticsProvenance, OutputPolicy,
    PreviewOptions, RawCropPolicy, WHITE_BALANCE_ALGORITHM_VERSION, camera_profile_key,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{
    BlackAndWhiteAdjustments, CameraTone, CaptureSharpening, ChannelCurves, ClipAdjustments,
    ColorAdjustments, ColorGradingAdjustments, Defringe, DetailSettings, EditRecipe,
    EffectsAdjustments, FalseColorSuppression, GeometryAdjustments, Grain, HSL_CHANNEL_COUNT,
    HighlightAdjustments, HighlightMethod, HslAdjustments, HslChannelAdjustments, Keystone,
    LensProfileSelection, LightAdjustments, LocalAdjustments, LutLook, MaskLayer, NoiseReduction,
    NormalizedCropRect, OpposedAdjustments, OpticsAdjustments, PresenceAdjustments, RawAdjustments,
    RenderingAdjustments, RenderingProfileSelection, RetouchAdjustments, RetouchSpot, ToneCurve,
    Vignette, WhiteBalance,
};
use rohditor_image::Orientation;
use rohditor_neural::ModelId;
use rohditor_raw::{RawFrame, SourceIdentity};

use crate::document::PreviewLane;

/// Explicit keys for the preview cache levels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewCacheKeys {
    /// The lane whose levels these keys address; see [`PreviewCache`].
    pub(super) lane: PreviewLane,
    pub(super) decoded: DecodedRawKey,
    pub(super) reconstructed: ReconstructedCameraRgbKey,
    pub(super) demosaiced: DemosaicedBaseKey,
    pub(super) plugin_input: PluginInputKey,
    pub(super) adjusted: AdjustedPreviewKey,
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
        Self::new_with_optics(
            document_id,
            frame,
            recipe,
            options,
            None,
            None,
            None,
            PluginSet::default().cache_provenance(recipe),
            None,
        )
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
        let neural_model = (options.render.demosaic == DemosaicAlgorithm::Neural)
            .then(|| pipeline.neural_model_id(recipe))
            .flatten();
        let plugin_provenance = pipeline.plugins().cache_provenance(recipe);
        Self::new_with_optics(
            document_id,
            frame,
            recipe,
            options,
            database_fingerprint,
            provenance.as_ref(),
            neural_model,
            plugin_provenance,
            LutKey::of(pipeline.luts(), recipe),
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
        plugin_provenance: String,
        lut: Option<LutKey>,
    ) -> Self {
        // Every part of the recipe, by the key that holds it. The keys take the structs they read
        // apart in the same way, or hold them whole (masks and retouch spots). So a setting added to
        // the recipe does not compile before it is given a key; else the preview would keep showing
        // old pixels.
        let EditRecipe {
            // `reconstructed_key` and `demosaiced_key` read these through the whole recipe.
            raw: _,
            optics: _,
            false_color: _,
            noise_reduction: _,
            capture_sharpening: _,
            defringe: _,
            schema_version: _,
            retouch: _,
            // `options` holds what develops this recipe (`CpuPipeline::options_for`), which also
            // depends on the app's setting and the loaded model.
            demosaic: _,
            // `plugin_input_key`
            rendering,
            light,
            color,
            local,
            // `lut` and `plugin_provenance` stand for these: they know what is loaded.
            lut: _,
            plugins: _,
            // `adjusted_key`
            presence,
            effects,
            geometry,
        } = recipe;

        let decoded = decoded_key(document_id, frame);
        let optics = OpticsKey::from_frame_recipe(frame, recipe, database_fingerprint, provenance);
        let reconstructed =
            reconstructed_key(decoded.clone(), recipe, options, optics, neural_model);
        let demosaiced = demosaiced_key(reconstructed.clone(), recipe);
        let plugin_input =
            plugin_input_key(demosaiced.clone(), rendering, light, color, local, lut);
        let adjusted = adjusted_key(
            plugin_input.clone(),
            plugin_provenance,
            presence,
            effects,
            geometry,
            frame.info.orientation,
            options.render.output_policy,
        );
        Self {
            lane: PreviewLane::Edited,
            decoded,
            reconstructed,
            demosaiced,
            plugin_input,
            adjusted,
        }
    }
}

fn decoded_key(document_id: u64, frame: &RawFrame) -> DecodedRawKey {
    DecodedRawKey {
        document_id,
        source_identity: frame.info.source_identity,
        width: frame.info.width,
        height: frame.info.height,
        row_stride: frame.row_stride,
        samples: frame.mosaic.len(),
    }
}

fn reconstructed_key(
    decoded: DecodedRawKey,
    recipe: &EditRecipe,
    options: PreviewOptions,
    optics: OpticsKey,
    neural_model: Option<ModelId>,
) -> ReconstructedCameraRgbKey {
    ReconstructedCameraRgbKey {
        decoded,
        raw_crop_policy: options.render.raw_crop_policy,
        max_long_edge: options.max_long_edge,
        algorithm: options.render.demosaic,
        neural_denoise: neural_model.map(|_| recipe.noise_reduction.neural.to_bits()),
        neural_model,
        highlight: HighlightKey::from_recipe(recipe),
        optics,
        // Bump when the retained source representation changes. The GPU
        // boundary now consumes camera-native samples rather than a
        // camera-converted base.
        reconstruction_version: 8,
        resampling_version: AREA_REDUCTION_ALGORITHM_VERSION,
        detail: DetailKey::from_recipe(recipe),
        defringe: DefringeKey::from_recipe(recipe),
    }
}

fn demosaiced_key(
    reconstructed: ReconstructedCameraRgbKey,
    recipe: &EditRecipe,
) -> DemosaicedBaseKey {
    let RetouchAdjustments { spots } = &recipe.retouch;
    DemosaicedBaseKey {
        reconstructed,
        recipe_schema_version: recipe.schema_version,
        white_balance: WhiteBalanceKey::from(recipe.color.white_balance),
        camera_profile: camera_profile_key(&recipe.color.camera_profile),
        local_detail: rohditor_core::local_detail_variants(recipe)
            .into_iter()
            .map(DetailKey::from_settings)
            .collect(),
        retouch: RetouchKey {
            spots: spots.clone(),
            version: rohditor_retouch::RETOUCH_ALGORITHM_VERSION,
        },
    }
}

fn plugin_input_key(
    demosaiced: DemosaicedBaseKey,
    rendering: &RenderingAdjustments,
    light: &LightAdjustments,
    color: &ColorAdjustments,
    local: &LocalAdjustments,
    lut: Option<LutKey>,
) -> PluginInputKey {
    let LightAdjustments {
        exposure_ev,
        contrast,
        highlights,
        shadows,
        whites,
        blacks,
        tone_curve,
        channel_curves,
    } = light;
    let ColorAdjustments {
        // Both are in `demosaiced_key`.
        camera_profile: _,
        white_balance: _,
        saturation,
        vibrance,
        hsl,
        black_and_white,
        grading,
    } = color;
    let RenderingAdjustments {
        profile,
        // Read through `matched_tone`.
        camera_tone: _,
    } = rendering;
    let ToneCurve { points } = tone_curve;
    let ChannelCurves { red, green, blue } = channel_curves;
    let HslAdjustments { channels } = hsl;
    let BlackAndWhiteAdjustments { enabled, mixer } = black_and_white;
    let ColorGradingAdjustments {
        shadows: shadow_tint,
        midtones: midtone_tint,
        highlights: highlight_tint,
    } = grading;
    PluginInputKey {
        demosaiced,
        rendering_profile: RenderingProfileKey::from(*profile),
        camera_tone_bits: rendering.matched_tone().map(|tone| {
            let CameraTone { knots } = tone.as_ref();
            knots
                .iter()
                .flatten()
                .map(|value| value.to_bits())
                .collect()
        }),
        exposure_bits: exposure_ev.to_bits(),
        contrast_bits: contrast.to_bits(),
        highlights_bits: highlights.to_bits(),
        shadows_bits: shadows.to_bits(),
        whites_bits: whites.to_bits(),
        blacks_bits: blacks.to_bits(),
        tone_curve_bits: points
            .iter()
            .flatten()
            .map(|value| value.to_bits())
            .collect(),
        channel_curve_bits: [red, green, blue]
            .into_iter()
            .flat_map(|ToneCurve { points }| points)
            .flatten()
            .map(|value| value.to_bits())
            .collect(),
        saturation_bits: saturation.to_bits(),
        vibrance_bits: vibrance.to_bits(),
        hsl_bits: channels
            .iter()
            .flat_map(
                |&HslChannelAdjustments {
                     hue,
                     saturation,
                     luminance,
                 }| [hue, saturation, luminance],
            )
            .map(f32::to_bits)
            .collect(),
        black_and_white: enabled.then(|| mixer.map(f32::to_bits)),
        lut,
        local: LocalKey::from_local(local),
        grading_bits: [shadow_tint, midtone_tint, highlight_tint]
            .into_iter()
            .flatten()
            .map(|value| value.to_bits())
            .collect(),
    }
}

fn adjusted_key(
    plugin_input: PluginInputKey,
    plugin_provenance: String,
    presence: &PresenceAdjustments,
    effects: &EffectsAdjustments,
    geometry: &GeometryAdjustments,
    source_orientation: Orientation,
    output_policy: OutputPolicy,
) -> AdjustedPreviewKey {
    let PresenceAdjustments {
        texture,
        clarity,
        dehaze,
    } = presence;
    let GeometryAdjustments {
        orientation_override,
        keystone,
        straighten_degrees,
        crop,
    } = geometry;
    let Keystone {
        vertical,
        horizontal,
    } = keystone;
    AdjustedPreviewKey {
        plugin_input,
        plugin_provenance,
        presence_bits: [texture.to_bits(), clarity.to_bits(), dehaze.to_bits()],
        effects_bits: effects_bits(effects),
        orientation: orientation_override.unwrap_or(source_orientation),
        keystone_bits: [vertical.to_bits(), horizontal.to_bits()],
        straighten_bits: straighten_degrees.to_bits(),
        crop_bits: crop.map(
            |NormalizedCropRect {
                 left,
                 top,
                 right,
                 bottom,
             }| [left, top, right, bottom].map(f64::to_bits),
        ),
        output_policy,
        output_policy_version: output_policy.algorithm_version(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DecodedRawKey {
    pub(super) document_id: u64,
    pub(super) source_identity: Option<SourceIdentity>,
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) row_stride: usize,
    pub(super) samples: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReconstructedCameraRgbKey {
    pub(super) decoded: DecodedRawKey,
    pub(super) raw_crop_policy: RawCropPolicy,
    pub(super) max_long_edge: usize,
    pub(super) algorithm: DemosaicAlgorithm,
    /// The model behind [`DemosaicAlgorithm::Neural`]; `None` for classic ones.
    pub(super) neural_model: Option<ModelId>,
    /// Its denoise strength, which a neural camera source applies itself.
    pub(super) neural_denoise: Option<u32>,
    pub(super) highlight: HighlightKey,
    pub(super) optics: OpticsKey,
    pub(super) reconstruction_version: u8,
    pub(super) resampling_version: u16,
    pub(super) detail: DetailKey,
    /// Runs after optics, so it is not part of the cached capture (`detail`).
    pub(super) defringe: Option<DefringeKey>,
}

/// The LUT that is applied. One that is not loaded or has the amount 0 changes no pixel, so it has
/// no key, and loading it later makes a new one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LutKey {
    content_hash: String,
    amount_bits: u32,
}

impl LutKey {
    fn of(luts: &LutSet, recipe: &EditRecipe) -> Option<Self> {
        let (_, amount) = luts.active(recipe)?;
        let LutLook {
            // Only shown.
            name: _,
            content_hash,
            // `LutSet::active` returns it.
            amount: _,
        } = recipe.lut.as_ref()?;
        Some(Self {
            content_hash: content_hash.clone(),
            amount_bits: amount.to_bits(),
        })
    }
}

/// Settings and algorithm versions of the source-resolution detail steps.
/// Inactive steps are `None`, so their parked values never change a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DetailKey {
    /// Median passes, version.
    pub(super) false_color: Option<(u8, u16)>,
    /// Chroma strength, luminance strength and detail bits, version.
    pub(super) noise_reduction: Option<([u32; 3], u16)>,
    pub(super) capture_sharpening: Option<([u32; 3], u16)>,
}

impl DetailKey {
    fn from_recipe(recipe: &EditRecipe) -> Self {
        Self::from_settings(recipe.detail_settings())
    }

    fn from_settings(settings: DetailSettings) -> Self {
        let DetailSettings {
            false_color,
            noise_reduction,
            capture_sharpening,
        } = settings;
        let FalseColorSuppression { steps } = false_color;
        let NoiseReduction {
            chroma,
            luminance,
            luminance_detail,
            // `neural_denoise` in `reconstructed_key`.
            neural: _,
        } = noise_reduction;
        let CaptureSharpening {
            // Read through `is_active`.
            enabled: _,
            amount,
            radius,
            noise_protection,
        } = capture_sharpening;
        Self {
            false_color: false_color
                .is_active()
                .then_some((steps, rohditor_core::FALSE_COLOR_ALGORITHM_VERSION)),
            noise_reduction: noise_reduction.is_active().then_some((
                [
                    chroma.to_bits(),
                    luminance.to_bits(),
                    // Parked while luminance reduction is off.
                    if noise_reduction.luminance_active() {
                        luminance_detail.to_bits()
                    } else {
                        0
                    },
                ],
                rohditor_core::NOISE_REDUCTION_ALGORITHM_VERSION,
            )),
            capture_sharpening: capture_sharpening.is_active().then_some((
                [
                    amount.to_bits(),
                    radius.to_bits(),
                    noise_protection.to_bits(),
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
    pub(super) settings: [u32; 6],
    /// Hue is judged through the camera's color matrix.
    pub(super) camera_profile: CameraProfileKey,
    pub(super) version: u16,
}

impl DefringeKey {
    fn from_recipe(recipe: &EditRecipe) -> Option<Self> {
        let defringe = recipe.defringe;
        let Defringe {
            purple_amount,
            purple_hue,
            green_amount,
            green_hue,
        } = defringe;
        // A color that is off ignores its hue range, so park the range.
        let hue = |active: bool, range: [f32; 2]| {
            if active {
                range.map(f32::to_bits)
            } else {
                [0; 2]
            }
        };
        let (purple, green) = (
            hue(defringe.purple_active(), purple_hue),
            hue(defringe.green_active(), green_hue),
        );
        defringe.is_active().then(|| Self {
            settings: [
                purple_amount.to_bits(),
                green_amount.to_bits(),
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
pub(super) struct OpticsKey {
    pub(super) algorithm_version: u32,
    pub(super) database_fingerprint: Option<u64>,
    pub(super) plan_content_fingerprint: Option<u64>,
    pub(super) profile: OpticsProfileKey,
    pub(super) distortion: bool,
    pub(super) vignetting: bool,
    pub(super) chromatic_aberration: bool,
    pub(super) applied: CorrectionComponents,
    pub(super) automatic_scale_bits: Option<u32>,
    pub(super) used_infinity_distance_fallback: bool,
    pub(super) camera_make: String,
    pub(super) camera_model: String,
    pub(super) camera_clean_make: String,
    pub(super) camera_clean_model: String,
    pub(super) lens_make: Option<String>,
    pub(super) lens_model: Option<String>,
    pub(super) focal_length_bits: Option<u32>,
    pub(super) aperture_bits: Option<u32>,
    pub(super) focus_distance_bits: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OpticsProfileKey {
    Off,
    Automatic,
    Embedded,
    Lensfun(String),
}

impl OpticsKey {
    pub(super) fn from_frame_recipe(
        frame: &RawFrame,
        recipe: &EditRecipe,
        database_fingerprint: Option<u64>,
        provenance: Option<&OpticsProvenance>,
    ) -> Self {
        let OpticsAdjustments {
            profile,
            distortion,
            vignetting,
            chromatic_aberration,
        } = &recipe.optics;
        let profile = match profile {
            LensProfileSelection::Off => OpticsProfileKey::Off,
            LensProfileSelection::Automatic => OpticsProfileKey::Automatic,
            LensProfileSelection::Embedded => OpticsProfileKey::Embedded,
            LensProfileSelection::Lensfun { profile_id } => {
                OpticsProfileKey::Lensfun(profile_id.clone())
            }
        };
        Self {
            algorithm_version: OPTICS_ALGORITHM_VERSION,
            database_fingerprint,
            plan_content_fingerprint: provenance.map(|value| value.content_fingerprint),
            profile,
            distortion: *distortion,
            vignetting: *vignetting,
            chromatic_aberration: *chromatic_aberration,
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
pub(super) enum HighlightKey {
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
        let RawAdjustments { highlights } = recipe.raw;
        let HighlightAdjustments {
            method,
            clip: ClipAdjustments { threshold },
            opposed: OpposedAdjustments {
                detection_threshold,
            },
        } = highlights;
        match method {
            HighlightMethod::Off => Self::Off,
            HighlightMethod::Clip => Self::Clip {
                threshold_bits: threshold.to_bits(),
                white_balance: WhiteBalanceKey::from(recipe.color.white_balance),
                camera_profile: matches!(
                    recipe.color.white_balance,
                    WhiteBalance::TemperatureTint { .. }
                )
                .then(|| camera_profile_key(&recipe.color.camera_profile)),
                white_balance_algorithm_version: WHITE_BALANCE_ALGORITHM_VERSION,
            },
            HighlightMethod::Opposed => Self::Opposed {
                detection_threshold_bits: detection_threshold.to_bits(),
                algorithm_version: OPPOSED_ALGORITHM_VERSION,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DemosaicedBaseKey {
    pub(super) reconstructed: ReconstructedCameraRgbKey,
    pub(super) recipe_schema_version: u32,
    pub(super) white_balance: WhiteBalanceKey,
    pub(super) camera_profile: CameraProfileKey,
    /// The detail settings of the copies blended into this base, not the masks that blend them:
    /// editing a mask's shape keeps the base.
    pub(super) local_detail: Vec<DetailKey>,
    /// The spots are applied to the base, so the adjustments above them reuse it.
    pub(super) retouch: RetouchKey,
}

/// The retouch spots of a base and the algorithm that applied them. All spots count, also
/// invisible ones, because the pipeline checks that a base was built for exactly the recipe's
/// spots.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RetouchKey {
    pub(super) spots: Vec<RetouchSpot>,
    pub(super) version: u16,
}

// Recipes are validated before they reach the cache and hold only finite numbers, for which
// `==` is reflexive.
impl Eq for RetouchKey {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WhiteBalanceKey {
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

/// The frame before the **Plugin stage**: the base with all per-pixel global and local adjustments.
/// Nothing here says which plugins run; the level follows them itself (`PluginStageCache`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PluginInputKey {
    pub(super) demosaiced: DemosaicedBaseKey,
    pub(super) rendering_profile: RenderingProfileKey,
    /// Fitted look, present only when the Matched profile will consume it.
    pub(super) camera_tone_bits: Option<Vec<u32>>,
    pub(super) exposure_bits: u32,
    pub(super) contrast_bits: u32,
    pub(super) highlights_bits: u32,
    pub(super) shadows_bits: u32,
    pub(super) whites_bits: u32,
    pub(super) blacks_bits: u32,
    pub(super) tone_curve_bits: Vec<u32>,
    /// Red, green and blue curve points in turn.
    pub(super) channel_curve_bits: Vec<u32>,
    pub(super) saturation_bits: u32,
    pub(super) vibrance_bits: u32,
    pub(super) hsl_bits: Vec<u32>,
    /// The mixer amounts, `None` while black and white mode is off.
    pub(super) black_and_white: Option<[u32; HSL_CHANNEL_COUNT]>,
    pub(super) grading_bits: Vec<u32>,
    pub(super) lut: Option<LutKey>,
    pub(super) local: LocalKey,
}

/// The display image: everything after the per-pixel adjustments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AdjustedPreviewKey {
    pub(super) plugin_input: PluginInputKey,
    /// Enabled plugin edits and their referenced runtime generations/faults, in execution order.
    pub(super) plugin_provenance: String,
    /// Texture, clarity and dehaze.
    pub(super) presence_bits: [u32; 3],
    /// Vignette and grain; `None` when neither changes a pixel.
    pub(super) effects_bits: Option<[u32; 8]>,
    pub(super) orientation: Orientation,
    pub(super) keystone_bits: [u64; 2],
    pub(super) straighten_bits: u64,
    pub(super) crop_bits: Option<[u64; 4]>,
    pub(super) output_policy: OutputPolicy,
    pub(super) output_policy_version: Option<u16>,
}

fn effects_bits(effects: &EffectsAdjustments) -> Option<[u32; 8]> {
    let EffectsAdjustments { vignette, grain } = effects;
    let Vignette {
        amount,
        midpoint,
        roundness,
        feather,
        highlights,
    } = *vignette;
    let Grain {
        amount: grain_amount,
        size,
        roughness,
    } = *grain;
    effects.is_active().then(|| {
        [
            amount,
            midpoint,
            roundness,
            feather,
            highlights,
            grain_amount,
            size,
            roughness,
        ]
        .map(f32::to_bits)
    })
}

/// The part of the mask layers that changes pixels: active layers in order, without the
/// names and ids the UI uses. Inactive layers are left out so toggling one on or off an
/// already-neutral recipe does not invalidate the cache.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct LocalKey(pub(super) Vec<MaskLayer>);

// Recipes are validated before they reach the cache and hold only finite numbers, for which
// `==` is reflexive.
impl Eq for LocalKey {}

impl LocalKey {
    fn from_local(local: &LocalAdjustments) -> Self {
        let LocalAdjustments { layers } = local;
        Self(
            layers
                .iter()
                .filter(|layer| layer.is_active())
                .map(|layer| MaskLayer {
                    id: 0,
                    name: String::new(),
                    ..layer.clone()
                })
                .collect(),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RenderingProfileKey {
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
