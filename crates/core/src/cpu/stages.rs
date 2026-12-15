// The public CPU facade re-exports these processing stages.
use rayon::prelude::*;
use rohditor_color::{REC2020_LUMINANCE, linear_srgb_to_srgb, local_white_balance_gains};
use rohditor_demosaic::WhiteBalanceGains;
use rohditor_edit::{
    CAMERA_CHROMA_FADE_IN, CameraChroma, ChannelCurveLuts, ColorGradingAdjustments, EditRecipe,
    HSL_CHANNEL_COUNT, HslAdjustments, LightToneLut, TEMPERATURE_RANGE, TINT_RANGE, ToneCurveLut,
    WHITE_BALANCE_MULTIPLIER_RANGE, WhiteBalance,
};
use rohditor_image::{
    DisplayColorSpace, DisplayRgbImage, LinearRgbImage, LinearRgbSpace, MosaicImage, Orientation,
    allocate_zeroed_u8, allocate_zeroed_u16,
};
use rohditor_raw::{RawFileInfo, RawFrame};

use super::local_stage::{LocalStage, RowAlphas, SceneTerms};
use super::refined_masks::{RefineSource, RefinedMaskCache};
use super::rendition::Rendition;
use crate::color::{CameraColorTransform, DisplayOutputTransform, camera_color_transform};
use crate::white_balance::camera_gains_from_as_shot_coordinates;
use crate::{
    CancellationToken, DitherMode, GamutMappingDiagnostics, OutputGeometry, OutputPolicy,
    PipelineError, RawCropPolicy, base_rendering_lut,
};

/// Conventional Red, Orange, Yellow, Green, Aqua, Blue, Purple, and Magenta
/// centers on a normalized hue circle. The unequal spacing is intentional:
/// it matches the named color slices users see in mainstream RAW editors.
pub const HSL_CHANNEL_CENTERS: [f32; HSL_CHANNEL_COUNT] = [
    0.0,
    30.0 / 360.0,
    60.0 / 360.0,
    120.0 / 360.0,
    180.0 / 360.0,
    240.0 / 360.0,
    270.0 / 360.0,
    300.0 / 360.0,
];
/// A full HSL hue control value shifts a fully selected color band by 45°.
pub const HSL_HUE_SHIFT_PER_FULL_VALUE: f32 = 0.125;
// Blend into additive luminance changes near black instead of allowing a
// ratio to magnify tiny numerical differences. The continuous transition also
// keeps half-float source quantization from changing the visible result.
const LUMINANCE_RATIO_TRANSITION: f32 = 0.02;

pub(super) mod normalize {
    use super::*;

    /// Crop the decoded sensor frame and normalize samples as `(sample-black)/(white-black)`.
    ///
    /// Negative values and values above one are intentionally retained for later
    /// highlight handling. Level patterns remain indexed in original sensor coordinates.
    pub fn normalize_raw(
        frame: &RawFrame,
        crop_policy: RawCropPolicy,
    ) -> Result<MosaicImage<f32>, PipelineError> {
        normalize_raw_impl(frame, crop_policy, None, &CancellationToken::new())
    }

    /// Normalize a resolution-limited Bayer mosaic for interactive development.
    ///
    /// Samples are selected on their original color-filter phase, so reducing the
    /// mosaic never turns a red, green, or blue sensor site into a different CFA
    /// color. The output preserves the crop aspect ratio and never exceeds
    /// `max_long_edge` on its longest side.
    pub fn normalize_raw_preview(
        frame: &RawFrame,
        crop_policy: RawCropPolicy,
        max_long_edge: usize,
    ) -> Result<MosaicImage<f32>, PipelineError> {
        normalize_raw_impl(
            frame,
            crop_policy,
            Some(max_long_edge),
            &CancellationToken::new(),
        )
    }

    fn normalize_raw_impl(
        frame: &RawFrame,
        crop_policy: RawCropPolicy,
        max_long_edge: Option<usize>,
        cancellation: &CancellationToken,
    ) -> Result<MosaicImage<f32>, PipelineError> {
        let contract =
            crate::pipeline::sensor::NormalizationContract::from_frame(frame, crop_policy)?;
        cancellation.checkpoint()?;

        let (output_width, output_height) = match max_long_edge {
            Some(max_long_edge) => preview_dimensions(
                contract.crop().dimensions().0,
                contract.crop().dimensions().1,
                max_long_edge,
            )?,
            None => contract.crop().dimensions(),
        };
        let span = tracing::info_span!(
            "cpu.normalize",
            source_width = frame.info.width,
            source_height = frame.info.height,
            output_width,
            output_height,
            preview = max_long_edge.is_some()
        );
        let _guard = span.enter();

        contract.normalize_preview(frame, (output_width, output_height), cancellation)
    }

    pub(crate) fn preview_dimensions(
        width: usize,
        height: usize,
        max_long_edge: usize,
    ) -> Result<(usize, usize), PipelineError> {
        if width < 2 || height < 2 {
            return Err(invalid_dimensions(
                width,
                height,
                width,
                "preview development requires a crop of at least 2x2 pixels",
            ));
        }
        if max_long_edge < 2 {
            return Err(invalid_dimensions(
                width,
                height,
                width,
                "preview long edge must be at least 2 pixels",
            ));
        }
        let long_edge = width.max(height);
        if long_edge <= max_long_edge {
            return Ok((width, height));
        }

        let scale = |dimension: usize| -> Result<usize, PipelineError> {
            let numerator = dimension
                .checked_mul(max_long_edge)
                .and_then(|value| value.checked_add(long_edge / 2))
                .ok_or_else(|| {
                    invalid_dimensions(width, height, width, "preview scale calculation overflowed")
                })?;
            Ok((numerator / long_edge).clamp(2, dimension))
        };
        Ok((scale(width)?, scale(height)?))
    }
}

/// Resolve As Shot, relative Manual multipliers, or absolute camera-calibrated
/// Temperature/Tint coordinates into effective camera gains.
pub(super) mod white_balance {
    use super::*;

    pub fn white_balance_gains(
        info: &RawFileInfo,
        selection: WhiteBalance,
    ) -> Result<WhiteBalanceGains, PipelineError> {
        let unbalanced_camera_to_xyz = if matches!(selection, WhiteBalance::TemperatureTint { .. })
        {
            camera_color_transform(info)?.unbalanced_camera_to_xyz
        } else {
            // As-shot and manual relative multipliers do not require a camera
            // matrix. Keep this public helper useful for demosaic-only callers;
            // full pipeline entry points validate the transform separately.
            crate::Matrix3::identity()
        };
        white_balance_gains_from_calibration(
            info.as_shot_white_balance,
            unbalanced_camera_to_xyz,
            selection,
        )
    }

    /// Resolve white balance using as-shot gains and the selected camera
    /// calibration. The compact calibration form is suitable for preview/GPU
    /// boundaries that need to evaluate many recipes without retaining RAW
    /// metadata or rebuilding image pixels.
    pub fn white_balance_gains_from_calibration(
        as_shot_white_balance: [Option<f32>; 4],
        unbalanced_camera_to_xyz: crate::Matrix3,
        selection: WhiteBalance,
    ) -> Result<WhiteBalanceGains, PipelineError> {
        validate_white_balance_selection(selection)?;
        let as_shot_gains = || {
            let [red, green, blue, _] = as_shot_white_balance;
            if [red, green, blue].iter().all(Option::is_none) {
                return Ok(None);
            }
            let values = [red, green, blue]
                .map(|value| value.filter(|number| number.is_finite() && *number > 0.0));
            let [Some(red), Some(green), Some(blue)] = values else {
                return Err(PipelineError::InvalidMetadata {
                    field: "as_shot_white_balance",
                    reason: "finite positive R, G, and B multipliers are required".to_owned(),
                });
            };
            Ok(Some(WhiteBalanceGains {
                red: red / green,
                green: 1.0,
                blue: blue / green,
            }))
        };
        let gains = match selection {
            WhiteBalance::TemperatureTint { temperature, tint } => {
                // Without As Shot metadata, retain the same identity-gain
                // anchor as As Shot/Manual and project it through calibration.
                let reference = as_shot_gains()?.unwrap_or_else(WhiteBalanceGains::identity);
                camera_gains_from_as_shot_coordinates(
                    unbalanced_camera_to_xyz,
                    reference,
                    crate::WhiteBalanceCoordinates { temperature, tint },
                )?
            }
            WhiteBalance::AsShot | WhiteBalance::ManualMultipliers { .. } => {
                let mut gains = as_shot_gains()?.unwrap_or_else(WhiteBalanceGains::identity);
                if let WhiteBalance::ManualMultipliers { red, green, blue } = selection {
                    gains.red *= red;
                    gains.green *= green;
                    gains.blue *= blue;
                }
                gains
            }
        };
        gains.validate()?;
        Ok(gains)
    }

    fn validate_white_balance_selection(selection: WhiteBalance) -> Result<(), PipelineError> {
        let valid = match selection {
            WhiteBalance::AsShot => true,
            WhiteBalance::ManualMultipliers { red, green, blue } => [red, green, blue]
                .into_iter()
                .all(|value| WHITE_BALANCE_MULTIPLIER_RANGE.contains(value)),
            WhiteBalance::TemperatureTint { temperature, tint } => {
                TEMPERATURE_RANGE.contains(temperature) && TINT_RANGE.contains(tint)
            }
        };
        if valid {
            Ok(())
        } else {
            Err(PipelineError::InvalidRecipe {
                field: "color.white_balance",
                reason: "white-balance values are outside their declared finite ranges".to_owned(),
            })
        }
    }

    pub(crate) fn apply_camera_color_transform_cancellable(
        image: &mut LinearRgbImage<f32>,
        transform: &CameraColorTransform,
        cancellation: &CancellationToken,
    ) -> Result<(), PipelineError> {
        let span = tracing::info_span!(
            "cpu.color_conversion",
            width = image.width(),
            height = image.height(),
            target = "linear Rec.2020/D65"
        );
        let _guard = span.enter();
        cancellation.checkpoint()?;
        require_space(image, LinearRgbSpace::CameraNative)?;
        let width_samples = image.width() * 3;
        let row_stride = image.row_stride();
        image.data_mut().par_chunks_mut(row_stride).try_for_each(
            |row| -> Result<(), PipelineError> {
                cancellation.checkpoint()?;
                for pixel in row[..width_samples].as_chunks_mut::<3>().0 {
                    let mut converted = transform
                        .camera_to_linear_rec2020
                        .transform([pixel[0], pixel[1], pixel[2]]);
                    if let Some(look) = &transform.profile_look {
                        converted = look.apply(converted);
                    }
                    pixel.copy_from_slice(&converted);
                }
                Ok(())
            },
        )?;
        cancellation.checkpoint()?;
        image.set_space(LinearRgbSpace::Rec2020D65);
        Ok(())
    }

    pub(crate) fn apply_white_balance_cancellable(
        image: &mut LinearRgbImage<f32>,
        gains: WhiteBalanceGains,
        cancellation: &CancellationToken,
    ) -> Result<(), PipelineError> {
        cancellation.checkpoint()?;
        gains.validate()?;
        require_space(image, LinearRgbSpace::CameraNative)?;
        let width_samples = image.width() * 3;
        let row_stride = image.row_stride();
        image.data_mut().par_chunks_mut(row_stride).try_for_each(
            |row| -> Result<(), PipelineError> {
                cancellation.checkpoint()?;
                for pixel in row[..width_samples].as_chunks_mut::<3>().0 {
                    pixel[0] *= gains.red;
                    pixel[1] *= gains.green;
                    pixel[2] *= gains.blue;
                }
                Ok(())
            },
        )?;
        cancellation.checkpoint()
    }
}

/// Apply global adjustments in their documented fixed order.
pub(super) mod adjustments {
    use super::*;

    pub use super::{HSL_CHANNEL_CENTERS, HSL_HUE_SHIFT_PER_FULL_VALUE};

    ///
    /// Exposure is scene-referred and precedes the selected base rendering. The
    /// remaining Light and Color controls operate on that rendered linear result.
    ///
    /// A recipe with effective local detail settings is refused rather than rendered without
    /// them: their copies of the image belong to a `DemosaicedBase`, so only the render paths of
    /// `CpuPipeline` can apply them.
    pub fn apply_adjustments(
        image: &mut LinearRgbImage<f32>,
        recipe: &EditRecipe,
    ) -> Result<(), PipelineError> {
        if !crate::local_detail_variants(recipe).is_empty() {
            return Err(local_detail_refused());
        }
        apply_adjustments_cancellable(image, recipe, &CancellationToken::new())
    }

