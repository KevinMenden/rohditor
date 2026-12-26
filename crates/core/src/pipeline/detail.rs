//! Source-resolution detail stage shared by fit previews and full-resolution
//! renders. It runs on demosaiced camera RGB, before optics, in a fixed order:
//! false-color suppression (a demosaic clean-up, so it sees the raw demosaic
//! output), chroma noise reduction, luminance noise reduction, then capture
//! sharpening. Noise is profiled once, on the stage input. On a photo above
//! about 40 MP the steps run in strips (see [`super::strips`]), with the same result.
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use rohditor_detail::{
    CHROMA_HALO, ChromaDenoise, DetailError, FalseColor, LUMA_HALO, LumaDenoise, NoiseProfiles,
    chroma_scratch_bytes, denoise_chroma, denoise_luma, estimate_noise_profiles, false_color_halo,
    false_color_scratch_bytes, luma_scratch_bytes, noise_profiles_scratch_bytes,
    suppress_false_color,
};
use rohditor_edit::{EditRecipe, FalseColorSuppression, HighlightMethod, NoiseReduction};
use rohditor_image::{LinearRgbImage, WhiteBalanceGains};
use rohditor_raw::RawFrame;

use super::detail_contract::DetailContract;
use super::strips::StripPlan;
use crate::base_render::{
    dimension_overflow, validate_working_set as check_working_set, working_set_left,
};
use crate::{CancellationToken, CaptureSharpeningContract, PipelineError, sharpening};
use crate::{DetailProvenance, detail_is_active};

#[derive(Debug, Clone)]
pub(super) struct DetailStage {
    pub provenance: Option<DetailProvenance>,
    /// Peak scratch of any step (steps run one after another).
    pub scratch_bytes: usize,
    pub false_color: Duration,
    pub chroma_noise_reduction: Duration,
    pub luminance_noise_reduction: Duration,
    pub capture_sharpening: Duration,
}

impl DetailStage {
    pub(super) const fn skipped() -> Self {
        Self {
            provenance: None,
            scratch_bytes: 0,
            false_color: Duration::ZERO,
            chroma_noise_reduction: Duration::ZERO,
            luminance_noise_reduction: Duration::ZERO,
            capture_sharpening: Duration::ZERO,
        }
    }
}

/// Noise of the input of the detail stage; `None` for an image too small to profile, whose
/// noise reduction is skipped.
#[derive(Debug, Clone, Copy)]
pub(super) struct MeasuredNoise(Option<NoiseProfiles>);

impl MeasuredNoise {
    /// `None` when the image was too small to profile.
    pub(super) const fn profiles(self) -> Option<NoiseProfiles> {
        self.0
    }

    pub(super) fn of(
        image: &LinearRgbImage<f32>,
        balance: [f32; 3],
        cancellation: &CancellationToken,
    ) -> Result<Self, PipelineError> {
        estimate_noise_profiles(image, balance, &|| cancellation.is_cancelled())
            .map(Self)
            .map_err(noise_reduction_error)
    }

    /// Scratch bytes of the measurement, zero if `recipe` reduces no noise.
    pub(super) fn scratch_bytes(
        recipe: &EditRecipe,
        width: usize,
        height: usize,
    ) -> Result<usize, PipelineError> {
        if !recipe.noise_reduction.is_active() {
            return Ok(0);
        }
        noise_profiles_scratch_bytes(width, height).ok_or_else(|| dimension_overflow(width, height))
    }
}

/// Keeps the noise of one demosaiced image from the first time it is measured. The detail settings
/// do not change it, so moving their sliders does not measure it again.
#[derive(Debug, Default)]
pub(super) struct NoiseSlot(OnceLock<MeasuredNoise>);

