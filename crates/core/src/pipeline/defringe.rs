//! Source-resolution defringe, the first step of the spatial stage: it runs
//! after optics (lateral CA is already corrected there, leaving axial
//! fringes) and before area reduction (fringes are 1-3 source pixels wide and
//! reduction would smear them).
//!
//! Unlike the detail stage it is not cached with the captured source: it sits
//! behind optics, so a change only re-runs this step and what follows. Like the detail stage it
//! runs in strips (see [`super::strips`]) when little memory is left, with the same result.
use std::time::{Duration, Instant};

use rohditor_detail::{
    DEFRINGE_HALO, DetailError, FringeColor, FringeRemoval, defringe_scratch_bytes,
    estimate_luma_noise, luma_noise_scratch_bytes, remove_fringes,
};
use rohditor_edit::{CameraProfileSelection, Defringe, EditRecipe, WhiteBalance};
use rohditor_image::{CameraCalibration, LinearRgbImage, WhiteBalanceGains};

use super::strips::StripPlan;
use crate::base_render::dimension_overflow;
use crate::color::resolve_camera_color;
use crate::{CancellationToken, PipelineError};

/// Bump when the defringe output changes for the same settings.
pub const DEFRINGE_ALGORITHM_VERSION: u16 = 2;

/// Settings and implementation identity of the defringe step that ran.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DefringeProvenance {
    pub settings: Defringe,
    pub version: u16,
}

impl DefringeProvenance {
    /// `None` when the recipe has no active defringe.
    #[must_use]
    pub fn for_recipe(recipe: &EditRecipe) -> Option<Self> {
        recipe.defringe.is_active().then_some(Self {
            settings: recipe.defringe,
            version: DEFRINGE_ALGORITHM_VERSION,
        })
    }
}

/// Peak scratch bytes of defringe for a `width` x `height` source when it may take `available`
/// bytes (0 when off).
pub(super) fn scratch_bytes(
    recipe: &EditRecipe,
    width: usize,
    height: usize,
    available: usize,
) -> Result<usize, PipelineError> {
    if !recipe.defringe.is_active() {
        return Ok(0);
    }
    let noise =
        luma_noise_scratch_bytes(width, height).ok_or_else(|| dimension_overflow(width, height))?;
    Ok(strips(width, height, available)?.scratch_bytes().max(noise))
}

fn strips(width: usize, height: usize, available: usize) -> Result<StripPlan, PipelineError> {
    StripPlan::new(width, height, DEFRINGE_HALO, available, |rows| {
        defringe_scratch_bytes(width, rows)
    })
}

/// Everything an independent executor (the GPU) needs to run defringe
/// exactly as [`apply`] does. Noise is profiled by the executor, from the
/// image it defringes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DefringeContract {
    purple: FringeColor,
    green: FringeColor,
    balance: [f32; 3],
    to_rec2020: [[f32; 3]; 3],
    ceilings: [f32; 3],
}

impl DefringeContract {
    /// `balance` is the as-shot demosaic balance and `ceilings` the detail
    /// stage's highlight ceilings. Hue is judged in the as-shot rendering
    /// of `calibration`, which keeps the result independent of white-balance
    /// edits; a large white-balance change therefore shifts which colors the
    /// final image shows as purple or green relative to the configured ranges.
    pub fn new(
        settings: Defringe,
        calibration: &CameraCalibration,
        profile: &CameraProfileSelection,
        balance: [f32; 3],
        ceilings: [f32; 3],
    ) -> Result<Self, PipelineError> {
        let as_shot = resolve_camera_color(calibration, profile, WhiteBalance::AsShot)?;
        let color = |amount: f32, hue: [f32; 2]| FringeColor { amount, hue };
        Ok(Self {
            purple: color(settings.purple_amount, settings.purple_hue),
            green: color(settings.green_amount, settings.green_hue),
            balance,
            to_rec2020: as_shot.camera_to_linear_rec2020.values(),
            ceilings,
        })
    }

    #[must_use]
    pub const fn purple(&self) -> FringeColor {
        self.purple
    }

    #[must_use]
    pub const fn green(&self) -> FringeColor {
        self.green
    }

    #[must_use]
    pub const fn balance(&self) -> [f32; 3] {
        self.balance
    }

    /// Row-major matrix from balanced camera RGB to linear Rec.2020.
    #[must_use]
    pub const fn to_rec2020(&self) -> [[f32; 3]; 3] {
        self.to_rec2020
    }

    #[must_use]
    pub const fn ceilings(&self) -> [f32; 3] {
        self.ceilings
    }