    /// [`apply_adjustments`] for the extended-range (HDR) rendition of `recipe`.
    ///
    /// Shadows and midtones come out exactly as from [`apply_adjustments`]; highlights above
    /// diffuse white are kept up to `headroom` (linear, 1.0 = diffuse white) instead of being
    /// compressed into `[0, 1]`. See [`crate::BaseRenderingLut::with_headroom`] for the curve.
    ///
    /// # Errors
    ///
    /// Fails like [`apply_adjustments`], and when `headroom` is not finite or below 1.0.
    pub fn apply_adjustments_extended(
        image: &mut LinearRgbImage<f32>,
        recipe: &EditRecipe,
        headroom: f32,
    ) -> Result<(), PipelineError> {
        crate::rendering::validate_headroom(headroom)?;
        if !crate::local_detail_variants(recipe).is_empty() {
            return Err(local_detail_refused());
        }
        let cancellation = CancellationToken::new();
        let local = prepare_local(image, recipe, &cancellation)?;
        apply_adjustments_with_local(
            image,
            recipe,
            local.as_ref(),
            Rendition::Extended { headroom },
            &cancellation,
        )
    }

    fn local_detail_refused() -> PipelineError {
        PipelineError::InvalidRecipe {
            field: "local.layers.settings.detail",
            reason: "local detail settings need the render paths of CpuPipeline".to_owned(),
        }
    }

    fn apply_adjustments_cancellable(
        image: &mut LinearRgbImage<f32>,
        recipe: &EditRecipe,
        cancellation: &CancellationToken,
    ) -> Result<(), PipelineError> {
        let local = prepare_local(image, recipe, cancellation)?;
        apply_adjustments_with_local(image, recipe, local.as_ref(), Rendition::Sdr, cancellation)
    }

    /// The mask layers of `recipe` for `image`, which also serves as the image that edge
    /// refinement works on. There is no developed base to keep refined planes in, so they live
    /// for this call only.
    fn prepare_local(
        image: &LinearRgbImage<f32>,
        recipe: &EditRecipe,
        cancellation: &CancellationToken,
    ) -> Result<Option<LocalStage>, PipelineError> {
        let cache = RefinedMaskCache::default();
        let refine = RefineSource::new(image, recipe, &cache, cancellation);
        LocalStage::prepare(
            recipe,
            image.width(),
            image.height(),
            &|_| None,
            Some(&refine),
        )
    }

    /// The adjustment stage with its mask layers already resolved. Render paths prepare the
    /// [`LocalStage`] themselves so its bytes are part of their working-set check.
    pub(crate) fn apply_adjustments_with_local(
        image: &mut LinearRgbImage<f32>,
        recipe: &EditRecipe,
        local: Option<&LocalStage>,
        rendition: Rendition,
        cancellation: &CancellationToken,
    ) -> Result<(), PipelineError> {
        let span = tracing::info_span!(
            "cpu.adjustments",
            width = image.width(),
            height = image.height(),
            exposure_ev = recipe.light.exposure_ev,
            rendering_profile = recipe.rendering.profile.display_name(),
            rendering_process_version = recipe.rendering.profile.process_version(),
            contrast = recipe.light.contrast,
            highlights = recipe.light.highlights,
            shadows = recipe.light.shadows,
            whites = recipe.light.whites,
            blacks = recipe.light.blacks,
            saturation = recipe.color.saturation,
            vibrance = recipe.color.vibrance
        );
        let _guard = span.enter();
        cancellation.checkpoint()?;
        require_space(image, LinearRgbSpace::Rec2020D65)?;
        recipe.validate()?;
        if local.is_some_and(|local| !local.matches_frame(image.width(), image.height())) {
            return Err(invalid_dimensions(
                image.width(),
                image.height(),
                image.row_stride(),
                "the local adjustment stage was prepared for another frame size",
            ));
        }
        let reference_chain = ReferenceChain::new(recipe);
        // Range masks keep measuring the SDR reference; only the rendered pixels change.
        let extended_rendering = match rendition {
            Rendition::Sdr => None,
            Rendition::Extended { headroom } => {
                Some(reference_chain.rendering.with_headroom(headroom)?)
            }
        };
        let rendering = extended_rendering
            .as_ref()
            .unwrap_or(&reference_chain.rendering);
        let chain = PixelChain::new(recipe, reference_chain.exposure_gain, rendering, rendition);
        let width_samples = image.width() * 3;
        let row_stride = image.row_stride();
        let reference_pixel = |pixel: &mut [f32; 3]| reference_chain.apply(pixel);
        // Local presence reads the masks of the frame as it enters the stage, so before the
        // loop below changes it.
        let local_presence = match local {
            Some(local) => local.presence_offsets(image, reference_pixel, cancellation)?,
            None => None,
        };
        image
            .data_mut()
            .par_chunks_mut(row_stride)
            .enumerate()
            .try_for_each_init(
                RowAlphas::default,
                |alphas, (y, row)| -> Result<(), PipelineError> {
                    cancellation.checkpoint()?;
                    if let Some(local) = local {
                        local.evaluate_row(y, &row[..width_samples], reference_pixel, alphas);
                        local.blend_detail(y, &mut row[..width_samples], alphas);
                    }
                    for (x, pixel) in row[..width_samples]
                        .as_chunks_mut::<3>()
                        .0
                        .iter_mut()
                        .enumerate()
                    {
                        let scene = local.and_then(|local| local.scene_terms(alphas, x));
                        chain.apply(pixel, scene, local, alphas, x);
                    }
                    Ok(())
                },
            )?;
        cancellation.checkpoint()?;
        // Texture, clarity and dehaze look at neighbourhoods, so they follow the per-pixel
        // chain (local adjustments included) rather than being part of it.
        crate::cpu::presence::apply_recipe_presence(
            image,
            recipe,
            local_presence.as_ref(),
            cancellation,
        )
    }