impl NoiseSlot {
    /// The noise of `image`, which must be the image this slot belongs to.
    pub(super) fn get_or_measure(
        &self,
        image: &LinearRgbImage<f32>,
        balance: [f32; 3],
        cancellation: &CancellationToken,
    ) -> Result<MeasuredNoise, PipelineError> {
        if let Some(noise) = self.0.get() {
            return Ok(*noise);
        }
        let noise = MeasuredNoise::of(image, balance, cancellation)?;
        Ok(*self.0.get_or_init(|| noise))
    }
}

/// What the caller of the detail stage knows about its input and the memory around it.
#[derive(Debug, Clone, Copy)]
pub(super) struct DetailContext<'a> {
    /// Bytes the scratch may take next to the live buffers; the filters run in strips to stay
    /// within it. The result does not depend on it.
    pub available: usize,
    /// Where the noise of the input is kept, if the caller keeps it.
    pub noise: Option<&'a NoiseSlot>,
}

impl DetailContext<'_> {
    /// Peak scratch bytes of the stage for a `width` x `height` source.
    pub(super) fn scratch_bytes(
        &self,
        recipe: &EditRecipe,
        width: usize,
        height: usize,
    ) -> Result<usize, PipelineError> {
        let filters = filter_scratch_bytes(recipe, width, height, self.available)?;
        let measured = self.noise.is_some_and(|slot| slot.0.get().is_some());
        let noise = if measured {
            0
        } else {
            MeasuredNoise::scratch_bytes(recipe, width, height)?
        };
        Ok(filters.max(noise))
    }
}

/// Peak scratch bytes of the active filters for a `width` x `height` source, when they may take
/// `available` bytes.
pub(super) fn filter_scratch_bytes(
    recipe: &EditRecipe,
    width: usize,
    height: usize,
    available: usize,
) -> Result<usize, PipelineError> {
    let mut peak = 0;
    if recipe.false_color.is_active() {
        let plan = false_color_strips(recipe.false_color, width, height, available)?;
        peak = peak.max(plan.scratch_bytes());
    }
    if recipe.noise_reduction.chroma_active() {
        peak = peak.max(chroma_strips(width, height, available)?.scratch_bytes());
    }
    if recipe.noise_reduction.luminance_active() {
        peak = peak.max(luma_strips(width, height, available)?.scratch_bytes());
    }
    if recipe.capture_sharpening.is_active() {
        // The ceilings do not change the size of the work.
        let capture = CaptureSharpeningContract::new(recipe.capture_sharpening, [1.0; 3])?;
        peak = peak.max(capture_strips(&capture, width, height, available)?.scratch_bytes());
    }
    Ok(peak)
}

fn false_color_strips(
    settings: FalseColorSuppression,
    width: usize,
    height: usize,
    available: usize,
) -> Result<StripPlan, PipelineError> {
    let halo = false_color_halo(settings.steps);
    StripPlan::new(width, height, halo, available, |rows| {
        false_color_scratch_bytes(width, rows)
    })
}

fn chroma_strips(
    width: usize,
    height: usize,
    available: usize,
) -> Result<StripPlan, PipelineError> {
    StripPlan::new(width, height, CHROMA_HALO, available, |rows| {
        chroma_scratch_bytes(width, rows)
    })
}

fn luma_strips(width: usize, height: usize, available: usize) -> Result<StripPlan, PipelineError> {
    StripPlan::new(width, height, LUMA_HALO, available, |rows| {
        luma_scratch_bytes(width, rows)
    })
}

fn capture_strips(
    capture: &CaptureSharpeningContract,
    width: usize,
    height: usize,
    available: usize,
) -> Result<StripPlan, PipelineError> {
    StripPlan::new(width, height, capture.halo(), available, |rows| {
        sharpening::scratch_bytes(width, rows).ok()
    })
}

