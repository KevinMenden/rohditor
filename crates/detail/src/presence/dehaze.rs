//! Dehaze, after the dark channel prior (He, Sun & Tang, 2009).
//!
//! Haze is modelled as `I = J * t + A * (1 - t)`: the scene `J` is attenuated by the
//! transmission `t` and veiled by the atmospheric light `A`. In a haze-free outdoor patch at
//! least one color channel is close to black, so the darkest channel of a hazy patch measures
//! how much veil it carries. The transmission is estimated at a reduced resolution, refined
//! with a guided filter so it follows the picture's edges, and inverted per pixel.
//!
//! Negative amounts run the model forwards instead: a uniform veil of `A` is added.

use rayon::prelude::*;
use rohditor_image::LinearRgbImage;

use super::amount::Amount;
use super::blur::box_mean;
use super::local_contrast::encode;
use crate::{CancellationCheck, DetailError, Plane};

/// Long edge of the reduced image the transmission is estimated on.
const ESTIMATE_LONG_EDGE: usize = 320;
/// Fraction of the brightest dark-channel pixels that define the atmospheric light.
const AIRLIGHT_FRACTION: f32 = 0.002;
/// Darkest an atmospheric light channel may be, so a night scene does not divide by ~0.
const AIRLIGHT_FLOOR: f32 = 0.05;
/// Share of the measured haze that is removed at full strength; some is kept so the result
/// still looks like air.
const KEPT_HAZE: f32 = 0.05;
/// Lowest transmission the inversion divides by: caps the contrast stretch at 4x.
const MIN_TRANSMISSION: f32 = 0.25;
/// Radius of the dark-channel patch on the reduced image, in cells: about 1.5% of the long
/// edge each way.
const PATCH_RADIUS: usize = 2;
/// Guided-filter window radius on the reduced image, in pixels.
const GUIDE_RADIUS: usize = 4;
/// Guided-filter regularisation in encoded-luma units squared: lower follows edges more.
const GUIDE_EPSILON: f32 = 1.0e-3;
/// Transmission of the veil added by a dehaze of -1.
const FULL_VEIL_TRANSMISSION: f32 = 0.4;

/// A reduced copy of the image: per-channel block means.
struct Reduced {
    width: usize,
    height: usize,
    factor: usize,
    mean: [Vec<f32>; 3],
}

/// Remove (`amount > 0`) or add (`amount < 0`) haze, in `-1..=1` at each pixel. Pixels with an
/// amount of 0 are left as they are.
pub(super) fn apply_dehaze(
    image: &mut LinearRgbImage<f32>,
    luma_weights: [f32; 3],
    amount: Amount<'_>,
    cancellation: &dyn CancellationCheck,
) -> Result<(), DetailError> {
    let reduced = reduce(image, cancellation)?;
    let airlight = estimate_airlight(&reduced);
    // Only removing haze needs the transmission; adding a veil is uniform.
    let transmission = if amount.any_positive() {
        Some(guided_transmission(
            &reduced,
            airlight,
            luma_weights,
            cancellation,
        )?)
    } else {
        None
    };
    let veil = Veil {
        reduced: &reduced,
        transmission: transmission.as_ref(),
        airlight,
        luma_weights,
    };
    let (width, stride) = (image.width(), image.row_stride());
    image
        .data_mut()
        .par_chunks_mut(stride)
        .enumerate()
        .for_each(|(y, row)| {
            // A cancelled render discards the image, so skipped rows are harmless.
            if cancellation.is_cancelled() {
                return;
            }
            let amounts = amount.row(y, width);
            for (x, pixel) in row[..width * 3]
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .enumerate()
            {
                veil.apply(pixel, x, y, amounts.at(x));
            }
        });
    check(cancellation)
}

fn check(cancellation: &dyn CancellationCheck) -> Result<(), DetailError> {
    if cancellation.is_cancelled() {
        Err(DetailError::Cancelled)
    } else {
        Ok(())
    }
}

/// Edge of the square blocks an image with this long edge is reduced by.
pub(super) fn reduction_factor(long_edge: usize) -> usize {
    long_edge.div_ceil(ESTIMATE_LONG_EDGE).max(1)
}

/// How many of the reduced image's `cells` define the atmospheric light (more on a tie).
pub(super) fn airlight_cells(cells: usize) -> usize {
    ((cells as f32 * AIRLIGHT_FRACTION) as usize).max(1)
}