    /// Prepared per-pixel adjustment chain for one recipe and rendition.
    ///
    /// Resolves stage participation and builds the LUTs once per frame so the
    /// hot loop skips neutral stages, and keeps the ordered per-pixel contract
    /// of the Adjustments stage in one place ([`Self::apply`]).
    struct PixelChain<'a> {
        exposure_ev: f32,
        exposure_gain: f32,
        rendering: &'a BaseRendering,
        rendition: Rendition,
        light_tone_lut: Option<LightToneLut>,
        tone_curve_lut: Option<ToneCurveLut>,
        channel_curve_luts: Option<ChannelCurveLuts>,
        saturation: f32,
        vibrance: f32,
        has_saturation: bool,
        hsl: Option<&'a HslAdjustments>,
        grading: Option<&'a ColorGradingAdjustments>,
    }

    impl<'a> PixelChain<'a> {
        fn new(
            recipe: &'a EditRecipe,
            exposure_gain: f32,
            rendering: &'a BaseRendering,
            rendition: Rendition,
        ) -> Self {
            let light = &recipe.light;
            let color = &recipe.color;
            let tone_sliders = light.tone_sliders();
            let light_tone_lut =
                (!tone_sliders.is_neutral()).then(|| LightToneLut::from_sliders(tone_sliders));
            let tone_curve_lut =
                (!light.tone_curve.is_identity()).then(|| ToneCurveLut::new(&light.tone_curve));
            let channel_curve_luts = ChannelCurveLuts::new(&light.channel_curves);
            let has_saturation =
                (color.saturation - 1.0).abs() > f32::EPSILON || color.vibrance != 0.0;
            Self {
                exposure_ev: light.exposure_ev,
                exposure_gain,
                rendering,
                rendition,
                light_tone_lut,
                tone_curve_lut,
                channel_curve_luts,
                saturation: color.saturation,
                vibrance: color.vibrance,
                has_saturation,
                hsl: (!color.hsl.is_neutral()).then_some(&color.hsl),
                grading: (!color.grading.is_neutral()).then_some(&color.grading),
            }
        }

        /// Scene-referred exposure and local white-balance shift, before base rendering.
        #[inline(always)]
        fn apply_scene(&self, pixel: &mut [f32; 3], scene: Option<SceneTerms>) {
            // Scene-referred local terms join the global exposure gain: where a
            // mask has exposure, one exp2 of the summed stops replaces the global gain.
            match scene {
                Some(scene) if scene.exposure_ev != 0.0 => {
                    let gain = (self.exposure_ev + scene.exposure_ev).exp2();
                    for value in pixel.iter_mut() {
                        *value *= gain;
                    }
                }
                _ if self.exposure_ev != 0.0 => {
                    for value in pixel.iter_mut() {
                        *value *= self.exposure_gain;
                    }
                }
                _ => {}
            }
            if let Some(scene) = scene
                && (scene.temperature != 0.0 || scene.tint != 0.0)
            {
                let gains = local_white_balance_gains(scene.temperature, scene.tint);
                for (value, gain) in pixel.iter_mut().zip(gains) {
                    *value *= gain;
                }
            }
        }

        #[inline(always)]
        fn apply(
            &self,
            pixel: &mut [f32; 3],
            scene: Option<SceneTerms>,
            local: Option<&LocalStage>,
            alphas: &RowAlphas,
            x: usize,
        ) {
            self.apply_scene(pixel, scene);
            self.rendering.apply(pixel);
            if let Some(light_tone_lut) = &self.light_tone_lut {
                apply_light_tone(pixel, light_tone_lut, self.rendition);
            }
            if let Some(tone_curve_lut) = &self.tone_curve_lut {
                apply_tone_curve(pixel, tone_curve_lut);
            }
            if let Some(channel_curve_luts) = &self.channel_curve_luts {
                channel_curve_luts.apply(pixel);
            }
            if let Some(local) = local {
                local.apply_display(pixel, alphas, x, self.rendition);
            }
            if self.has_saturation {
                let luminance = luminance(pixel);
                let saturation = self.saturation
                    * (1.0 + self.vibrance * (1.0 - color_saturation(pixel, luminance)));
                if (saturation - 1.0).abs() > f32::EPSILON {
                    for value in pixel.iter_mut() {
                        *value = luminance + saturation * (*value - luminance);
                    }
                }
            }
            if let Some(hsl) = self.hsl {
                apply_hsl_adjustments(pixel, hsl);
            }
            if let Some(grading) = self.grading {
                apply_color_grading(pixel, grading);
            }
        }
    }

    /// The part of the adjustment chain that range masks measure: the global exposure and the
    /// base rendering (tone and camera colorfulness), before Light, Color and every local term.
    ///
    /// The base-rendering half is one function, [`BaseRendering::apply`], that the render loop
    /// and the reference both call, so a stage added there reaches both. Only the exposure is
    /// written twice: the loop adds the local exposure and white balance to it, which the
    /// reference must not see. The test
    /// `the_reference_chain_matches_what_the_stage_does_without_light_color_or_local_edits`
    /// pins the two together for every rendering profile.
    ///
    /// The reference is always the SDR one, also while the stage develops the extended-range
    /// rendition, so masks select the same pixels in both renditions.
    pub(crate) struct ReferenceChain {
        exposure_gain: f32,
        rendering: BaseRendering,
    }

    impl ReferenceChain {
        pub(crate) fn new(recipe: &EditRecipe) -> Self {
            Self {
                exposure_gain: recipe.light.exposure_ev.exp2(),
                rendering: BaseRendering::new(recipe),
            }
        }

        /// Turns a pixel as it enters the adjustment stage into its reference pixel.
        pub(crate) fn apply(&self, pixel: &mut [f32; 3]) {
            if self.exposure_gain != 1.0 {
                for value in pixel.iter_mut() {
                    *value *= self.exposure_gain;
                }
            }
            self.rendering.apply(pixel);
        }
    }

    /// The base rendering of the recipe's profile: the tone curve, then the camera chroma.
    struct BaseRendering {
        lut: Option<std::borrow::Cow<'static, crate::BaseRenderingLut>>,
        camera_chroma: Option<CameraChroma>,
    }

    impl BaseRendering {
        /// The SDR base rendering of `recipe`.
        fn new(recipe: &EditRecipe) -> Self {
            Self {
                lut: base_rendering_lut(&recipe.rendering),
                camera_chroma: recipe.rendering.matched_look().and_then(|look| look.chroma),
            }
        }

        /// The same rendering for the extended-range rendition: the tone curve's shoulder ends
        /// at `headroom`. Neutral has no tone curve and stays the identity.
        fn with_headroom(&self, headroom: f32) -> Result<Self, PipelineError> {
            let lut = self
                .lut
                .as_ref()
                .map(|lut| lut.with_headroom(headroom).map(std::borrow::Cow::Owned))
                .transpose()?;
            Ok(Self {
                lut,
                camera_chroma: self.camera_chroma,
            })
        }

        fn apply(&self, pixel: &mut [f32]) {
            if let Some(base_rendering_lut) = &self.lut {
                apply_base_rendering(pixel, base_rendering_lut);
            }
            if let Some(camera_chroma) = &self.camera_chroma {
                apply_camera_chroma(pixel, camera_chroma);
            }
        }
    }

    fn apply_base_rendering(pixel: &mut [f32], lut: &crate::BaseRenderingLut) {
        let current = luminance(pixel);
        let target = lut.sample(current);
        if !target.is_finite() || (target - current).abs() <= f32::EPSILON {
            return;
        }
        apply_luminance_delta(pixel, current, target);
    }

    /// Camera colorfulness as a saturation gain that depends on the pixel's
    /// brightness after the base tone. Works like the global Saturation
    /// control: channels move away from (or toward) the pixel's luminance.
    pub(super) fn apply_camera_chroma(pixel: &mut [f32], chroma: &CameraChroma) {
        let current = luminance(pixel);
        if !current.is_finite() || current <= 0.0 {
            return;
        }
        let weight = (current / CAMERA_CHROMA_FADE_IN).clamp(0.0, 1.0);
        let gain = 1.0 + (chroma.evaluate(linear_srgb_to_srgb(current.min(1.0))) - 1.0) * weight;
        if (gain - 1.0).abs() <= f32::EPSILON {
            return;
        }
        for value in pixel.iter_mut() {
            *value = current + gain * (*value - current);
        }
    }

    pub(in crate::cpu) fn apply_light_tone(
        pixel: &mut [f32],
        light_tone_lut: &LightToneLut,
        rendition: Rendition,
    ) {
        let current = luminance(pixel);
        let target = match rendition {
            Rendition::Sdr => light_tone_lut.sample(current),
            Rendition::Extended { .. } => light_tone_lut.sample_extended(current),
        };
        if !target.is_finite() || (target - current).abs() <= f32::EPSILON {
            return;
        }
        apply_luminance_delta(pixel, current, target);
    }

    fn apply_tone_curve(pixel: &mut [f32], lut: &ToneCurveLut) {
        let current = luminance(pixel);
        let target = lut.sample(current);
        if !target.is_finite() || (target - current).abs() <= f32::EPSILON {
            return;
        }
        apply_luminance_delta(pixel, current, target);
    }

    #[inline(always)]
    pub(super) fn apply_luminance_delta(pixel: &mut [f32], current: f32, target: f32) {
        if !current.is_finite() || !target.is_finite() {
            return;
        }
        if (current > 1.0e-6 && target >= LUMINANCE_RATIO_TRANSITION)
            || (current < -1.0e-6 && target <= -LUMINANCE_RATIO_TRANSITION)
        {
            let scale = target / current;
            let updated = [pixel[0] * scale, pixel[1] * scale, pixel[2] * scale];
            if updated.iter().all(|value| value.is_finite()) {
                pixel.copy_from_slice(&updated);
                return;
            }
        }
        let delta = target - current;
        if !delta.is_finite() {
            return;
        }
        // Crossing zero with a multiplicative scale would flip the sign of every
        // channel, so additive output is the stable endpoint of the transition.
        let additive = [pixel[0] + delta, pixel[1] + delta, pixel[2] + delta];
        if additive.iter().any(|value| !value.is_finite()) {
            return;
        }
        if current.abs() <= 1.0e-6 || current.signum() != target.signum() {
            pixel.copy_from_slice(&additive);
            return;
        }

        let ratio_weight = smoothstep(0.0, LUMINANCE_RATIO_TRANSITION, target.abs());
        if ratio_weight <= f32::EPSILON {
            pixel.copy_from_slice(&additive);
            return;
        }
        let scale = target / current;
        let scaled = [pixel[0] * scale, pixel[1] * scale, pixel[2] * scale];
        let updated = [
            additive[0] + (scaled[0] - additive[0]) * ratio_weight,
            additive[1] + (scaled[1] - additive[1]) * ratio_weight,
            additive[2] + (scaled[2] - additive[2]) * ratio_weight,
        ];
        if updated.iter().all(|value| value.is_finite()) {
            pixel.copy_from_slice(&updated);
        }
    }

    pub(super) fn apply_hsl_adjustments(pixel: &mut [f32], adjustments: &HslAdjustments) {
        let [red, green, blue] = [pixel[0], pixel[1], pixel[2]];
        if [red, green, blue]
            .into_iter()
            .any(|value| !value.is_finite())
        {
            return;
        }
        // HSL itself is bounded, but the working image is not. Normalize around
        // the pixel's signed range, apply HSL there, and restore the original
        // scale/offset so HDR and negative values are not silently clipped.
        let offset = (-red.min(green).min(blue)).max(0.0);
        let shifted = [red + offset, green + offset, blue + offset];
        if shifted.iter().any(|value| !value.is_finite()) {
            return;
        }
        let scale = shifted.into_iter().fold(0.0, f32::max);
        if !scale.is_finite() || scale <= f32::EPSILON {
            return;
        }
        let [mut hue, mut saturation, mut lightness] =
            rgb_to_hsl([shifted[0] / scale, shifted[1] / scale, shifted[2] / scale]);
        // Hue is undefined for a neutral pixel. Fade the mixer in over the first
        // small amount of chroma so luminance edits cannot accidentally target
        // gray pixels through the arbitrary red/zero hue returned by rgb_to_hsl.
        let chroma_weight = smoothstep(0.0, 0.05, saturation);
        if chroma_weight <= f32::EPSILON {
            return;
        }
        let channel_weights = hsl_channel_weights(hue);
        let mut hue_shift = 0.0;
        let mut saturation_shift = 0.0;
        let mut lightness_shift = 0.0;
        for (channel, weight) in adjustments.channels.iter().zip(channel_weights) {
            let weight = weight * chroma_weight;
            hue_shift += channel.hue * HSL_HUE_SHIFT_PER_FULL_VALUE * weight;
            saturation_shift += channel.saturation * 0.5 * weight;
            lightness_shift += channel.luminance * 0.25 * weight;
        }
        if hue_shift == 0.0 && saturation_shift == 0.0 && lightness_shift == 0.0 {
            return;
        }
        hue = (hue + hue_shift).rem_euclid(1.0);
        saturation = (saturation + saturation_shift).clamp(0.0, 1.0);
        lightness = (lightness + lightness_shift).clamp(0.0, 1.0);
        let converted = hsl_to_rgb([hue, saturation, lightness]);
        let restored = converted.map(|value| value * scale - offset);
        if restored.iter().all(|value| value.is_finite()) {
            pixel.copy_from_slice(&restored);
        }
    }

    /// Interpolate between the two named HSL color centers surrounding `hue`.
    ///
    /// Exact centers receive one full band. Between centers the two feathered
    /// weights always sum to one, including across the Magenta/Red wraparound, so
    /// applying the same value to every band has exactly one adjustment's effect.
    #[must_use]
    pub fn hsl_channel_weights(hue: f32) -> [f32; HSL_CHANNEL_COUNT] {
        let mut weights = [0.0; HSL_CHANNEL_COUNT];
        if !hue.is_finite() {
            return weights;
        }
        let hue = hue.rem_euclid(1.0);
        let last = HSL_CHANNEL_CENTERS.len() - 1;
        let (left, right, start, end) = HSL_CHANNEL_CENTERS
            .windows(2)
            .enumerate()
            .find_map(|(index, centers)| {
                (hue >= centers[0] && hue < centers[1]).then_some((
                    index,
                    index + 1,
                    centers[0],
                    centers[1],
                ))
            })
            .unwrap_or((last, 0, HSL_CHANNEL_CENTERS[last], 1.0));
        let fraction = ((hue - start) / (end - start)).clamp(0.0, 1.0);
        weights[left] = 1.0 - fraction;
        weights[right] = fraction;
        weights
    }

    /// The mixer weights of a color in the working space (linear Rec.2020).
    /// Nearly neutral colors have no stable hue and return `None`.
    pub(crate) fn hsl_channel_weights_from_working(
        working: [f32; 3],
    ) -> Option<[f32; HSL_CHANNEL_COUNT]> {
        if working.iter().any(|value| !value.is_finite()) {
            return None;
        }
        let minimum = working.into_iter().fold(f32::INFINITY, f32::min);
        let offset = (-minimum).max(0.0);
        let shifted = working.map(|value| value + offset);
        let scale = shifted.into_iter().fold(0.0, f32::max);
        if !scale.is_finite() || scale <= f32::EPSILON {
            return None;
        }
        let [hue, saturation, _] = rgb_to_hsl(shifted.map(|value| value / scale));
        (saturation >= 0.02).then(|| hsl_channel_weights(hue))
    }

    fn apply_color_grading(pixel: &mut [f32], grading: &ColorGradingAdjustments) {
        if grading.is_neutral() {
            return;
        }
        let value = luminance(pixel).clamp(0.0, 1.0);
        let shadows = 1.0 - smoothstep(0.0, 0.5, value);
        let midtones = smoothstep(0.15, 0.45, value) * (1.0 - smoothstep(0.55, 0.85, value));
        let highlights = smoothstep(0.5, 1.0, value);
        let grade = [0, 1, 2].map(|index| {
            grading.shadows[index] * shadows
                + grading.midtones[index] * midtones
                + grading.highlights[index] * highlights
        });
        // Treat the RGB controls as a tint rather than an additive lift. Positive
        // multipliers preserve the sign of HDR/filter-lobe values, while the
        // luminance renormalization keeps a grade from silently changing exposure.
        let target = [0, 1, 2].map(|index| pixel[index] * (1.0 + 0.25 * grade[index]));
        if target.iter().any(|value| !value.is_finite()) {
            return;
        }
        let source_luminance = luminance(pixel);
        let target_luminance = luminance(&target);
        if source_luminance.abs() > 1.0e-6
            && source_luminance.is_finite()
            && target_luminance.abs() > 1.0e-6
            && target_luminance.is_finite()
            && source_luminance.signum() == target_luminance.signum()
        {
            let scale = source_luminance / target_luminance;
            let graded = target.map(|value| value * scale);
            if graded.iter().all(|value| value.is_finite()) {
                pixel.copy_from_slice(&graded);
            }
        } else {
            pixel.copy_from_slice(&target);
        }
    }

    pub(super) fn rgb_to_hsl([red, green, blue]: [f32; 3]) -> [f32; 3] {
        let maximum = red.max(green).max(blue);
        let minimum = red.min(green).min(blue);
        let lightness = (maximum + minimum) * 0.5;
        let chroma = maximum - minimum;
        if chroma <= f32::EPSILON {
            return [0.0, 0.0, lightness];
        }
        let saturation = chroma / (1.0 - (2.0 * lightness - 1.0).abs());
        let hue = if maximum == red {
            ((green - blue) / chroma).rem_euclid(6.0) / 6.0
        } else if maximum == green {
            ((blue - red) / chroma + 2.0) / 6.0
        } else {
            ((red - green) / chroma + 4.0) / 6.0
        };
        [hue, saturation, lightness]
    }

    pub(super) fn hsl_to_rgb([hue, saturation, lightness]: [f32; 3]) -> [f32; 3] {
        if saturation <= f32::EPSILON {
            return [lightness; 3];
        }
        let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
        let hue_prime = hue * 6.0;
        let secondary = chroma * (1.0 - ((hue_prime.rem_euclid(2.0)) - 1.0).abs());
        let (red, green, blue) = match hue_prime {
            value if value < 1.0 => (chroma, secondary, 0.0),
            value if value < 2.0 => (secondary, chroma, 0.0),
            value if value < 3.0 => (0.0, chroma, secondary),
            value if value < 4.0 => (0.0, secondary, chroma),
            value if value < 5.0 => (secondary, 0.0, chroma),
            _ => (chroma, 0.0, secondary),
        };
        let match_value = lightness - chroma * 0.5;
        [red + match_value, green + match_value, blue + match_value]
    }

    pub(in crate::cpu) fn luminance(pixel: &[f32]) -> f32 {
        pixel[0] * REC2020_LUMINANCE[0]
            + pixel[1] * REC2020_LUMINANCE[1]
            + pixel[2] * REC2020_LUMINANCE[2]
    }

    fn color_saturation(pixel: &[f32], luminance: f32) -> f32 {
        let chroma = pixel
            .iter()
            .map(|value| (value - luminance).abs())
            .fold(0.0, f32::max);
        (chroma / luminance.abs().max(1.0e-6)).clamp(0.0, 1.0)
    }

    fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
        let normalized = ((value - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
        normalized * normalized * (3.0 - 2.0 * normalized)
    }
}