    /// Whether any color is corrected.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.purple.amount > 0.0 || self.green.amount > 0.0
    }

    /// Run defringe on the CPU, the reference every executor is qualified
    /// against. Returns the time spent (zero when off).
    pub fn apply_cpu(
        &self,
        image: &mut LinearRgbImage<f32>,
        cancellation: &CancellationToken,
    ) -> Result<Duration, PipelineError> {
        self.apply_cpu_within(image, usize::MAX, cancellation)
    }

    /// [`Self::apply_cpu`] with `available` bytes for its scratch. The result does not depend on
    /// them.
    fn apply_cpu_within(
        &self,
        image: &mut LinearRgbImage<f32>,
        available: usize,
        cancellation: &CancellationToken,
    ) -> Result<Duration, PipelineError> {
        cancellation.checkpoint()?;
        if !self.is_active() {
            return Ok(Duration::ZERO);
        }
        let started = Instant::now();
        let is_cancelled = || cancellation.is_cancelled();
        // Edges weaker than the grain are not edges. Too small to profile
        // means too small to have meaningful fringes. Measured once, on the
        // whole image, so that strips share it.
        let noise =
            estimate_luma_noise(image, self.balance, &is_cancelled).map_err(defringe_error)?;
        let params = FringeRemoval {
            purple: self.purple,
            green: self.green,
            balance: self.balance,
            to_rec2020: self.to_rec2020,
            ceilings: self.ceilings,
            noise,
        };
        strips(image.width(), image.height(), available)?.run(image, |window, _| {
            remove_fringes(window, params, &is_cancelled).map_err(defringe_error)
        })?;
        Ok(started.elapsed())
    }
}

/// Defringe `image` in place; returns the time spent (zero when off).
///
/// `balance` is the as-shot demosaic balance and `gains` the user's white
/// balance (it only shapes the highlight ceilings). The scratch stays within `available` bytes.
pub(super) fn apply(
    image: &mut LinearRgbImage<f32>,
    recipe: &EditRecipe,
    calibration: &CameraCalibration,
    balance: WhiteBalanceGains,
    gains: WhiteBalanceGains,
    available: usize,
    cancellation: &CancellationToken,
) -> Result<Duration, PipelineError> {
    DefringeContract::new(
        recipe.defringe,
        calibration,
        &recipe.color.camera_profile,
        [balance.red, balance.green, balance.blue],
        super::detail::ceilings(recipe, gains),
    )?
    .apply_cpu_within(image, available, cancellation)
}