pub(super) fn validate_working_set(
    frame: &RawFrame,
    recipe: &EditRecipe,
) -> Result<(), PipelineError> {
    recipe.false_color.validate()?;
    recipe.noise_reduction.validate()?;
    recipe.capture_sharpening.validate()?;
    if detail_is_active(recipe) {
        let (width, height) = (frame.info.width, frame.info.height);
        let live = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(3 * size_of::<f32>()))
            .and_then(|n| {
                frame
                    .mosaic
                    .len()
                    .checked_mul(size_of::<u16>())
                    .and_then(|raw| n.checked_add(raw))
            })
            .ok_or_else(|| dimension_overflow(width, height))?;
        let context = DetailContext {
            available: working_set_left(live),
            noise: None,
        };
        let scratch = context.scratch_bytes(recipe, width, height)?;
        check_working_set(live.saturating_add(scratch))?;
    }
    Ok(())
}

/// Run the active detail steps in place on camera-native RGB.
///
/// `balance` is the as-shot demosaic balance (noise reduction splits color
/// against it, so white-balance edits never invalidate the result) and
/// `gains` the user's white balance (it only shapes the highlight ceilings).
pub(super) fn apply(
    image: &mut LinearRgbImage<f32>,
    recipe: &EditRecipe,
    balance: WhiteBalanceGains,
    gains: WhiteBalanceGains,
    context: DetailContext<'_>,
    cancellation: &CancellationToken,
) -> Result<DetailStage, PipelineError> {
    let provenance = DetailProvenance::for_recipe(recipe);
    if provenance.is_none() {
        cancellation.checkpoint()?;
        return Ok(DetailStage::skipped());
    }
    let mut stage = DetailStage {
        provenance,
        scratch_bytes: context.scratch_bytes(recipe, image.width(), image.height())?,
        ..DetailStage::skipped()
    };
    let contract = DetailContract::new(recipe, balance, gains)?;
    run_steps(image, &contract, context, cancellation, &mut stage)?;
    Ok(stage)
}

/// Run the steps of `contract` in order, booking their times to `stage`.
pub(super) fn run_steps(
    image: &mut LinearRgbImage<f32>,
    contract: &DetailContract,
    context: DetailContext<'_>,
    cancellation: &CancellationToken,
    stage: &mut DetailStage,
) -> Result<(), PipelineError> {
    let (balance, levels) = (contract.balance(), contract.ceilings());
    let (width, height) = (image.width(), image.height());
    let available = context.available;
    let settings = contract.noise_reduction();
    // Profile before any step edits the image, so executors that work on
    // tiles can profile once up front too. Images too small to profile skip
    // noise reduction.
    let noise = if settings.is_active() {
        let started = Instant::now();
        let noise = match context.noise {
            Some(slot) => slot.get_or_measure(image, balance, cancellation)?,
            None => MeasuredNoise::of(image, balance, cancellation)?,
        };
        // The profile serves both steps; its time is booked to the first one.
        let first = if settings.chroma_active() {
            &mut stage.chroma_noise_reduction
        } else {
            &mut stage.luminance_noise_reduction
        };
        *first += started.elapsed();
        noise.0
    } else {
        None
    };
    if contract.false_color().is_active() {
        let started = Instant::now();
        let params = FalseColor {
            steps: contract.false_color().steps,
            balance,
            ceilings: levels,
        };
        false_color_strips(contract.false_color(), width, height, available)?.run(
            image,
            |window, _| {
                suppress_false_color(window, params, &|| cancellation.is_cancelled())
                    .map_err(|error| detail_error("false_color", error))
            },
        )?;
        stage.false_color = started.elapsed();
    }
    if let Some(noise) = noise {
        let work = NoiseWork {
            settings,
            balance,
            ceilings: levels,
            noise,
        };
        reduce_noise(image, work, available, cancellation, stage)?;
    }
    let capture = contract.capture();
    if capture.settings().is_active() {
        let started = Instant::now();
        capture_strips(capture, width, height, available)?.run(image, |window, first_row| {
            capture
                .apply_cpu(window, cancellation)
                .map_err(|error| in_image_rows(error, first_row))
        })?;
        stage.capture_sharpening = started.elapsed();
    }
    cancellation.checkpoint()?;
    Ok(())
}