/// Block-reduce the image so that its long edge is at most [`ESTIMATE_LONG_EDGE`].
fn reduce(
    image: &LinearRgbImage<f32>,
    cancellation: &dyn CancellationCheck,
) -> Result<Reduced, DetailError> {
    let (width, height, stride) = (image.width(), image.height(), image.row_stride());
    let factor = reduction_factor(width.max(height));
    let (reduced_width, reduced_height) = (width.div_ceil(factor), height.div_ceil(factor));
    let cells = reduced_width * reduced_height;
    // One reduced row per task, writing the mean r, g, b of each cell. Means rather than
    // minima: a minimum over more pixels is always lower on noisy content, which would make
    // the same picture dehaze harder at a larger size.
    let mut packed = vec![0.0_f32; cells * 3];
    packed
        .par_chunks_mut(reduced_width * 3)
        .enumerate()
        .for_each(|(cell_y, out)| {
            if cancellation.is_cancelled() {
                return;
            }
            let rows = cell_y * factor..((cell_y + 1) * factor).min(height);
            for (cell_x, out) in out.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                let columns = cell_x * factor..((cell_x + 1) * factor).min(width);
                let mut sum = [0.0_f32; 3];
                let count = (rows.len() * columns.len()) as f32;
                for y in rows.clone() {
                    let row = &image.data()[y * stride..y * stride + width * 3];
                    for pixel in row[columns.start * 3..columns.end * 3].as_chunks::<3>().0 {
                        for (sum, &value) in sum.iter_mut().zip(pixel) {
                            // Negative or non-finite samples count as black.
                            *sum += if value.is_finite() {
                                value.max(0.0)
                            } else {
                                0.0
                            };
                        }
                    }
                }
                *out = sum.map(|sum| sum / count);
            }
        });
    check(cancellation)?;
    let mean = std::array::from_fn(|c| {
        packed
            .as_chunks::<3>()
            .0
            .iter()
            .map(|cell| cell[c])
            .collect()
    });
    Ok(Reduced {
        width: reduced_width,
        height: reduced_height,
        factor,
        mean,
    })
}

/// The atmospheric light: the mean color of the cells whose darkest channel is highest, i.e.
/// the regions that look most like pure haze.
fn estimate_airlight(reduced: &Reduced) -> [f32; 3] {
    let darkest: Vec<f32> = (0..reduced.mean[0].len())
        .map(|i| reduced.mean.iter().map(|c| c[i]).fold(f32::MAX, f32::min))
        .collect();
    let count = airlight_cells(darkest.len());
    let mut sorted = darkest.clone();
    let (_, &mut threshold, _) =
        sorted.select_nth_unstable_by(darkest.len() - count, f32::total_cmp);
    let mut sum = [0.0_f32; 3];
    let mut selected = 0.0_f32;
    for (i, &dark) in darkest.iter().enumerate() {
        if dark >= threshold {
            for (sum, mean) in sum.iter_mut().zip(&reduced.mean) {
                *sum += mean[i];
            }
            selected += 1.0;
        }
    }
    sum.map(|value| (value / selected).max(AIRLIGHT_FLOOR))
}

/// Transmission on the reduced grid, as the guided-filter coefficients `(a, b)` such that
/// `t = a * guide + b`, with the guide being encoded luma.
struct GuidedTransmission {
    a: Plane,
    b: Plane,
}

fn guided_transmission(
    reduced: &Reduced,
    airlight: [f32; 3],
    luma_weights: [f32; 3],
    cancellation: &dyn CancellationCheck,
) -> Result<GuidedTransmission, DetailError> {
    let (width, height) = (reduced.width, reduced.height);
    let cells = width * height;
    // Darkest channel relative to the airlight, then the darkest value in a small patch.
    let relative: Vec<f32> = (0..cells)
        .map(|i| {
            (0..3)
                .map(|c| reduced.mean[c][i] / airlight[c])
                .fold(f32::MAX, f32::min)
        })
        .collect();
    let dark = patch_minimum(&relative, width, height, PATCH_RADIUS);
    let rough: Vec<f32> = dark
        .iter()
        .map(|dark| (1.0 - (1.0 - KEPT_HAZE) * dark).clamp(0.0, 1.0))
        .collect();
    let guide: Vec<f32> = (0..cells)
        .map(|i| {
            let luma: f32 = (0..3).map(|c| luma_weights[c] * reduced.mean[c][i]).sum();
            encode(luma)
        })
        .collect();

    let guide = Plane::new(width, height, guide)?;
    let rough = Plane::new(width, height, rough)?;
    let mean = |plane: &Plane| box_mean(plane, GUIDE_RADIUS, cancellation);
    let product = |left: &Plane, right: &Plane| {
        let data = left
            .data()
            .iter()
            .zip(right.data())
            .map(|(l, r)| l * r)
            .collect();
        Plane::new(width, height, data)
    };
    let mean_guide = mean(&guide)?;
    let mean_rough = mean(&rough)?;
    let mean_guide_squared = mean(&product(&guide, &guide)?)?;
    let mean_cross = mean(&product(&guide, &rough)?)?;
    let mut a = vec![0.0_f32; cells];
    let mut b = vec![0.0_f32; cells];
    for i in 0..cells {
        let (mg, mr) = (mean_guide.data()[i], mean_rough.data()[i]);
        let variance = mean_guide_squared.data()[i] - mg * mg;
        let covariance = mean_cross.data()[i] - mg * mr;
        a[i] = covariance / (variance.max(0.0) + GUIDE_EPSILON);
        b[i] = mr - a[i] * mg;
    }
    Ok(GuidedTransmission {
        a: mean(&Plane::new(width, height, a)?)?,
        b: mean(&Plane::new(width, height, b)?)?,
    })
}