fn defringe_error(error: DetailError) -> PipelineError {
    match error {
        DetailError::Cancelled => PipelineError::Cancelled,
        other => PipelineError::InvalidRecipe {
            field: "defringe",
            reason: other.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rohditor_image::LinearRgbSpace;

    #[test]
    fn provenance_exists_only_while_active_and_tracks_settings() {
        let mut recipe = EditRecipe::default();
        assert_eq!(DefringeProvenance::for_recipe(&recipe), None);
        recipe.defringe.purple_amount = 0.5;
        let purple = DefringeProvenance::for_recipe(&recipe).expect("active");
        assert_eq!(purple.settings, recipe.defringe);
        assert_eq!(purple.version, DEFRINGE_ALGORITHM_VERSION);
        recipe.defringe.green_amount = 0.5;
        assert_ne!(DefringeProvenance::for_recipe(&recipe), Some(purple));
        assert_eq!(
            scratch_bytes(&EditRecipe::default(), 100, 100, usize::MAX).expect("scratch"),
            0
        );
        assert!(scratch_bytes(&recipe, 100, 100, usize::MAX).expect("scratch") > 0);
        assert!(scratch_bytes(&recipe, usize::MAX, 2, usize::MAX).is_err());
    }

    /// Sony-like calibration: as-shot gains (2.5, 1, 1.85) and a D65 matrix.
    fn calibration() -> (CameraCalibration, WhiteBalanceGains) {
        use rohditor_image::{CameraColorMatrix, CameraMatrixOrigin};
        let calibration = CameraCalibration {
            make: "SONY".to_owned(),
            model: "ILCE-6400".to_owned(),
            clean_make: "Sony".to_owned(),
            clean_model: "ILCE-6400".to_owned(),
            as_shot_white_balance: [Some(2.5), Some(1.0), Some(1.85), None],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: vec![CameraColorMatrix {
                illuminant: "D65".to_owned(),
                values: vec![
                    0.7657, -0.2847, -0.0607, -0.4083, 1.1966, 0.2389, -0.0684, 0.1418, 0.5844,
                ],
                origin: CameraMatrixOrigin::DecoderDatabase,
            }],
            baseline_exposure: None,
        };
        let balance = WhiteBalanceGains {
            red: 2.5,
            green: 1.0,
            blue: 1.85,
        };
        (calibration, balance)
    }

    /// Dark/bright vertical edge with a 3 px purple fringe before it and a
    /// 3 px green one after it; neutral values are as-shot balanced.
    fn fringed_edge(balance: WhiteBalanceGains) -> LinearRgbImage<f32> {
        let (width, height) = (40, 8);
        let gains = [balance.red, balance.green, balance.blue];
        let mut data = Vec::new();
        for _ in 0..height {
            for x in 0..width {
                let balanced = match x {
                    17..=19 => [0.28, 0.01, 0.28],
                    20..=22 => [0.78, 0.9, 0.78],
                    _ if x < 20 => [0.03; 3],
                    _ => [0.9; 3],
                };
                data.extend((0..3).map(|c| balanced[c] / gains[c]));
            }
        }
        LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::CameraNative, data)
            .expect("image")
    }

    fn chroma(image: &LinearRgbImage<f32>, x: usize, balance: WhiteBalanceGains) -> f32 {
        let px = image.pixel(x, 4).expect("pixel");
        let (r, g, b) = (
            px[0] * balance.red,
            px[1] * balance.green,
            px[2] * balance.blue,
        );
        (r - g).abs().max((b - g).abs())
    }

    #[test]
    fn removes_fringes_through_the_camera_matrix_and_is_off_at_zero() {
        let (calibration, balance) = calibration();
        let token = CancellationToken::new();
        let input = fringed_edge(balance);
        let run = |recipe: &EditRecipe| {
            let mut image = input.clone();
            let elapsed = apply(
                &mut image,
                recipe,
                &calibration,
                balance,
                balance,
                usize::MAX,
                &token,
            )
            .expect("apply");
            (image, elapsed)
        };

        let (untouched, elapsed) = run(&EditRecipe::default());
        assert_eq!(untouched, input);
        assert!(elapsed.is_zero());

        let mut recipe = EditRecipe::default();
        recipe.defringe.purple_amount = 1.0;
        recipe.defringe.green_amount = 1.0;
        // Through this camera's matrix the synthetic purple lands at about
        // 280 degrees, near the edge of the default range: widen it.
        recipe.defringe.purple_hue = [250.0, 320.0];
        let (fixed, elapsed) = run(&recipe);
        assert!(!elapsed.is_zero());
        for x in [17, 18, 19, 20, 21, 22] {
            assert!(
                chroma(&fixed, x, balance) <= 0.2 * chroma(&input, x, balance),
                "x={x}: {} of {}",
                chroma(&fixed, x, balance),
                chroma(&input, x, balance)
            );
        }
        // Far from the edge nothing changes.
        assert_eq!(fixed.pixel(5, 4), input.pixel(5, 4));
        assert_eq!(fixed.pixel(35, 4), input.pixel(35, 4));
    }

    #[test]
    fn strips_give_the_same_pixels_as_the_whole_image() {
        let (calibration, balance) = calibration();
        let token = CancellationToken::new();
        // Tall enough that the noise is sampled from some rows only. Small patches of random color
        // and brightness, so that a pixel's result depends on all rows the filter can reach.
        let (width, height) = (40_usize, 1_100_usize);
        let gains = [balance.red, balance.green, balance.blue];
        let mut state = 0x2545_f491_u32;
        let mut random = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as usize
        };
        let (patch_width, patch_height) = (5, 3);
        let patches: Vec<[f32; 3]> = (0..width / patch_width * height.div_ceil(patch_height))
            .map(|_| {
                let light = 0.03 + 0.9 * (random() % 101) as f32 / 101.0;
                match random() % 4 {
                    0 => [light, light * 0.05, light],
                    1 => [light * 0.8, light, light * 0.8],
                    _ => [light; 3],
                }
            })
            .collect();
        let mut data = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let patch = patches[y / patch_height * (width / patch_width) + x / patch_width];
                data.extend((0..3).map(|c| patch[c] / gains[c]));
            }
        }
        let input =
            LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::CameraNative, data)
                .expect("image");
        let mut recipe = EditRecipe::default();
        recipe.defringe.purple_amount = 1.0;
        recipe.defringe.purple_hue = [250.0, 320.0];
        recipe.defringe.green_amount = 0.7;
        let run = |available| {
            let mut image = input.clone();
            apply(
                &mut image,
                &recipe,
                &calibration,
                balance,
                balance,
                available,
                &token,
            )
            .expect("apply");
            image
        };
        let whole = run(usize::MAX);
        assert_ne!(whole, input);

        let scratch =
            |available| scratch_bytes(&recipe, width, height, available).expect("scratch");
        let half = scratch(usize::MAX) / 2;
        assert!(scratch(half) <= half);
        for available in [0, half] {
            assert_ne!(
                strips(width, height, available).expect("plan"),
                strips(width, height, usize::MAX).expect("plan")
            );
            assert!(run(available) == whole, "{available} bytes");
        }
    }

    #[test]
    fn cancellation_stops_an_active_defringe() {
        let (calibration, balance) = calibration();
        let token = CancellationToken::new();
        token.cancel();
        let mut recipe = EditRecipe::default();
        recipe.defringe.purple_amount = 1.0;
        let mut image = fringed_edge(balance);
        assert!(matches!(
            apply(
                &mut image,
                &recipe,
                &calibration,
                balance,
                balance,
                usize::MAX,
                &token
            ),
            Err(PipelineError::Cancelled)
        ));
    }
}