/// The settings and measurements both noise filters run with.
struct NoiseWork {
    settings: NoiseReduction,
    balance: [f32; 3],
    ceilings: [f32; 3],
    noise: NoiseProfiles,
}

/// Chroma, then luminance noise reduction, both driven by the profiles of
/// the stage input.
fn reduce_noise(
    image: &mut LinearRgbImage<f32>,
    work: NoiseWork,
    available: usize,
    cancellation: &CancellationToken,
    stage: &mut DetailStage,
) -> Result<(), PipelineError> {
    let NoiseWork {
        settings,
        balance,
        ceilings,
        noise,
    } = work;
    let is_cancelled = || cancellation.is_cancelled();
    let (width, height) = (image.width(), image.height());
    if settings.chroma_active() {
        let started = Instant::now();
        let params = ChromaDenoise {
            strength: settings.chroma,
            balance,
            ceilings,
            noise,
        };
        chroma_strips(width, height, available)?.run(image, |window, _| {
            denoise_chroma(window, params, &is_cancelled).map_err(noise_reduction_error)
        })?;
        stage.chroma_noise_reduction += started.elapsed();
    }
    if settings.luminance_active() {
        let started = Instant::now();
        let params = LumaDenoise {
            strength: settings.luminance,
            detail: settings.luminance_detail,
            balance,
            ceilings,
            noise: noise.luma,
        };
        luma_strips(width, height, available)?.run(image, |window, _| {
            denoise_luma(window, params, &is_cancelled).map_err(noise_reduction_error)
        })?;
        stage.luminance_noise_reduction += started.elapsed();
    }
    Ok(())
}

/// Report a bad pixel of a window that starts at `first_row` where it is in the image.
fn in_image_rows(error: PipelineError, first_row: usize) -> PipelineError {
    match error {
        PipelineError::NonFiniteImageData { stage, x, y } => PipelineError::NonFiniteImageData {
            stage,
            x,
            y: y + first_row,
        },
        other => other,
    }
}

fn noise_reduction_error(error: DetailError) -> PipelineError {
    detail_error("noise_reduction", error)
}

fn detail_error(field: &'static str, error: DetailError) -> PipelineError {
    match error {
        DetailError::Cancelled => PipelineError::Cancelled,
        other => PipelineError::InvalidRecipe {
            field,
            reason: other.to_string(),
        },
    }
}

pub(super) fn ceilings(recipe: &EditRecipe, gains: WhiteBalanceGains) -> [f32; 3] {
    match recipe.raw.highlights.method {
        HighlightMethod::Clip => {
            let ceiling =
                recipe.raw.highlights.clip.threshold * gains.red.min(gains.green).min(gains.blue);
            [
                ceiling / gains.red,
                ceiling / gains.green,
                ceiling / gains.blue,
            ]
        }
        HighlightMethod::Opposed => [recipe.raw.highlights.opposed.detection_threshold; 3],
        HighlightMethod::Off => [1.0; 3],
    }
}

#[cfg(test)]
mod tests {
    use rohditor_edit::CaptureSharpening;
    use rohditor_image::LinearRgbSpace;

    use super::*;

