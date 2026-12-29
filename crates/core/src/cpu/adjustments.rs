//! Scene-linear exposure, rendering-profile, Light, HSL, and grading stages. Black and white
//! mode, which can take the place of the color stages, is in `black_and_white.rs`.

use rayon::prelude::*;
use rohditor_color::local_white_balance_gains;
use rohditor_edit::{
    BlackAndWhiteAdjustments, ChannelCurveLuts, ColorGradingAdjustments, EditRecipe,
    HSL_CHANNEL_COUNT, HslAdjustments, LightToneLut, ToneCurveLut,
};
use rohditor_image::{LinearRgbImage, LinearRgbSpace};

use super::black_and_white::apply_black_and_white;
use super::common::{invalid_dimensions, luminance, require_space};
use super::local_stage::{LocalStage, PresenceOffsets, RowAlphas, SceneTerms};
use super::lut::LutStage;
use super::refined_masks::{RefineSource, RefinedMaskCache};
use super::rendition::Rendition;
use crate::loaded_assets::LoadedAssets;
use crate::plugin_stage::{PluginStageCache, apply_plugin_edits};
use crate::{CancellationToken, PipelineError, base_rendering_lut};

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
// Saturation distance (1 - min / max after offset) over which the HSL mixer fades in from gray.
// Wider than 0.05 so noisy grays or faint casts in linear Rec.2020 are not shifted strongly.
const HSL_CHROMA_FADE_END: f32 = 0.1;
// Minimum saturation distance for the mixer's color picker to assign a hue band.
const HSL_PICKER_MIN_CHROMA: f32 = 0.02;
// Blend into additive luminance changes near black instead of allowing a
// ratio to magnify tiny numerical differences. The continuous transition also
// keeps half-float source quantization from changing the visible result.
const LUMINANCE_RATIO_TRANSITION: f32 = 0.02;

/// Apply global adjustments in their documented fixed order.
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
        &LoadedAssets::default(),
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
    apply_adjustments_with_local(
        image,
        recipe,
        local.as_ref(),
        Rendition::Sdr,
        &LoadedAssets::default(),
        cancellation,
    )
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
///
/// `assets` holds the recipe's LUT, the last step of the per-pixel chain, and the plugins that
/// run its plugin edits between that chain and presence. The public stage functions pass none:
/// LUTs and plugin edits need the render paths of `CpuPipeline`.
pub(crate) fn apply_adjustments_with_local(
    image: &mut LinearRgbImage<f32>,
    recipe: &EditRecipe,
    local: Option<&LocalStage>,
    rendition: Rendition,
    assets: &LoadedAssets,
    cancellation: &CancellationToken,
) -> Result<(), PipelineError> {
    let local_presence =
        apply_per_pixel_adjustments(image, recipe, local, rendition, assets, cancellation)?;
    apply_post_per_pixel_adjustments(image, recipe, local_presence.as_ref(), assets, cancellation)
}

/// Plugin edits and presence (texture, clarity, dehaze), which follow the per-pixel chain.
pub(crate) fn apply_post_per_pixel_adjustments(
    image: &mut LinearRgbImage<f32>,
    recipe: &EditRecipe,
    local_presence: Option<&PresenceOffsets>,
    assets: &LoadedAssets,
    cancellation: &CancellationToken,
) -> Result<(), PipelineError> {
    // Plugin adjustments see the rendered values of the whole frame, so they follow the
    // per-pixel chain too. The local presence offsets were measured before it and stay.
    apply_plugin_edits(image, recipe, &assets.plugins, cancellation)?;
    cancellation.checkpoint()?;
    // Texture, clarity and dehaze look at neighbourhoods, so they follow the per-pixel
    // chain (local adjustments included) rather than being part of it.
    crate::cpu::presence::apply_recipe_presence(image, recipe, local_presence, cancellation)
}