/// Convert linear Rec.2020 to clipped, transfer-encoded sRGB8 while physically
/// applying the requested EXIF orientation. Quantization uses nearest code value.
pub(super) mod display {
    use super::*;

    pub fn render_display_srgb8(
        image: &LinearRgbImage<f32>,
        orientation: Orientation,
        output_policy: OutputPolicy,
    ) -> Result<DisplayRgbImage<u8>, PipelineError> {
        render_display_srgb8_dithered(image, orientation, output_policy, DitherMode::None)
    }

    /// Convert through an already-resolved output geometry. This is the pipeline
    /// entry point for recipe-aware orientation and user crop output.
    pub fn render_display_srgb8_with_geometry(
        image: &LinearRgbImage<f32>,
        geometry: OutputGeometry,
        output_policy: OutputPolicy,
    ) -> Result<DisplayRgbImage<u8>, PipelineError> {
        render_display_srgb8_dithered_with_geometry(
            image,
            geometry,
            output_policy,
            DitherMode::None,
        )
    }

    /// Convert linear Rec.2020 to clipped, transfer-encoded sRGB8 with explicit
    /// deterministic output dithering.
    pub fn render_display_srgb8_dithered(
        image: &LinearRgbImage<f32>,
        orientation: Orientation,
        output_policy: OutputPolicy,
        dithering: DitherMode,
    ) -> Result<DisplayRgbImage<u8>, PipelineError> {
        let geometry = OutputGeometry::new(image.width(), image.height(), orientation, None)?;
        render_display_srgb8_dithered_with_geometry(image, geometry, output_policy, dithering)
    }

    pub(crate) fn render_display_srgb8_cancellable_with_geometry(
        image: &LinearRgbImage<f32>,
        geometry: OutputGeometry,
        output_policy: OutputPolicy,
        cancellation: &CancellationToken,
    ) -> Result<(DisplayRgbImage<u8>, GamutMappingDiagnostics), PipelineError> {
        render_display_srgb8_dithered_cancellable_with_geometry(
            image,
            geometry,
            output_policy,
            DitherMode::None,
            cancellation,
        )
    }

    pub fn render_display_srgb8_dithered_with_geometry(
        image: &LinearRgbImage<f32>,
        geometry: OutputGeometry,
        output_policy: OutputPolicy,
        dithering: DitherMode,
    ) -> Result<DisplayRgbImage<u8>, PipelineError> {
        render_display_srgb8_dithered_cancellable_with_geometry(
            image,
            geometry,
            output_policy,
            dithering,
            &CancellationToken::new(),
        )
        .map(|(image, _)| image)
    }

    pub(crate) fn render_display_srgb8_dithered_with_geometry_and_diagnostics(
        image: &LinearRgbImage<f32>,
        geometry: OutputGeometry,
        output_policy: OutputPolicy,
        dithering: DitherMode,
    ) -> Result<(DisplayRgbImage<u8>, GamutMappingDiagnostics), PipelineError> {
        render_display_srgb8_dithered_cancellable_with_geometry(
            image,
            geometry,
            output_policy,
            dithering,
            &CancellationToken::new(),
        )
    }

    /// Convert linear Rec.2020 to Display P3 with the sRGB transfer, 8 bits per
    /// sample. Out-of-gamut colors are mapped into the P3 gamut according to
    /// `output_policy`.
    pub fn render_display_p3_8_with_geometry(
        image: &LinearRgbImage<f32>,
        geometry: OutputGeometry,
        output_policy: OutputPolicy,
        dithering: DitherMode,
    ) -> Result<DisplayRgbImage<u8>, PipelineError> {
        render_display8_cancellable(
            image,
            geometry,
            DisplayColorSpace::DISPLAY_P3,
            output_policy,
            dithering,
            &CancellationToken::new(),
        )
        .map(|(image, _)| image)
    }

    /// 8-bit output in `color_space` with gamut-mapping diagnostics, for export.
    pub(crate) fn render_display8_with_geometry_and_diagnostics(
        image: &LinearRgbImage<f32>,
        geometry: OutputGeometry,
        color_space: DisplayColorSpace,
        output_policy: OutputPolicy,
        dithering: DitherMode,
    ) -> Result<(DisplayRgbImage<u8>, GamutMappingDiagnostics), PipelineError> {
        render_display8_cancellable(
            image,
            geometry,
            color_space,
            output_policy,
            dithering,
            &CancellationToken::new(),
        )
    }

    fn render_display_srgb8_dithered_cancellable_with_geometry(
        image: &LinearRgbImage<f32>,
        geometry: OutputGeometry,
        output_policy: OutputPolicy,
        dithering: DitherMode,
        cancellation: &CancellationToken,
    ) -> Result<(DisplayRgbImage<u8>, GamutMappingDiagnostics), PipelineError> {
        render_display8_cancellable(
            image,
            geometry,
            DisplayColorSpace::SRGB,
            output_policy,
            dithering,
            cancellation,
        )
    }

    /// Shared 8-bit body for every supported display color space.
    fn render_display8_cancellable(
        image: &LinearRgbImage<f32>,
        geometry: OutputGeometry,
        color_space: DisplayColorSpace,
        output_policy: OutputPolicy,
        dithering: DitherMode,
        cancellation: &CancellationToken,
    ) -> Result<(DisplayRgbImage<u8>, GamutMappingDiagnostics), PipelineError> {
        let span = tracing::info_span!(
            "cpu.output_conversion",
            width = image.width(),
            height = image.height(),
            bit_depth = 8,
            output_width = geometry.output_dimensions().0,
            output_height = geometry.output_dimensions().1
        );
        let _guard = span.enter();
        cancellation.checkpoint()?;
        require_space(image, LinearRgbSpace::Rec2020D65)?;
        let (output_width, output_height) = geometry.output_dimensions();
        let row_stride = output_width.checked_mul(3).ok_or_else(|| {
            invalid_dimensions(output_width, output_height, 0, "RGB stride overflowed")
        })?;
        let elements = row_stride.checked_mul(output_height).ok_or_else(|| {
            invalid_dimensions(
                output_width,
                output_height,
                row_stride,
                "RGB sample count overflowed",
            )
        })?;
        let mut output = allocate_zeroed_u8(elements)?;
        let transform = DisplayOutputTransform::new(color_space.primaries);
        let diagnostics = output
            .par_chunks_mut(row_stride)
            .enumerate()
            .try_fold(
                GamutMappingDiagnostics::default,
                |mut diagnostics, (output_y, output_row)| -> Result<_, PipelineError> {
                    cancellation.checkpoint()?;
                    for (output_x, destination) in
                        output_row.as_chunks_mut::<3>().0.iter_mut().enumerate()
                    {
                        let source = geometry.sample_rgb(
                            image.data(),
                            image.row_stride(),
                            output_x,
                            output_y,
                        );
                        let (encoded, status) =
                            transform.encode([source[0], source[1], source[2]], output_policy);
                        diagnostics.record(status);
                        for (encoded, output) in encoded.into_iter().zip(destination) {
                            let dither = quantization_dither(dithering, output_x, output_y);
                            *output = (encoded * 255.0 + dither).round().clamp(0.0, 255.0) as u8;
                        }
                    }
                    Ok(diagnostics)
                },
            )
            .try_reduce(GamutMappingDiagnostics::default, |left, right| {
                Ok(left.merge(right))
            })?;
        cancellation.checkpoint()?;
        let image =
            DisplayRgbImage::new(output_width, output_height, row_stride, color_space, output)
                .map_err(PipelineError::from)?;
        Ok((image, diagnostics))
    }

    /// Convert linear Rec.2020 directly to clipped, transfer-encoded sRGB16 while
    /// physically applying the requested EXIF orientation.
    pub fn render_display_srgb16(
        image: &LinearRgbImage<f32>,
        orientation: Orientation,
        output_policy: OutputPolicy,
        dithering: DitherMode,
    ) -> Result<DisplayRgbImage<u16>, PipelineError> {
        let geometry = OutputGeometry::new(image.width(), image.height(), orientation, None)?;
        render_display_srgb16_with_geometry(image, geometry, output_policy, dithering)
    }

    /// 16-bit counterpart to [`render_display_srgb8_with_geometry`].
    pub fn render_display_srgb16_with_geometry(
        image: &LinearRgbImage<f32>,
        geometry: OutputGeometry,
        output_policy: OutputPolicy,
        dithering: DitherMode,
    ) -> Result<DisplayRgbImage<u16>, PipelineError> {
        render_display_srgb16_with_geometry_and_diagnostics(
            image,
            geometry,
            output_policy,
            dithering,
        )
        .map(|(image, _)| image)
    }

    pub(crate) fn render_display_srgb16_with_geometry_and_diagnostics(
        image: &LinearRgbImage<f32>,
        geometry: OutputGeometry,
        output_policy: OutputPolicy,
        dithering: DitherMode,
    ) -> Result<(DisplayRgbImage<u16>, GamutMappingDiagnostics), PipelineError> {
        render_display16_with_geometry_and_diagnostics(
            image,
            geometry,
            DisplayColorSpace::SRGB,
            output_policy,
            dithering,
        )
    }

    /// 16-bit output in `color_space` with gamut-mapping diagnostics, for export.
    pub(crate) fn render_display16_with_geometry_and_diagnostics(
        image: &LinearRgbImage<f32>,
        geometry: OutputGeometry,
        color_space: DisplayColorSpace,
        output_policy: OutputPolicy,
        dithering: DitherMode,
    ) -> Result<(DisplayRgbImage<u16>, GamutMappingDiagnostics), PipelineError> {
        let span = tracing::info_span!(
            "cpu.output_conversion",
            width = image.width(),
            height = image.height(),
            bit_depth = 16,
            output_width = geometry.output_dimensions().0,
            output_height = geometry.output_dimensions().1
        );
        let _guard = span.enter();
        require_space(image, LinearRgbSpace::Rec2020D65)?;
        let (output_width, output_height) = geometry.output_dimensions();
        let row_stride = output_width.checked_mul(3).ok_or_else(|| {
            invalid_dimensions(output_width, output_height, 0, "RGB stride overflowed")
        })?;
        let elements = row_stride.checked_mul(output_height).ok_or_else(|| {
            invalid_dimensions(
                output_width,
                output_height,
                row_stride,
                "RGB sample count overflowed",
            )
        })?;
        let mut output = allocate_zeroed_u16(elements)?;
        let transform = DisplayOutputTransform::new(color_space.primaries);
        let diagnostics = output
            .par_chunks_mut(row_stride)
            .enumerate()
            .fold(
                GamutMappingDiagnostics::default,
                |mut diagnostics, (output_y, output_row)| {
                    for (output_x, destination) in
                        output_row.as_chunks_mut::<3>().0.iter_mut().enumerate()
                    {
                        let source = geometry.sample_rgb(
                            image.data(),
                            image.row_stride(),
                            output_x,
                            output_y,
                        );
                        let (encoded, status) =
                            transform.encode([source[0], source[1], source[2]], output_policy);
                        diagnostics.record(status);
                        for (encoded, output) in encoded.into_iter().zip(destination) {
                            let dither = quantization_dither(dithering, output_x, output_y);
                            *output =
                                (encoded * 65_535.0 + dither).round().clamp(0.0, 65_535.0) as u16;
                        }
                    }
                    diagnostics
                },
            )
            .reduce(
                GamutMappingDiagnostics::default,
                GamutMappingDiagnostics::merge,
            );
        let image =
            DisplayRgbImage::new(output_width, output_height, row_stride, color_space, output)
                .map_err(PipelineError::from)?;
        Ok((image, diagnostics))
    }