    const ROOMY: DetailContext<'_> = DetailContext {
        available: usize::MAX,
        noise: None,
    };

    /// Noise on a colored ramp with hard edges and a blown patch, so every filter has work.
    fn noisy_image(width: usize, height: usize) -> LinearRgbImage<f32> {
        let mut state = 0x2545_f491_u32;
        let mut noise = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as f32 / u32::MAX as f32 - 0.5
        };
        let mut data = Vec::with_capacity(width * height * 3);
        for y in 0..height {
            for x in 0..width {
                let edge = if (x / 11 + y / 17) % 2 == 0 { 0.3 } else { 0.0 };
                let level = if x < 6 && y % 90 < 6 {
                    1.2
                } else {
                    0.1 + 0.3 * y as f32 / height as f32 + edge
                };
                data.extend([0.5, 1.0, 0.7].map(|channel| channel * level + 0.06 * noise()));
            }
        }
        LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::CameraNative, data)
            .expect("image")
    }

    /// Runs `filter` at once and in strips of `plan`, and compares every bit.
    fn assert_strips_match(
        name: &str,
        plan: StripPlan,
        filter: impl Fn(&mut LinearRgbImage<f32>) -> Result<(), PipelineError>,
    ) {
        let input = noisy_image(97, 331);
        let mut whole = input.clone();
        filter(&mut whole).expect("whole");
        assert_ne!(whole, input, "{name} has work to do");
        for rows in [40, 150] {
            let mut strips = input.clone();
            plan.in_strips_of(rows)
                .run(&mut strips, |window, _| filter(window))
                .expect("strips");
            let bits =
                |image: &LinearRgbImage<f32>| image.data().iter().map(|v| v.to_bits()).collect();
            let (whole, strips): (Vec<u32>, Vec<u32>) = (bits(&whole), bits(&strips));
            assert!(whole == strips, "{name} differs in strips of {rows} rows");
        }
    }

    #[test]
    fn every_step_is_bit_identical_in_strips() {
        let (width, height) = (97, 331);
        let (balance, ceilings) = ([2.0, 1.0, 1.4], [1.0; 3]);
        let never = || false;
        let noise = estimate_noise_profiles(&noisy_image(width, height), balance, &never)
            .expect("noise")
            .expect("large enough to profile");

        let settings = FalseColorSuppression { steps: 3 };
        assert_strips_match(
            "false color",
            false_color_strips(settings, width, height, usize::MAX).expect("plan"),
            |image| {
                let params = FalseColor {
                    steps: settings.steps,
                    balance,
                    ceilings,
                };
                suppress_false_color(image, params, &never).map_err(noise_reduction_error)
            },
        );
        assert_strips_match(
            "chroma noise reduction",
            chroma_strips(width, height, usize::MAX).expect("plan"),
            |image| {
                let params = ChromaDenoise {
                    strength: 1.0,
                    balance,
                    ceilings,
                    noise,
                };
                denoise_chroma(image, params, &never).map_err(noise_reduction_error)
            },
        );
        assert_strips_match(
            "luminance noise reduction",
            luma_strips(width, height, usize::MAX).expect("plan"),
            |image| {
                let params = LumaDenoise {
                    strength: 1.0,
                    detail: 0.5,
                    balance,
                    ceilings,
                    noise: noise.luma,
                };
                denoise_luma(image, params, &never).map_err(noise_reduction_error)
            },
        );
        let sharpening = CaptureSharpening {
            enabled: true,
            amount: 1.0,
            radius: 1.2,
            noise_protection: 0.0,
        };
        let capture = CaptureSharpeningContract::new(sharpening, ceilings).expect("contract");
        assert_strips_match(
            "capture sharpening",
            capture_strips(&capture, width, height, usize::MAX).expect("plan"),
            |image| capture.apply_cpu(image, &CancellationToken::new()),
        );
    }

    #[test]
    fn detail_of_a_61_megapixel_photo_fits_the_working_set() {
        // Sony A7R IV: the RAW and one RGB image stay alive next to the scratch.
        let (width, height) = (9_600, 6_376);
        let live = width * height * (size_of::<u16>() + 3 * size_of::<f32>());
        let mut recipe = EditRecipe::default();
        recipe.false_color.steps = 1;
        recipe.noise_reduction.chroma = 0.5;
        recipe.noise_reduction.luminance = 0.5;
        recipe.capture_sharpening.enabled = true;
        let context = DetailContext {
            available: working_set_left(live),
            noise: None,
        };
        let scratch = context
            .scratch_bytes(&recipe, width, height)
            .expect("scratch");
        assert!(live + scratch <= crate::CPU_WORKING_SET_LIMIT_BYTES);
    }

    #[test]
    fn a_bad_pixel_is_reported_at_its_row_of_the_image() {
        let error = in_image_rows(
            PipelineError::NonFiniteImageData {
                stage: "capture sharpening",
                x: 3,
                y: 5,
            },
            100,
        );
        assert!(matches!(
            error,
            PipelineError::NonFiniteImageData { x: 3, y: 105, .. }
        ));
    }

    #[test]
    fn false_color_runs_alone_and_leaves_green_and_inactive_recipes_untouched() {
        // Neutral ramp with one magenta speck (red and blue up, green alone).
        let (w, h) = (9, 7);
        let mut data: Vec<f32> = (0..w * h)
            .flat_map(|i| [0.2 + 0.01 * (i % w) as f32; 3])
            .collect();
        let speck = (3 * w + 4) * 3;
        data[speck] += 0.4;
        data[speck + 2] += 0.4;
        let input =
            LinearRgbImage::new(w, h, w * 3, LinearRgbSpace::CameraNative, data).expect("image");
        let balance = WhiteBalanceGains::identity();
        let token = CancellationToken::new();

        // Steps = 0 does no work and leaves the image bit-identical.
        let mut image = input.clone();
        let stage = apply(
            &mut image,
            &EditRecipe::default(),
            balance,
            balance,
            ROOMY,
            &token,
        )
        .expect("apply");
        assert!(stage.provenance.is_none());
        assert_eq!(image, input);

        let mut recipe = EditRecipe::default();
        recipe.false_color.steps = 1;
        let stage = apply(&mut image, &recipe, balance, balance, ROOMY, &token).expect("apply");
        assert_eq!(
            stage.provenance.and_then(|p| p.false_color),
            Some(recipe.false_color)
        );
        assert!(
            stage
                .provenance
                .is_some_and(|p| p.noise_reduction.is_none())
        );
        assert!(stage.scratch_bytes > 0);
        assert!(stage.chroma_noise_reduction.is_zero() && stage.capture_sharpening.is_zero());
        assert_ne!(image, input);
        for y in 0..h {
            for x in 0..w {
                let (a, b) = (
                    image.pixel(x, y).expect("pixel"),
                    input.pixel(x, y).expect("pixel"),
                );
                assert_eq!(a[1], b[1], "green is kept at ({x},{y})");
            }
        }
        // The speck is gone: red and blue are back on the green ramp.
        let fixed = image.pixel(4, 3).expect("pixel");
        assert!((fixed[0] - fixed[1]).abs() < 1e-5 && (fixed[2] - fixed[1]).abs() < 1e-5);
    }

    #[test]
    fn provenance_ignores_the_parked_texture_setting() {
        let mut recipe = EditRecipe::default();
        assert_eq!(DetailProvenance::for_recipe(&recipe), None);
        // False color is detail work of its own.
        recipe.false_color.steps = 2;
        let false_color = DetailProvenance::for_recipe(&recipe).expect("active");
        assert_eq!(false_color.false_color, Some(recipe.false_color));
        assert!(false_color.noise_reduction.is_none());
        recipe.false_color.steps = 3;
        assert_ne!(DetailProvenance::for_recipe(&recipe), Some(false_color));
        recipe.false_color.steps = 0;
        // Texture preservation alone is not work.
        recipe.noise_reduction.luminance_detail = 0.9;
        assert_eq!(DetailProvenance::for_recipe(&recipe), None);
        recipe.noise_reduction.chroma = 0.4;
        let chroma_only = DetailProvenance::for_recipe(&recipe);
        recipe.noise_reduction.luminance_detail = 0.1;
        assert_eq!(DetailProvenance::for_recipe(&recipe), chroma_only);
        // Once luminance reduction runs, the setting is part of the work.
        recipe.noise_reduction.luminance = 0.5;
        let low = DetailProvenance::for_recipe(&recipe);
        recipe.noise_reduction.luminance_detail = 0.9;
        assert_ne!(DetailProvenance::for_recipe(&recipe), low);
    }
}