/// [`apply_adjustments_with_local`] for a preview that keeps the work up to the plugins in
/// `cache`. With a [`PluginStageCache::has_input`], the per-pixel chain is skipped: only the size
/// of `image` matters then, not its pixels, and `local` is not used.
pub(crate) fn apply_adjustments_cached(
    image: &mut LinearRgbImage<f32>,
    recipe: &EditRecipe,
    local: Option<&LocalStage>,
    assets: &LoadedAssets,
    cache: &mut PluginStageCache,
    cancellation: &CancellationToken,
) -> Result<(), PipelineError> {
    if !cache.has_input() {
        let local_presence = apply_per_pixel_adjustments(
            image,
            recipe,
            local,
            Rendition::Sdr,
            assets,
            cancellation,
        )?;
        cache.set_input(image.clone(), local_presence);
    }
    cache.apply_plugin_edits(image, recipe, &assets.plugins, cancellation)?;
    cancellation.checkpoint()?;
    crate::cpu::presence::apply_recipe_presence(image, recipe, cache.local_presence(), cancellation)
}

/// The adjustment stage up to the plugins. Returns the presence offsets of the mask layers, which
/// are measured on the frame as it enters the stage.
pub(crate) fn apply_per_pixel_adjustments(
    image: &mut LinearRgbImage<f32>,
    recipe: &EditRecipe,
    local: Option<&LocalStage>,
    rendition: Rendition,
    assets: &LoadedAssets,
    cancellation: &CancellationToken,
) -> Result<Option<PresenceOffsets>, PipelineError> {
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
        vibrance = recipe.color.vibrance,
        black_and_white = recipe.color.black_and_white.enabled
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
    let lut = (assets.luts.active(recipe))
        .map(|(lut, amount)| LutStage::new(lut, amount, rendition))
        .transpose()?;
    let chain = PixelChain::new(
        recipe,
        reference_chain.exposure_gain,
        rendering,
        rendition,
        lut,
    );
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
    Ok(local_presence)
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
    /// While it is on, saturation, vibrance and `hsl` are left out.
    black_and_white: Option<&'a BlackAndWhiteAdjustments>,
    grading: Option<&'a ColorGradingAdjustments>,
    lut: Option<LutStage<'a>>,
}

impl<'a> PixelChain<'a> {
    fn new(
        recipe: &'a EditRecipe,
        exposure_gain: f32,
        rendering: &'a BaseRendering,
        rendition: Rendition,
        lut: Option<LutStage<'a>>,
    ) -> Self {
        let light = &recipe.light;
        let color = &recipe.color;
        let tone_sliders = light.tone_sliders();
        let light_tone_lut =
            (!tone_sliders.is_neutral()).then(|| LightToneLut::from_sliders(tone_sliders));
        let tone_curve_lut =
            (!light.tone_curve.is_identity()).then(|| ToneCurveLut::new(&light.tone_curve));
        let channel_curve_luts = ChannelCurveLuts::new(&light.channel_curves);
        let in_color = !color.black_and_white.enabled;
        let has_saturation =
            in_color && ((color.saturation - 1.0).abs() > f32::EPSILON || color.vibrance != 0.0);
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
            hsl: (in_color && !color.hsl.is_neutral()).then_some(&color.hsl),
            black_and_white: (!in_color).then_some(&color.black_and_white),
            grading: (!color.grading.is_neutral()).then_some(&color.grading),
            lut,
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
        if let Some(black_and_white) = self.black_and_white {
            apply_black_and_white(pixel, black_and_white);
        }
        if let Some(grading) = self.grading {
            apply_color_grading(pixel, grading);
        }
        if let Some(lut) = &self.lut {
            lut.apply(pixel);
        }
    }
}

/// The part of the adjustment chain that range masks measure: the global exposure and the
/// base rendering, before Light, Color and every local term.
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

/// The base rendering of the recipe's profile: its tone curve, or nothing for Neutral.
struct BaseRendering {
    lut: Option<std::borrow::Cow<'static, crate::BaseRenderingLut>>,
}