    pub(in crate::cpu) fn quantization_dither(mode: DitherMode, x: usize, y: usize) -> f32 {
        const BAYER_8X8: [[u8; 8]; 8] = [
            [0, 32, 8, 40, 2, 34, 10, 42],
            [48, 16, 56, 24, 50, 18, 58, 26],
            [12, 44, 4, 36, 14, 46, 6, 38],
            [60, 28, 52, 20, 62, 30, 54, 22],
            [3, 35, 11, 43, 1, 33, 9, 41],
            [51, 19, 59, 27, 49, 17, 57, 25],
            [15, 47, 7, 39, 13, 45, 5, 37],
            [63, 31, 55, 23, 61, 29, 53, 21],
        ];
        match mode {
            DitherMode::None => 0.0,
            DitherMode::Ordered8x8 => (f32::from(BAYER_8X8[y & 7][x & 7]) + 0.5) / 64.0 - 0.5,
        }
    }
}

/// Validated sensor-development dimensions before user crop and orientation.
/// Backends can preflight resource limits without allocating a normalized image.
pub fn raw_crop_dimensions(
    info: &RawFileInfo,
    policy: RawCropPolicy,
) -> Result<(usize, usize), PipelineError> {
    crate::pipeline::sensor::raw_crop_dimensions(info, policy)
}

fn require_space(
    image: &LinearRgbImage<f32>,
    expected: LinearRgbSpace,
) -> Result<(), PipelineError> {
    if image.space() == expected {
        Ok(())
    } else {
        Err(PipelineError::WrongImageState {
            expected: expected.description(),
            actual: image.space().description(),
        })
    }
}

fn invalid_dimensions(
    width: usize,
    height: usize,
    row_stride: usize,
    reason: &str,
) -> PipelineError {
    PipelineError::InvalidDimensions {
        width,
        height,
        row_stride,
        reason: reason.to_owned(),
    }
}