/// Minimum over a `(2 * radius + 1)` square window, with the window clipped at the borders.
fn patch_minimum(data: &[f32], width: usize, height: usize, radius: usize) -> Vec<f32> {
    let smallest = |values: &mut dyn Iterator<Item = f32>| values.fold(f32::MAX, f32::min);
    let mut horizontal = vec![0.0_f32; data.len()];
    for y in 0..height {
        for x in 0..width {
            let columns = x.saturating_sub(radius)..=(x + radius).min(width - 1);
            horizontal[y * width + x] = smallest(&mut columns.map(|k| data[y * width + k]));
        }
    }
    let mut out = vec![0.0_f32; data.len()];
    for y in 0..height {
        let rows = y.saturating_sub(radius)..=(y + radius).min(height - 1);
        for x in 0..width {
            out[y * width + x] = smallest(&mut rows.clone().map(|k| horizontal[k * width + x]));
        }
    }
    out
}

/// What the per-pixel step needs: the haze model estimated for this image.
struct Veil<'a> {
    reduced: &'a Reduced,
    /// Present when some pixel removes haze.
    transmission: Option<&'a GuidedTransmission>,
    airlight: [f32; 3],
    luma_weights: [f32; 3],
}

impl Veil<'_> {
    /// Remove (`amount > 0`) or add (`amount < 0`) haze at full-resolution pixel `(x, y)`.
    #[inline]
    fn apply(&self, pixel: &mut [f32; 3], x: usize, y: usize, amount: f32) {
        if amount > 0.0 {
            let Some(transmission) = self.transmission else {
                return;
            };
            self.remove(pixel, transmission, x, y, amount);
        } else if amount < 0.0 {
            self.add(pixel, -amount);
        }
    }

    /// Divide the veil out of the pixel: `J = (I - A) / t + A`.
    fn remove(
        &self,
        pixel: &mut [f32; 3],
        transmission: &GuidedTransmission,
        x: usize,
        y: usize,
        amount: f32,
    ) {
        let luma: f32 = (0..3)
            .map(|c| self.luma_weights[c] * pixel[c].max(0.0))
            .sum();
        let guide = encode(luma);
        let a = sample(&transmission.a, self.reduced, x, y);
        let b = sample(&transmission.b, self.reduced, x, y);
        let measured = (a * guide + b).clamp(0.0, 1.0);
        let t = (1.0 - amount * (1.0 - measured)).max(MIN_TRANSMISSION);
        for (value, light) in pixel.iter_mut().zip(self.airlight) {
            // Keep out-of-gamut negatives as they were rather than deepening them.
            *value = ((*value - light) / t + light).max(value.min(0.0));
        }
    }

    /// Mix a uniform veil of the atmospheric light into the pixel.
    fn add(&self, pixel: &mut [f32; 3], amount: f32) {
        let t = 1.0 - amount * (1.0 - FULL_VEIL_TRANSMISSION);
        for (value, light) in pixel.iter_mut().zip(self.airlight) {
            *value = *value * t + light * (1.0 - t);
        }
    }
}

/// Bilinear sample of a reduced-grid plane at the centre of full-resolution pixel `(x, y)`.
fn sample(plane: &Plane, reduced: &Reduced, x: usize, y: usize) -> f32 {
    let factor = reduced.factor as f32;
    let position = |pixel: usize, size: usize| {
        (((pixel as f32 + 0.5) / factor) - 0.5).clamp(0.0, (size - 1) as f32)
    };
    let (fx, fy) = (position(x, reduced.width), position(y, reduced.height));
    let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
    let (x1, y1) = (
        (x0 + 1).min(reduced.width - 1),
        (y0 + 1).min(reduced.height - 1),
    );
    let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
    let top = plane.get(x0, y0) * (1.0 - tx) + plane.get(x1, y0) * tx;
    let bottom = plane.get(x0, y1) * (1.0 - tx) + plane.get(x1, y1) * tx;
    top * (1.0 - ty) + bottom * ty
}