impl BaseRendering {
    /// The SDR base rendering of `recipe`.
    fn new(recipe: &EditRecipe) -> Self {
        Self {
            lut: base_rendering_lut(&recipe.rendering),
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
        Ok(Self { lut })
    }

    fn apply(&self, pixel: &mut [f32]) {
        if let Some(base_rendering_lut) = &self.lut {
            apply_base_rendering(pixel, base_rendering_lut);
        }
    }
}

/// How much of the hue the base tone curve keeps: 1 keeps the middle channel's relative
/// position between the other two, 0 curves each channel on its own. Fully kept, a blue sky
/// that bleaches toward white turns violet; curved per channel, it turns cyan. Halfway, blues
/// had the hue of the camera JPEGs on 17 test photos. `preview.wgsl` has the same value.
pub const BASE_RENDERING_HUE_PRESERVATION: f32 = 0.5;

/// Apply the base tone curve to RGB.
///
/// The curve maps the largest and the smallest channel. The middle one is a mix of the value
/// that keeps the hue (as the DNG SDK's `RefBaselineRGBTone` and RawTherapee's film-like mode
/// do) and its own curve value, see [`BASE_RENDERING_HUE_PRESERVATION`]. Contrast therefore
/// adds saturation in the midtones and highlights bleach toward white, as in a camera JPEG.
/// A channel that is not negative never becomes negative, so the curve cannot push a color out
/// of the working gamut.
pub(super) fn apply_base_rendering(pixel: &mut [f32], lut: &crate::BaseRenderingLut) {
    if pixel.iter().any(|value| !value.is_finite()) {
        return;
    }
    let maximum = pixel[0].max(pixel[1]).max(pixel[2]);
    let minimum = pixel[0].min(pixel[1]).min(pixel[2]);
    let toned_maximum = lut.sample(maximum);
    let toned_minimum = lut.sample(minimum);
    let range = maximum - minimum;
    if range <= 0.0 {
        pixel.fill(toned_maximum);
        return;
    }
    let toned_range = toned_maximum - toned_minimum;
    for value in pixel.iter_mut() {
        let hue_kept = toned_minimum + toned_range * ((*value - minimum) / range);
        let curved = lut.sample(*value);
        *value = curved + BASE_RENDERING_HUE_PRESERVATION * (hue_kept - curved);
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
    let black = lut.black();
    if !target.is_finite() || (black == 0.0 && (target - current).abs() <= f32::EPSILON) {
        return;
    }
    // Lifted black is added as gray, and only the rest of the tone scales the pixel. Scaling a
    // pixel near black up to the lifted tone would blow its noise up into color speckles.
    apply_luminance_delta(pixel, current, target - black);
    if black != 0.0 {
        for value in pixel {
            *value += black;
        }
    }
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
    let normalized = [shifted[0] / scale, shifted[1] / scale, shifted[2] / scale];
    let [mut hue, mut saturation, mut lightness] = rgb_to_hsl(normalized);
    // Hue is undefined for a neutral pixel. Fade the mixer in over the first
    // small amount of chroma so luminance edits cannot accidentally target
    // gray pixels through the arbitrary red/zero hue returned by rgb_to_hsl.
    // The brightest channel is 1 now, which makes HSL saturation 1 for every
    // color but gray; measure saturation as 1 - min instead.
    let chroma = 1.0 - normalized[0].min(normalized[1]).min(normalized[2]);
    let chroma_weight = smoothstep(0.0, HSL_CHROMA_FADE_END, chroma);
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
    let normalized = shifted.map(|value| value / scale);
    let chroma = 1.0 - normalized[0].min(normalized[1]).min(normalized[2]);
    if chroma < HSL_PICKER_MIN_CHROMA {
        return None;
    }
    let [hue, ..] = rgb_to_hsl(normalized);
    Some(hsl_channel_weights(hue))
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