#[cfg(test)]
use adjustments::{
    apply_adjustments, apply_camera_chroma, apply_hsl_adjustments, apply_luminance_delta,
    hsl_channel_weights, hsl_channel_weights_from_working, hsl_to_rgb, luminance, rgb_to_hsl,
};
#[cfg(test)]
use display::{
    render_display_srgb8, render_display_srgb8_dithered,
    render_display_srgb8_dithered_with_geometry_and_diagnostics, render_display_srgb16,
    render_display_srgb16_with_geometry_and_diagnostics,
    render_display16_with_geometry_and_diagnostics,
};
#[cfg(test)]
use normalize::{normalize_raw, normalize_raw_preview};
#[cfg(test)]
use white_balance::{white_balance_gains, white_balance_gains_from_calibration};

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rohditor_edit::{CameraTone, RenderingProfileSelection, ToneCurve};
    use rohditor_image::{BayerPattern, CfaColor, OrientationMap};
    use rohditor_raw::{
        CameraColorMatrix, CaptureMetadata, CfaPattern, ImageRect, LevelPattern,
        PhotometricInterpretation, RawFileInfo,
    };

    use super::*;
    use crate::standard_base_rendering_lut;
    use rohditor_demosaic::{DemosaicAlgorithm, demosaic};

    fn neutral_recipe() -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
        recipe
    }

    fn test_info(width: usize, height: usize, pattern: &str) -> RawFileInfo {
        RawFileInfo {
            format: "synthetic".to_owned(),
            make: "Rohditor".to_owned(),
            model: "Fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "Fixture".to_owned(),
            source_size_bytes: 0,
            source_identity: None,
            width,
            height,
            components_per_pixel: 1,
            source_bits_per_sample: Some(16),
            decoded_bits_per_sample: 16,
            compression: None,
            active_area: Some(ImageRect {
                x: 0,
                y: 0,
                width,
                height,
            }),
            crop_area: None,
            photometric_interpretation: PhotometricInterpretation::Cfa {
                pattern: CfaPattern {
                    name: pattern.to_owned(),
                    width: 2,
                    height: 2,
                },
            },
            black_levels: LevelPattern {
                values: vec![0.0],
                repeat_width: 1,
                repeat_height: 1,
                components_per_pixel: 1,
            },
            white_levels: vec![100.0],
            as_shot_white_balance: [Some(1.0), Some(1.0), Some(1.0), None],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: vec![CameraColorMatrix {
                illuminant: "D65".to_owned(),
                values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                origin: rohditor_raw::CameraMatrixOrigin::DecoderDatabase,
            }],
            orientation: Orientation::Normal,
            capture: CaptureMetadata::default(),
            embedded_preview: None,
        }
    }

    #[test]
    fn normalization_uses_sensor_phase_levels_and_preserves_highlights() {
        let mut info = test_info(4, 4, "RGGB");
        info.crop_area = Some(ImageRect {
            x: 1,
            y: 1,
            width: 2,
            height: 2,
        });
        info.black_levels = LevelPattern {
            values: vec![0.0, 10.0, 20.0, 30.0],
            repeat_width: 2,
            repeat_height: 2,
            components_per_pixel: 1,
        };
        info.white_levels = vec![100.0, 110.0, 120.0, 130.0];
        let mut samples = vec![0_u16; 16];
        for y in 0..4 {
            for x in 0..4 {
                let index = (y & 1) * 2 + (x & 1);
                samples[y * 4 + x] = [50, 60, 70, 80][index];
            }
        }
        samples[5] = 160;
        let frame = RawFrame {
            info,
            row_stride: 4,
            mosaic: Arc::from(samples),
        };

        let normalized = normalize_raw(&frame, RawCropPolicy::Recommended).expect("valid fixture");
        assert_eq!((normalized.width(), normalized.height()), (2, 2));
        assert_eq!(normalized.pattern(), BayerPattern::Bggr);
        assert_eq!(normalized.get(0, 0), Some(&1.3));
        assert_eq!(normalized.get(1, 0), Some(&0.5));
        assert_eq!(normalized.get(0, 1), Some(&0.5));
        assert_eq!(normalized.get(1, 1), Some(&0.5));

        let active = normalize_raw(&frame, RawCropPolicy::ActiveArea).expect("valid active area");
        assert_eq!((active.width(), active.height()), (4, 4));
        assert_eq!(active.pattern(), BayerPattern::Rggb);
    }

    #[test]
    fn normalization_supports_per_color_white_levels() {
        let mut info = test_info(2, 2, "RGGB");
        info.black_levels.values = vec![10.0];
        info.white_levels = vec![110.0, 210.0, 410.0];
        let frame = RawFrame {
            info,
            row_stride: 2,
            mosaic: Arc::from(vec![60, 110, 110, 210]),
        };
        let normalized = normalize_raw(&frame, RawCropPolicy::ActiveArea).expect("valid levels");
        assert_eq!(normalized.data(), [0.5; 4]);
    }

    #[test]
    fn preview_normalization_limits_long_edge_and_preserves_cfa_phase() {
        let width = 12;
        let height = 8;
        let info = test_info(width, height, "RGGB");
        let pattern = BayerPattern::Rggb;
        let samples = (0..height)
            .flat_map(|y| {
                (0..width).map(move |x| match pattern.color_at(x, y) {
                    CfaColor::Red => 20,
                    CfaColor::Green => 40,
                    CfaColor::Blue => 80,
                })
            })
            .collect::<Vec<_>>();
        let frame = RawFrame {
            info,
            row_stride: width,
            mosaic: Arc::from(samples),
        };

        let preview = normalize_raw_preview(&frame, RawCropPolicy::ActiveArea, 6)
            .expect("valid scaled preview");
        assert_eq!((preview.width(), preview.height()), (6, 4));
        assert_eq!(preview.pattern(), pattern);
        for y in 0..preview.height() {
            for x in 0..preview.width() {
                let expected = match pattern.color_at(x, y) {
                    CfaColor::Red => 0.2,
                    CfaColor::Green => 0.4,
                    CfaColor::Blue => 0.8,
                };
                assert_eq!(preview.get(x, y), Some(&expected));
            }
        }
    }

    #[test]
    fn preview_normalization_rejects_an_unusable_target() {
        let frame = RawFrame {
            info: test_info(4, 4, "RGGB"),
            row_stride: 4,
            mosaic: Arc::from(vec![50; 16]),
        };

        let error = normalize_raw_preview(&frame, RawCropPolicy::ActiveArea, 1)
            .expect_err("one-pixel preview target must fail");
        assert!(error.to_string().contains("at least 2 pixels"));
    }

    #[test]
    fn preview_normalization_rejects_a_one_pixel_crop_without_panicking() {
        let frame = RawFrame {
            info: test_info(1, 4, "RGGB"),
            row_stride: 1,
            mosaic: Arc::from(vec![50; 4]),
        };

        let error = normalize_raw_preview(&frame, RawCropPolicy::ActiveArea, 2_560)
            .expect_err("one-pixel crop must fail");
        assert!(error.to_string().contains("at least 2x2"));
    }

    #[test]
    fn bilinear_demosaic_reconstructs_constant_rgb_at_every_border() {
        for pattern in [
            BayerPattern::Rggb,
            BayerPattern::Bggr,
            BayerPattern::Grbg,
            BayerPattern::Gbrg,
        ] {
            let data = (0..16)
                .map(|index| {
                    let x = index % 4;
                    let y = index / 4;
                    match pattern.color_at(x, y) {
                        CfaColor::Red => 0.2,
                        CfaColor::Green => 0.4,
                        CfaColor::Blue => 0.8,
                    }
                })
                .collect();
            let mosaic = MosaicImage::new(4, 4, 4, pattern, data).expect("valid fixture");
            let rgb = demosaic(
                &mosaic,
                WhiteBalanceGains::identity(),
                DemosaicAlgorithm::Bilinear,
            )
            .expect("demosaic succeeds");
            for pixel in rgb.data().as_chunks::<3>().0 {
                assert_eq!(*pixel, [0.2, 0.4, 0.8]);
            }
        }
    }

    #[test]
    fn demosaic_is_camera_native_and_does_not_apply_white_balance() {
        let mosaic =
            MosaicImage::new(2, 2, 2, BayerPattern::Rggb, vec![0.5; 4]).expect("valid fixture");
        let rgb = demosaic(
            &mosaic,
            WhiteBalanceGains {
                red: 3.0,
                green: 1.0,
                blue: 2.0,
            },
            DemosaicAlgorithm::Bilinear,
        )
        .expect("demosaic succeeds");
        assert_eq!(rgb.pixel(0, 0), Some(&[0.5, 0.5, 0.5][..]));
    }

    #[test]
    fn manual_white_balance_is_relative_to_as_shot() {
        let info = test_info(2, 2, "RGGB");
        let gains = white_balance_gains(
            &info,
            WhiteBalance::ManualMultipliers {
                red: 0.5,
                green: 1.0,
                blue: 2.0,
            },
        )
        .expect("valid white balance");
        assert_eq!(
            gains,
            WhiteBalanceGains {
                red: 0.5,
                green: 1.0,
                blue: 2.0,
            }
        );
    }

    #[test]
    fn neutral_temperature_tint_resolves_to_a_positive_camera_balance() {
        let info = test_info(2, 2, "RGGB");
        let as_shot = white_balance_gains(&info, WhiteBalance::AsShot).expect("as-shot balance");
        let at_d65 = white_balance_gains(
            &info,
            WhiteBalance::TemperatureTint {
                temperature: 6_500.0,
                tint: 0.0,
            },
        )
        .expect("D65 temperature balance");
        assert!(
            [at_d65.red, at_d65.green, at_d65.blue]
                .into_iter()
                .all(|value| value.is_finite() && value > 0.0)
        );
        assert_eq!(as_shot, WhiteBalanceGains::identity());
    }

    #[test]
    fn temperature_tint_uses_the_calibrated_camera_basis() {
        let camera_to_xyz =
            crate::Matrix3::new([[0.90, 0.08, 0.02], [0.03, 0.94, 0.03], [0.01, 0.08, 0.91]]);
        let selection = WhiteBalance::TemperatureTint {
            temperature: 3_200.0,
            tint: 0.0,
        };
        let display_basis = white_balance_gains_from_calibration(
            [Some(1.0), Some(1.0), Some(1.0), None],
            crate::Matrix3::identity(),
            selection,
        )
        .expect("identity basis should resolve");
        let camera_basis = white_balance_gains_from_calibration(
            [Some(1.0), Some(1.0), Some(1.0), None],
            camera_to_xyz,
            selection,
        )
        .expect("calibrated basis should resolve");
        assert!(
            [camera_basis.red, camera_basis.green, camera_basis.blue]
                .into_iter()
                .all(|value| value.is_finite() && value > 0.0)
        );
        assert!(
            (camera_basis.red - display_basis.red).abs() > 1.0e-3
                || (camera_basis.blue - display_basis.blue).abs() > 1.0e-3
        );
    }

    #[test]
    fn temperature_tint_has_a_d65_fallback_without_as_shot_metadata() {
        let gains = white_balance_gains_from_calibration(
            [None; 4],
            crate::Matrix3::identity(),
            WhiteBalance::TemperatureTint {
                temperature: 5_500.0,
                tint: 0.1,
            },
        )
        .expect("D65-relative coordinates should resolve without As Shot metadata");
        assert!(
            [gains.red, gains.green, gains.blue]
                .into_iter()
                .all(|value| value.is_finite() && value > 0.0)
        );
    }

    #[test]
    fn all_white_balance_modes_have_a_d65_fallback_without_as_shot_metadata() {
        for selection in [
            WhiteBalance::AsShot,
            WhiteBalance::ManualMultipliers {
                red: 1.2,
                green: 0.9,
                blue: 0.8,
            },
        ] {
            let gains = white_balance_gains_from_calibration(
                [None; 4],
                crate::Matrix3::identity(),
                selection,
            )
            .expect("missing As Shot metadata should use the neutral basis");
            assert!(
                [gains.red, gains.green, gains.blue]
                    .into_iter()
                    .all(|value| value.is_finite() && value > 0.0)
            );
        }
    }

    #[test]
    fn partial_as_shot_metadata_remains_an_error() {
        let error = white_balance_gains_from_calibration(
            [Some(2.0), None, Some(1.5), None],
            crate::Matrix3::identity(),
            WhiteBalance::AsShot,
        )
        .expect_err("partial metadata must not be treated as absent");
        assert!(matches!(
            error,
            PipelineError::InvalidMetadata {
                field: "as_shot_white_balance",
                ..
            }
        ));
    }

    #[test]
    fn daylight_temperature_model_is_a_positive_xyz_white_point() {
        let d65 = crate::white_balance::xyz_from_temperature(6_500.0);
        assert!((d65[0] - 0.9505).abs() < 0.01);
        assert_eq!(d65[1], 1.0);
        assert!((d65[2] - 1.089).abs() < 0.01);
        for temperature in [2_000.0, 3_200.0, 6_500.0, 12_000.0] {
            assert!(
                crate::white_balance::xyz_from_temperature(temperature)
                    .into_iter()
                    .all(|value| value.is_finite() && value > 0.0)
            );
        }
    }

    #[test]
    fn exposure_neutral_is_identity_and_known_ev_is_power_of_two() {
        let source = vec![0.1, 0.2, 0.3, 0.5, 0.6, 0.7];
        let mut neutral = LinearRgbImage::new(2, 1, 6, LinearRgbSpace::Rec2020D65, source.clone())
            .expect("valid image");
        apply_adjustments(&mut neutral, &neutral_recipe()).expect("neutral adjustment");
        assert_eq!(neutral.data(), source);

        let mut raised = neutral;
        let mut recipe = neutral_recipe();
        recipe.light.exposure_ev = 2.0;
        apply_adjustments(&mut raised, &recipe).expect("exposure adjustment");
        for (actual, original) in raised.data().iter().zip(source) {
            assert_eq!(*actual, original * 4.0);
        }
    }

    #[test]
    fn standard_differs_from_neutral_and_applies_exposure_first() {
        let source = vec![0.09; 3];
        let mut standard = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, source.clone())
            .expect("valid image");
        let mut exposed = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, source.clone())
            .expect("valid image");
        let mut neutral = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, source.clone())
            .expect("valid image");

        apply_adjustments(&mut standard, &EditRecipe::default()).expect("Standard rendering");
        let mut exposed_recipe = EditRecipe::default();
        exposed_recipe.light.exposure_ev = 1.0;
        apply_adjustments(&mut exposed, &exposed_recipe).expect("exposed Standard rendering");
        apply_adjustments(&mut neutral, &neutral_recipe()).expect("Neutral rendering");

        assert_ne!(standard.data(), source);
        assert_eq!(neutral.data(), source);
        for value in exposed.data() {
            assert!((*value - crate::ROHDITOR_STANDARD_MIDDLE_GRAY).abs() < 2.0e-6);
        }
    }

    #[test]
    fn matched_replaces_the_base_rendering_instead_of_stacking_on_standard() {
        let source = vec![0.09, 0.09, 0.09, 0.4, 0.2, 0.1];
        let render = |recipe: &EditRecipe| {
            let mut image =
                LinearRgbImage::new(2, 1, 6, LinearRgbSpace::Rec2020D65, source.clone())
                    .expect("valid image");
            apply_adjustments(&mut image, recipe).expect("render");
            image
        };

        // An identity camera tone leaves the neutral values alone. If Standard
        // were still applied underneath, the luminance would be compressed
        // a second time and differ from the source.
        let mut matched = EditRecipe::default();
        matched.rendering.profile = RenderingProfileSelection::MATCHED;
        matched.rendering.camera_tone = Some(CameraTone {
            knots: vec![[0.0, 0.0], [0.5, 0.5], [1.0, 1.0]],
        });
        for (value, expected) in render(&matched).data().iter().zip(&source) {
            assert!(
                (value - expected).abs() < 1.0e-3,
                "identity tone changed {expected} to {value}"
            );
        }

        // Without a fitted look Matched uses the static fallback tone and
        // color as a pair, and differs from Standard.
        matched.rendering.camera_tone = None;
        matched.rendering.camera_chroma = None;
        assert_ne!(
            render(&matched).data(),
            render(&EditRecipe::default()).data()
        );
        let mut fallback_pair = matched.clone();
        fallback_pair.rendering.camera_tone = Some(CameraTone::static_fallback());
        fallback_pair.rendering.camera_chroma = Some(rohditor_edit::CameraChroma::STATIC_FALLBACK);
        assert_eq!(render(&matched).data(), render(&fallback_pair).data());
    }

    #[test]
    fn camera_chroma_scales_color_by_brightness_without_moving_luminance_or_grey() {
        let mut recipe = EditRecipe::default();
        recipe.rendering.profile = RenderingProfileSelection::MATCHED;
        // Identity tone isolates the chroma stage; gains fall from 2.0 in the
        // shadows to 0.5 in the highlights.
        recipe.rendering.camera_tone = Some(CameraTone {
            knots: vec![[0.0, 0.0], [0.5, 0.5], [1.0, 1.0]],
        });
        recipe.rendering.camera_chroma = Some(rohditor_edit::CameraChroma {
            gains: [2.0, 1.8, 1.6, 1.4, 1.2, 1.0, 0.8, 0.6, 0.5],
        });
        let source = vec![0.30, 0.10, 0.05, 0.18, 0.18, 0.18, 0.55, 0.45, 0.40];
        let render = |recipe: &EditRecipe| {
            let mut image =
                LinearRgbImage::new(3, 1, 9, LinearRgbSpace::Rec2020D65, source.clone())
                    .expect("valid image");
            apply_adjustments(&mut image, recipe).expect("render");
            image
        };
        let output = render(&recipe);
        let (colored, grey, bright) = (
            output.pixel(0, 0).expect("pixel"),
            output.pixel(1, 0).expect("pixel"),
            output.pixel(2, 0).expect("pixel"),
        );
        // Grey stays grey and keeps its (identity-toned) value.
        assert!(grey.iter().all(|value| (value - 0.18).abs() < 1.0e-3));
        // Luminance is preserved while the colorful pixel's channels spread out.
        let before = luminance(&source[0..3]);
        assert!((luminance(colored) - before).abs() < 1.0e-3);
        assert!(colored[0] - colored[2] > source[0] - source[2]);
        // The same relative color at higher brightness gets a smaller gain, so
        // it ends up with less relative chroma than the shadow pixel's gain.
        let relative = |pixel: &[f32], reference: &[f32]| {
            (pixel[0] - pixel[2]) / (reference[0] - reference[2])
        };
        assert!(relative(colored, &source[0..3]) > 1.0);
        assert!(relative(bright, &source[6..9]) < 1.0);

        // Other profiles ignore a stored chroma curve.
        recipe.rendering.profile = RenderingProfileSelection::STANDARD;
        let mut plain = recipe.clone();
        plain.rendering.camera_chroma = None;
        assert_eq!(render(&recipe).data(), render(&plain).data());
    }

    #[test]
    fn camera_chroma_gain_is_continuous_across_zero_luminance() {
        // A strong shadow gain, so a jump at zero luminance would be large. The fixture is the
        // out-of-gamut pixel from the Metal parity failure (#303): opposite-signed channels whose
        // Rec.2020 luminance is zero, so rounding decides which side of zero it lands on.
        let chroma = rohditor_edit::CameraChroma {
            gains: [1.7, 1.6, 1.5, 1.4, 1.3, 1.2, 1.1, 1.0, 1.0],
        };
        let base = [-0.678_f32, 0.2627, 0.0];
        // The Rec.2020 weights sum to one, so adding `offset` to every channel moves the
        // luminance by `offset`.
        let render = |offset: f32| {
            let mut pixel = base.map(|value| value + offset);
            apply_camera_chroma(&mut pixel, &chroma);
            pixel
        };
        let max_difference = |a: [f32; 3], b: [f32; 3]| {
            a.iter()
                .zip(b)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max)
        };

        // A rounding-sized luminance (what an FMA leaves instead of zero) barely moves the
        // pixel, and it lands next to the result just below zero, where no gain applies.
        let below = render(-1.0e-8);
        let above = render(1.0e-8);
        assert!(
            max_difference(below, base.map(|value| value - 1.0e-8)) < 1.0e-6,
            "{below:?}"
        );
        assert!(
            max_difference(above, below) < 1.0e-4,
            "{below:?} vs {above:?}"
        );

        // Small luminance perturbations give small output changes all along the ramp.
        for step in 0..40 {
            let level = step as f32 * 5.0e-6;
            let difference = max_difference(render(level + 1.0e-8), render(level));
            assert!(difference < 1.0e-3, "jump of {difference} at {level}");
        }

        // Above the ramp the full fitted gain applies.
        let offset = 1.0e-3;
        let lifted = render(offset);
        let gain = chroma.evaluate(linear_srgb_to_srgb(offset));
        for (value, source) in lifted.iter().zip(base) {
            let expected = offset + gain * source;
            assert!((value - expected).abs() < 1.0e-5, "{lifted:?}");
        }
    }

    #[test]
    fn standard_tonal_scaling_preserves_positive_rgb_chromaticity() {
        let source = [0.8, 0.4, 0.2];
        let mut image = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, source.to_vec())
            .expect("valid image");
        apply_adjustments(&mut image, &EditRecipe::default()).expect("Standard rendering");
        let output = image.pixel(0, 0).expect("rendered pixel");
        assert!((output[0] / output[1] - source[0] / source[1]).abs() < 1.0e-6);
        assert!((output[1] / output[2] - source[1] / source[2]).abs() < 1.0e-6);
    }

    #[test]
    fn neutral_plus_clip_preserves_the_pre_rendering_reference_and_light_follows_standard() {
        let source = vec![0.15, 0.3, 0.6, 2.0, 2.0, 2.0];
        let image = LinearRgbImage::new(2, 1, 6, LinearRgbSpace::Rec2020D65, source.clone())
            .expect("valid image");
        let direct = render_display_srgb8(&image, Orientation::Normal, OutputPolicy::ClipToSrgb)
            .expect("direct legacy output");
        let mut neutral = image.clone();
        apply_adjustments(&mut neutral, &neutral_recipe()).expect("Neutral rendering");
        let rendered =
            render_display_srgb8(&neutral, Orientation::Normal, OutputPolicy::ClipToSrgb)
                .expect("Neutral output");
        assert_eq!(rendered.data(), direct.data());

        let mut standard_then_light =
            LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, vec![2.0; 3])
                .expect("valid highlight");
        let mut recipe = EditRecipe::default();
        recipe.light.highlights = -0.5;
        let standard_value = standard_base_rendering_lut().sample(2.0);
        let expected = LightToneLut::new(&recipe.light).sample(standard_value);
        apply_adjustments(&mut standard_then_light, &recipe).expect("ordered rendering");
        assert!(
            (standard_then_light.data()[0] - expected).abs() < 2.0e-6,
            "Light controls must consume Standard's compressed result"
        );
    }

    #[test]
    fn contrast_pivot_and_saturation_grayscale_are_stable() {
        const CONTRAST_PIVOT: f32 = 0.18;
        let mut image = LinearRgbImage::new(
            2,
            1,
            6,
            LinearRgbSpace::Rec2020D65,
            vec![CONTRAST_PIVOT; 3]
                .into_iter()
                .chain([0.4; 3])
                .collect(),
        )
        .expect("valid image");
        let mut recipe = neutral_recipe();
        recipe.light.contrast = 1.0;
        recipe.color.saturation = 2.0;
        apply_adjustments(&mut image, &recipe).expect("valid adjustments");
        for value in image.pixel(0, 0).expect("pivot pixel") {
            assert!((*value - CONTRAST_PIVOT).abs() < 1.0e-6);
        }
        let gray = image.pixel(1, 0).expect("second pixel");
        assert!((gray[0] - gray[1]).abs() < 1.0e-6);
        assert!((gray[1] - gray[2]).abs() < 1.0e-6);
    }

    #[test]
    fn tonal_controls_target_shadow_and_highlight_ranges() {
        let source = vec![0.1, 0.1, 0.1, 0.9, 0.9, 0.9];
        let mut shadows = LinearRgbImage::new(2, 1, 6, LinearRgbSpace::Rec2020D65, source.clone())
            .expect("valid image");
        let mut shadows_recipe = neutral_recipe();
        shadows_recipe.light.shadows = 1.0;
        apply_adjustments(&mut shadows, &shadows_recipe).expect("shadow adjustment");
        assert!(shadows.pixel(0, 0).expect("shadow pixel")[0] > source[0]);
        assert!(shadows.pixel(1, 0).expect("highlight pixel")[0] < source[3] + 0.001);

        let mut highlights =
            LinearRgbImage::new(2, 1, 6, LinearRgbSpace::Rec2020D65, source).expect("valid image");
        let mut highlights_recipe = neutral_recipe();
        highlights_recipe.light.highlights = -1.0;
        apply_adjustments(&mut highlights, &highlights_recipe).expect("highlight adjustment");
        assert!(highlights.pixel(1, 0).expect("highlight pixel")[0] < 0.9);
        assert!(highlights.pixel(0, 0).expect("shadow pixel")[0] > 0.099);
    }

    #[test]
    fn tone_curve_regions_adjust_luminance_without_changing_neutral_color() {
        let mut image = LinearRgbImage::new(
            2,
            1,
            6,
            LinearRgbSpace::Rec2020D65,
            vec![0.2, 0.2, 0.2, 0.8, 0.8, 0.8],
        )
        .expect("valid image");
        let mut recipe = neutral_recipe();
        recipe.light.tone_curve = ToneCurve::through(&[[0.4, 0.5], [0.9, 0.85]]);
        apply_adjustments(&mut image, &recipe).expect("tone curve adjustment");
        for pixel in image.data().as_chunks::<3>().0 {
            assert!((pixel[0] - pixel[1]).abs() < 1.0e-6);
            assert!((pixel[1] - pixel[2]).abs() < 1.0e-6);
        }
        assert!(image.pixel(0, 0).expect("dark pixel")[0] > 0.2);
        assert!(image.pixel(1, 0).expect("light pixel")[0] < 0.8);
    }

    #[test]
    fn hsl_mixer_and_color_grading_change_only_the_requested_color_regions() {
        let mut image = LinearRgbImage::new(
            2,
            1,
            6,
            LinearRgbSpace::Rec2020D65,
            vec![0.9, 0.2, 0.2, 0.1, 0.1, 0.1],
        )
        .expect("valid image");
        let mut recipe = neutral_recipe();
        recipe.color.hsl.channels[0].hue = 0.5;
        recipe.color.grading.shadows[2] = 1.0;
        apply_adjustments(&mut image, &recipe).expect("color adjustment");
        let red = image.pixel(0, 0).expect("red pixel");
        let shadow = image.pixel(1, 0).expect("shadow pixel");
        assert!(red[1] > 0.2);
        assert!(shadow[2] > 0.1);
    }

    #[test]
    fn hsl_keeps_scene_linear_hdr_and_negative_range() {
        let source = [-0.25, 1.5, 2.25];
        let mut image = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, source.to_vec())
            .expect("valid HDR image");
        let mut recipe = neutral_recipe();
        recipe.color.hsl.channels[4].hue = 0.5;

        apply_adjustments(&mut image, &recipe).expect("valid HSL adjustment");
        let pixel = image.pixel(0, 0).expect("pixel remains present");
        assert!(pixel.iter().all(|value| value.is_finite()));
        assert!(pixel.iter().any(|value| *value > 1.0));
        assert!(pixel.iter().any(|value| *value < 0.0));
    }

    #[test]
    fn hsl_channel_weights_match_centers_midpoints_and_wraparound() {
        for (index, center) in HSL_CHANNEL_CENTERS.into_iter().enumerate() {
            let weights = hsl_channel_weights(center);
            for (channel, weight) in weights.into_iter().enumerate() {
                let expected = if channel == index { 1.0 } else { 0.0 };
                assert!((weight - expected).abs() < 1.0e-6);
            }
        }

        for index in 0..HSL_CHANNEL_CENTERS.len() {
            let next = (index + 1) % HSL_CHANNEL_CENTERS.len();
            let start = HSL_CHANNEL_CENTERS[index];
            let end = if next == 0 {
                1.0
            } else {
                HSL_CHANNEL_CENTERS[next]
            };
            let weights = hsl_channel_weights((start + end) * 0.5);
            assert!((weights[index] - 0.5).abs() < 1.0e-6);
            assert!((weights[next] - 0.5).abs() < 1.0e-6);
            assert!((weights.into_iter().sum::<f32>() - 1.0).abs() < 1.0e-6);
        }
    }

    #[test]
    fn equal_hsl_band_values_are_not_amplified_in_overlap_regions() {
        let source_hsl = [45.0 / 360.0, 0.5, 0.5];
        let source = hsl_to_rgb(source_hsl);
        let mut pixel = source;
        let mut adjustments = HslAdjustments::default();
        for channel in &mut adjustments.channels {
            channel.hue = 0.4;
        }

        apply_hsl_adjustments(&mut pixel, &adjustments);

        let adjusted = rgb_to_hsl(pixel);
        assert!((adjusted[0] - (source_hsl[0] + 0.05)).abs() < 1.0e-6);
    }

    #[test]
    fn hsl_mixer_does_not_assign_a_hue_to_neutral_pixels() {
        let mut pixel = [0.4; 3];
        let mut adjustments = HslAdjustments::default();
        for channel in &mut adjustments.channels {
            channel.hue = 1.0;
            channel.saturation = 1.0;
            channel.luminance = 1.0;
        }

        apply_hsl_adjustments(&mut pixel, &adjustments);

        assert_eq!(pixel, [0.4; 3]);
        assert!(hsl_channel_weights_from_working([0.4; 3]).is_none());
    }

    #[test]
    fn working_colors_map_to_the_expected_mixer_bands() {
        for (sample, expected) in [
            ([1.0, 0.0, 0.0], 0),
            ([0.0, 1.0, 0.0], 3),
            ([0.0, 0.0, 1.0], 5),
        ] {
            let weights = hsl_channel_weights_from_working(sample)
                .expect("a saturated display primary has a stable hue");
            let selected = weights
                .into_iter()
                .enumerate()
                .max_by(|(_, left), (_, right)| left.total_cmp(right))
                .map(|(index, _)| index);
            assert_eq!(selected, Some(expected));
        }
    }

    #[test]
    fn every_adjustment_stage_keeps_asymmetric_working_values_finite() {
        let mut image = LinearRgbImage::new(
            2,
            2,
            6,
            LinearRgbSpace::Rec2020D65,
            vec![
                -0.35, 0.08, 1.75, 0.02, 0.65, 1.20, 0.9, -0.1, 0.4, 1.4, 0.3, -0.2,
            ],
        )
        .expect("valid asymmetric HDR image");
        let mut recipe = neutral_recipe();
        recipe.light.exposure_ev = 1.25;
        recipe.light.contrast = -0.4;
        recipe.light.highlights = -0.7;
        recipe.light.shadows = 0.65;
        recipe.light.whites = 0.55;
        recipe.light.blacks = -0.6;
        recipe.light.tone_curve = ToneCurve::through(&[[0.2, 0.3], [0.45, 0.38], [0.85, 0.8]]);
        recipe.color.saturation = 1.45;
        recipe.color.vibrance = -0.6;
        for (index, channel) in recipe.color.hsl.channels.iter_mut().enumerate() {
            channel.hue = if index % 2 == 0 { 0.4 } else { -0.35 };
            channel.saturation = if index % 3 == 0 { 0.3 } else { -0.2 };
            channel.luminance = if index % 2 == 0 { -0.25 } else { 0.2 };
        }
        recipe.color.grading.shadows = [0.8, -0.6, 0.4];
        recipe.color.grading.midtones = [-0.5, 0.7, -0.3];
        recipe.color.grading.highlights = [0.35, -0.45, 0.65];

        apply_adjustments(&mut image, &recipe).expect("all adjustment values are valid");
        assert!(
            image.data().iter().all(|value| value.is_finite()),
            "adjustments produced a non-finite sample"
        );
    }

    #[test]
    fn tone_curve_moves_luminance_and_leaves_hdr_samples_alone() {
        let source = vec![0.05, 0.05, 0.05, 0.4, 0.2, 0.1, 1.6, 1.4, 1.2];
        let mut image = LinearRgbImage::new(3, 1, 9, LinearRgbSpace::Rec2020D65, source.clone())
            .expect("valid image");
        let mut recipe = neutral_recipe();
        recipe.light.tone_curve = ToneCurve::through(&[[0.25, 0.4], [0.6, 0.65]]);
        apply_adjustments(&mut image, &recipe).expect("valid recipe");
        let lut = ToneCurveLut::new(&recipe.light.tone_curve);
        for (pixel, before) in image.data().chunks(3).zip(source.chunks(3)) {
            let expected = lut.sample(luminance(before));
            assert!((luminance(pixel) - expected).abs() < 1.0e-5, "{pixel:?}");
        }
        assert!(luminance(&image.data()[..3]) > 0.05, "shadows are lifted");
        assert_eq!(&image.data()[6..], &source[6..], "above 1.0 is untouched");
    }

    #[test]
    fn channel_curves_move_only_their_channel_and_follow_the_luminance_curve() {
        // Asymmetric channels, with an HDR sample that must stay untouched.
        let source = vec![0.05, 0.1, 0.2, 0.4, 0.2, 0.1, 1.6, 1.4, 1.2];
        let mut image = LinearRgbImage::new(3, 1, 9, LinearRgbSpace::Rec2020D65, source.clone())
            .expect("valid image");
        let mut recipe = neutral_recipe();
        recipe.light.channel_curves.blue = ToneCurve::through(&[[0.3, 0.45], [0.7, 0.72]]);
        apply_adjustments(&mut image, &recipe).expect("valid recipe");
        let lut = ToneCurveLut::new(&recipe.light.channel_curves.blue);
        for (pixel, before) in image.data().chunks(3).zip(source.chunks(3)) {
            assert_eq!(pixel[0], before[0], "red is untouched");
            assert_eq!(pixel[1], before[1], "green is untouched");
            assert!(
                (pixel[2] - lut.sample(before[2])).abs() < 1.0e-6,
                "{pixel:?}"
            );
        }
        assert!(image.data()[2] > source[2], "blue is lifted");
        assert_eq!(&image.data()[6..], &source[6..], "above 1.0 is untouched");

        // The channel curve acts on the result of the luminance curve.
        let mut both = LinearRgbImage::new(3, 1, 9, LinearRgbSpace::Rec2020D65, source.clone())
            .expect("valid image");
        recipe.light.tone_curve = ToneCurve::through(&[[0.25, 0.4], [0.6, 0.65]]);
        apply_adjustments(&mut both, &recipe).expect("valid recipe");
        let mut luminance_only =
            LinearRgbImage::new(3, 1, 9, LinearRgbSpace::Rec2020D65, source).expect("valid image");
        recipe.light.channel_curves = Default::default();
        apply_adjustments(&mut luminance_only, &recipe).expect("valid recipe");
        for (pixel, toned) in both.data().chunks(3).zip(luminance_only.data().chunks(3)) {
            assert!((pixel[0] - toned[0]).abs() < 1.0e-6);
            assert!(
                (pixel[2] - lut.sample(toned[2])).abs() < 1.0e-6,
                "{pixel:?}"
            );
        }
    }

    #[test]
    fn light_lut_preserves_negative_working_values_without_sign_flip() {
        let source = vec![-0.4, -0.2, -0.1];
        let mut image = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, source.clone())
            .expect("valid image");
        let mut recipe = neutral_recipe();
        recipe.light.shadows = 1.0;

        apply_adjustments(&mut image, &recipe).expect("valid tonal adjustment");
        let pixel = image.pixel(0, 0).expect("pixel remains present");
        assert!(pixel.iter().all(|value| value.is_finite()));
        assert_eq!(pixel, source);
    }

    #[test]
    fn tonal_luminance_transition_is_continuous_near_black() {
        let mut below_transition = [0.15, 0.1, 0.05];
        let mut above_transition = below_transition;
        apply_luminance_delta(&mut below_transition, 0.12, 0.0099);
        apply_luminance_delta(&mut above_transition, 0.12, 0.0101);
        for (below, above) in below_transition.iter().zip(above_transition) {
            assert!((below - above).abs() < 0.01);
        }

        let mut negative_crossing = [0.15, 0.1, 0.05];
        let mut positive_crossing = negative_crossing;
        apply_luminance_delta(&mut negative_crossing, 0.12, -0.0001);
        apply_luminance_delta(&mut positive_crossing, 0.12, 0.0001);
        for (negative, positive) in negative_crossing.iter().zip(positive_crossing) {
            assert!((negative - positive).abs() < 0.001);
        }
    }

    #[test]
    fn three_way_rgb_tint_preserves_neutral_luminance() {
        let mut image =
            LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, vec![0.4, 0.4, 0.4])
                .expect("valid image");
        let mut recipe = neutral_recipe();
        recipe.color.grading.shadows[0] = 1.0;

        apply_adjustments(&mut image, &recipe).expect("valid grading adjustment");
        let pixel = image.pixel(0, 0).expect("pixel remains present");
        assert!((luminance(pixel) - 0.4).abs() < 1.0e-6);
        assert!(pixel[0] > pixel[1]);
        assert!(pixel[1] > pixel[2] - 1.0e-6);
    }

    #[test]
    fn rotate_ninety_maps_pixels_and_swaps_dimensions() {
        let values = [0.0, 0.1, 0.2, 0.3, 0.4, 0.5];
        let data = values.into_iter().flat_map(|value| [value; 3]).collect();
        let image =
            LinearRgbImage::new(2, 3, 6, LinearRgbSpace::Rec2020D65, data).expect("valid image");
        let normal = render_display_srgb8(&image, Orientation::Normal, OutputPolicy::ClipToSrgb)
            .expect("normal output");
        let rotated = render_display_srgb8(&image, Orientation::Rotate90, OutputPolicy::ClipToSrgb)
            .expect("rotated output");
        assert_eq!((rotated.width(), rotated.height()), (3, 2));
        assert_eq!(rotated.pixel(0, 0), normal.pixel(0, 2));
        assert_eq!(rotated.pixel(2, 0), normal.pixel(0, 0));
        assert_eq!(rotated.pixel(0, 1), normal.pixel(1, 2));
    }

    #[test]
    fn a_patch_that_clips_in_srgb_survives_a_display_p3_export() {
        use rohditor_color::{
            LINEAR_DISPLAY_P3_TO_XYZ_D65, XYZ_D65_TO_LINEAR_REC2020, linear_srgb_to_srgb,
        };
        // A saturated green inside Display P3 but outside sRGB.
        let p3_linear = [0.05, 0.8, 0.12];
        let working = LINEAR_DISPLAY_P3_TO_XYZ_D65
            .then(XYZ_D65_TO_LINEAR_REC2020)
            .transform(p3_linear);
        let image = LinearRgbImage::new(2, 1, 6, LinearRgbSpace::Rec2020D65, [working; 2].concat())
            .expect("valid wide-gamut fixture");
        let geometry =
            OutputGeometry::new(2, 1, Orientation::Normal, None).expect("valid output geometry");
        let render = |color_space| {
            render_display16_with_geometry_and_diagnostics(
                &image,
                geometry,
                color_space,
                OutputPolicy::ClipToSrgb,
                DitherMode::None,
            )
            .expect("16-bit output")
        };

        let (srgb, srgb_diagnostics) = render(DisplayColorSpace::SRGB);
        assert_eq!(srgb_diagnostics.clipped_fallback_pixels, 2);
        assert_eq!(srgb.data()[0], 0, "sRGB has to clip the red channel");

        let (p3, p3_diagnostics) = render(DisplayColorSpace::DISPLAY_P3);
        assert_eq!(p3.color_space(), DisplayColorSpace::DISPLAY_P3);
        assert_eq!(p3_diagnostics.in_gamut_pixels, 2);
        for (&code, linear) in p3.data()[..3].iter().zip(p3_linear) {
            let expected = (linear_srgb_to_srgb(linear) * 65_535.0).round();
            assert!(
                (f32::from(code) - expected).abs() <= 1.0,
                "{code} != {expected}"
            );
        }
    }

    #[test]
    fn output_policy_dispatch_preserves_clip_and_reports_chroma_compression() {
        let image = LinearRgbImage::new(
            2,
            1,
            6,
            LinearRgbSpace::Rec2020D65,
            vec![1.0, 0.0, 0.0, 0.18, 0.18, 0.18],
        )
        .expect("valid wide-gamut fixture");
        let geometry =
            OutputGeometry::new(2, 1, Orientation::Normal, None).expect("valid output geometry");
        let (clipped, clip_diagnostics) =
            render_display_srgb8_dithered_with_geometry_and_diagnostics(
                &image,
                geometry,
                OutputPolicy::ClipToSrgb,
                DitherMode::None,
            )
            .expect("clip output");
        let (compressed, compression_diagnostics) =
            render_display_srgb8_dithered_with_geometry_and_diagnostics(
                &image,
                geometry,
                OutputPolicy::ChromaCompressToSrgb,
                DitherMode::None,
            )
            .expect("compressed output");
        let (_, compression_16_diagnostics) = render_display_srgb16_with_geometry_and_diagnostics(
            &image,
            geometry,
            OutputPolicy::ChromaCompressToSrgb,
            DitherMode::None,
        )
        .expect("16-bit compressed output");

        assert_eq!(clipped.pixel(0, 0), Some([255, 0, 0].as_slice()));
        assert_ne!(compressed.pixel(0, 0), clipped.pixel(0, 0));
        assert_eq!(clipped.pixel(1, 0), compressed.pixel(1, 0));
        assert_eq!(clip_diagnostics.clipped_fallback_pixels, 1);
        assert_eq!(clip_diagnostics.in_gamut_pixels, 1);
        assert_eq!(compression_diagnostics.compressed_pixels, 1);
        assert_eq!(compression_diagnostics.in_gamut_pixels, 1);
        assert_eq!(compression_16_diagnostics, compression_diagnostics);
    }

    #[test]
    fn chroma_compression_is_deterministic_across_rayon_thread_counts() {
        let width = 31;
        let height = 7;
        let data = (0..width * height)
            .flat_map(|index| {
                let phase = (index % 17) as f32 / 16.0;
                [1.4 * phase, 0.8 - phase, 1.2 * (1.0 - phase)]
            })
            .collect();
        let image = LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::Rec2020D65, data)
            .expect("valid asymmetric gamut fixture");
        let geometry = OutputGeometry::new(width, height, Orientation::Normal, None)
            .expect("valid output geometry");
        let render = |threads| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .expect("test thread pool")
                .install(|| {
                    render_display_srgb8_dithered_with_geometry_and_diagnostics(
                        &image,
                        geometry,
                        OutputPolicy::ChromaCompressToSrgb,
                        DitherMode::Ordered8x8,
                    )
                    .expect("deterministic compressed output")
                })
        };
        let one = render(1);
        let four = render(4);
        assert_eq!(one.0.data(), four.0.data());
        assert_eq!(one.1, four.1);
        assert_eq!(one.1.total_pixels(), (width * height) as u64);
    }

    #[test]
    fn sixteen_bit_output_is_quantized_directly_from_float() {
        let width = 1_024;
        let data = (0..width)
            .flat_map(|index| {
                let value = index as f32 / (width - 1) as f32;
                [value; 3]
            })
            .collect();
        let image = LinearRgbImage::new(width, 1, width * 3, LinearRgbSpace::Rec2020D65, data)
            .expect("valid gradient");
        let eight = render_display_srgb8(&image, Orientation::Normal, OutputPolicy::ClipToSrgb)
            .expect("8-bit output");
        let sixteen = render_display_srgb16(
            &image,
            Orientation::Normal,
            OutputPolicy::ClipToSrgb,
            DitherMode::None,
        )
        .expect("16-bit output");

        assert!(
            sixteen
                .data()
                .iter()
                .zip(eight.data())
                .any(|(wide, narrow)| *wide != u16::from(*narrow) * 257)
        );
        let distinct = sixteen
            .data()
            .iter()
            .step_by(3)
            .copied()
            .collect::<std::collections::BTreeSet<_>>();
        assert!(distinct.len() > 256);
    }

    #[test]
    fn ordered_dithering_is_optional_and_deterministic() {
        let width = 64;
        let height = 64;
        let data = (0..width * height)
            .flat_map(|index| {
                let encoded = ((index % 31) as f32 + 0.5) / 255.0;
                let linear = crate::srgb_to_linear_srgb(encoded);
                [linear; 3]
            })
            .collect();
        let image = LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::Rec2020D65, data)
            .expect("valid dither fixture");
        let without = render_display_srgb8_dithered(
            &image,
            Orientation::Normal,
            OutputPolicy::ClipToSrgb,
            DitherMode::None,
        )
        .expect("undithered output");
        let with = render_display_srgb8_dithered(
            &image,
            Orientation::Normal,
            OutputPolicy::ClipToSrgb,
            DitherMode::Ordered8x8,
        )
        .expect("dithered output");
        let repeated = render_display_srgb8_dithered(
            &image,
            Orientation::Normal,
            OutputPolicy::ClipToSrgb,
            DitherMode::Ordered8x8,
        )
        .expect("repeated dithered output");

        assert_ne!(with.data(), without.data());
        assert_eq!(with.data(), repeated.data());
        assert!(
            with.data()
                .iter()
                .zip(without.data())
                .all(|(dithered, plain)| dithered.abs_diff(*plain) <= 1)
        );
    }

    #[test]
    fn every_exif_orientation_has_the_expected_coordinate_map() {
        type OrientationCase = (Orientation, (usize, usize), &'static [(usize, usize)]);
        let cases: [OrientationCase; 8] = [
            (
                Orientation::Normal,
                (2, 3),
                &[(0, 0), (1, 0), (0, 1), (1, 1), (0, 2), (1, 2)],
            ),
            (
                Orientation::HorizontalFlip,
                (2, 3),
                &[(1, 0), (0, 0), (1, 1), (0, 1), (1, 2), (0, 2)],
            ),
            (
                Orientation::Rotate180,
                (2, 3),
                &[(1, 2), (0, 2), (1, 1), (0, 1), (1, 0), (0, 0)],
            ),
            (
                Orientation::VerticalFlip,
                (2, 3),
                &[(0, 2), (1, 2), (0, 1), (1, 1), (0, 0), (1, 0)],
            ),
            (
                Orientation::Transpose,
                (3, 2),
                &[(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2)],
            ),
            (
                Orientation::Rotate90,
                (3, 2),
                &[(0, 2), (0, 1), (0, 0), (1, 2), (1, 1), (1, 0)],
            ),
            (
                Orientation::Transverse,
                (3, 2),
                &[(1, 2), (1, 1), (1, 0), (0, 2), (0, 1), (0, 0)],
            ),
            (
                Orientation::Rotate270,
                (3, 2),
                &[(1, 0), (1, 1), (1, 2), (0, 0), (0, 1), (0, 2)],
            ),
        ];

        for (orientation, dimensions, expected) in cases {
            let map = OrientationMap::new(2, 3, orientation).expect("valid orientation map");
            assert_eq!(map.output_dimensions(), dimensions);
            let actual = (0..dimensions.1)
                .flat_map(|y| {
                    (0..dimensions.0)
                        .map(move |x| map.source_coordinate(x, y).expect("in-range coordinate"))
                })
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "{orientation:?}");
        }
    }
}
