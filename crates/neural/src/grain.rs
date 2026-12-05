//! Denoise strength without running the network again (#253).
//!
//! The network removes noise and demosaics in one pass. [`Grain`] keeps what it
//! removed: the input mosaic minus the output sampled at each photosite. Adding
//! `amount` times its bilinear demosaic back gives
//!
//! ```text
//!   out(a) = f + (1 - a) * bilinear(x - mosaic(f))
//! ```
//!
//! for denoise strength `a` (baseline A' of `ml/rohditor_ml/train/strength.py`).
//! Only noise comes back, never a second demosaic's artifacts. At `a = 0` every
//! photosite has its input value again. Bilinear interpolation is linear and
//! per colour, so the white balance the network ran under does not matter.

use rayon::prelude::*;
use rohditor_image::{BayerPattern, LinearRgbImage, MosaicImage, allocate_zeroed_f32};

use crate::NeuralError;
use crate::layout::mirror;

/// The bilinear kernels of `BilinearDemosaic` in `ml/rohditor_ml/train/model.py`,
/// indexed `[dy + 1][dx + 1]`: red and blue, then green.
const RED_BLUE: [[f32; 3]; 3] = [[0.25, 0.5, 0.25], [0.5, 1.0, 0.5], [0.25, 0.5, 0.25]];
const GREEN: [[f32; 3]; 3] = [[0.0, 0.25, 0.0], [0.25, 1.0, 0.25], [0.0, 0.25, 0.0]];

/// The noise a neural reconstruction removed, one value per photosite.
#[derive(Debug, Clone)]
pub struct Grain {
    residual: MosaicImage<f32>,
}

impl Grain {
    /// What `denoised` removed from `mosaic`. Both must have the same size.
    pub fn measure(
        mosaic: &MosaicImage<f32>,
        denoised: &LinearRgbImage<f32>,
    ) -> Result<Self, NeuralError> {
        let (width, height) = (mosaic.width(), mosaic.height());
        if (denoised.width(), denoised.height()) != (width, height) {
            return Err(NeuralError::invalid_input(
                "grain needs a mosaic and an image of the same size",
            ));
        }
        // Border mirroring (`layout::mirror`) needs at least two samples a side.
        if width < 2 || height < 2 {
            return Err(NeuralError::invalid_input(
                "grain needs a frame of at least 2x2 photosites",
            ));
        }
        let pattern = mosaic.pattern();
        let channels = parity_channels(pattern);
        let (stride, rgb_stride) = (mosaic.row_stride(), denoised.row_stride());
        let (samples, rgb) = (mosaic.data(), denoised.data());
        let samples_len = width
            .checked_mul(height)
            .ok_or_else(|| NeuralError::invalid_input("grain size overflowed"))?;
        let mut residual = allocate_zeroed_f32(samples_len)?;
        residual
            .par_chunks_mut(width)
            .enumerate()
            .for_each(|(y, out)| {
                let samples = &samples[y * stride..y * stride + width];
                let rgb = &rgb[y * rgb_stride..y * rgb_stride + 3 * width];
                let channels = channels[y % 2];
                for (x, out) in out.iter_mut().enumerate() {
                    *out = samples[x] - rgb[3 * x + channels[x % 2]];
                }
            });
        Ok(Self {
            residual: MosaicImage::new(width, height, width, pattern, residual)?,
        })
    }

    /// Add `amount` times the demosaiced grain to `image`: `1 - a` for
    /// denoise strength `a`.
    pub fn add_to(&self, image: &mut LinearRgbImage<f32>, amount: f32) -> Result<(), NeuralError> {
        let residual = &self.residual;
        let (width, height) = (residual.width(), residual.height());
        if (image.width(), image.height()) != (width, height) {
            return Err(NeuralError::invalid_input(
                "grain was measured on an image of another size",
            ));
        }
        if amount == 0.0 {
            return Ok(());
        }
        let stride = image.row_stride();
        image
            .data_mut()
            .par_chunks_mut(stride)
            .take(height)
            .enumerate()
            .for_each(|(y, row)| add_row(residual, y, amount, &mut row[..3 * width]));
        Ok(())
    }

    /// Bytes held by the residual.
    #[must_use]
    pub fn buffer_bytes(&self) -> usize {
        size_of_val(self.residual.data())
    }
}

/// One output row: every colour plane interpolated from the photosites of its
/// colour in the 3x3 neighbourhood, mirrored at the border (which keeps the
/// CFA phase).
fn add_row(residual: &MosaicImage<f32>, y: usize, amount: f32, row: &mut [f32]) {
    let (width, height) = (residual.width(), residual.height());
    let channels = parity_channels(residual.pattern());
    let data = residual.data();
    let rows = [-1, 0, 1].map(|dy| mirror(y as isize + dy, height));
    let neighbours = rows.map(|sy| (&data[sy * width..(sy + 1) * width], channels[sy % 2]));
    for x in 0..width {
        let columns = if x == 0 || x + 1 == width {
            [-1, 0, 1].map(|dx| mirror(x as isize + dx, width))
        } else {
            [x - 1, x, x + 1]
        };
        let mut sum = [0.0f32; 3];
        for (ky, (samples, channels)) in neighbours.iter().enumerate() {
            for (kx, &sx) in columns.iter().enumerate() {
                let channel = channels[sx % 2];
                let kernel = if channel == 1 { &GREEN } else { &RED_BLUE };
                sum[channel] += kernel[ky][kx] * samples[sx];
            }
        }
        for (out, value) in row[3 * x..3 * x + 3].iter_mut().zip(sum) {
            *out += amount * value;
        }
    }
}

/// Colour channel of each photosite by row and column parity, which mirroring
/// at the border keeps.
fn parity_channels(pattern: BayerPattern) -> [[usize; 2]; 2] {
    [0, 1].map(|y| [0, 1].map(|x| pattern.color_at(x, y).channel_index()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rohditor_image::LinearRgbSpace;

    /// Smooth, unequal channels, so a wrong colour or tap shows up.
    fn image(width: usize, height: usize) -> LinearRgbImage<f32> {
        let data = (0..height)
            .flat_map(|y| {
                (0..width).flat_map(move |x| {
                    let base = 0.2 + 0.01 * x as f32 + 0.02 * y as f32;
                    [base, 0.5 * base, 0.3 + 0.005 * (x * y) as f32]
                })
            })
            .collect();
        LinearRgbImage::new(width, height, 3 * width, LinearRgbSpace::CameraNative, data)
            .expect("image")
    }

    /// `image` sampled through the CFA, plus `scale` times a fixed pattern.
    fn sampled(image: &LinearRgbImage<f32>, pattern: BayerPattern, scale: f32) -> MosaicImage<f32> {
        let (width, height) = (image.width(), image.height());
        let data = (0..height)
            .flat_map(|y| {
                (0..width).map(move |x| {
                    let noise = scale * (((x * 7 + y * 13) % 5) as f32 - 2.0);
                    image.pixel(x, y).expect("pixel")[pattern.color_at(x, y).channel_index()]
                        + noise
                })
            })
            .collect();
        MosaicImage::new(width, height, width, pattern, data).expect("mosaic")
    }

    #[test]
    fn all_of_the_grain_restores_every_photosite() {
        let (width, height) = (13, 10);
        for pattern in [BayerPattern::Rggb, BayerPattern::Grbg, BayerPattern::Bggr] {
            let denoised = image(width, height);
            let mosaic = sampled(&denoised, pattern, 0.03);
            let grain = Grain::measure(&mosaic, &denoised).expect("grain");
            let mut restored = denoised.clone();
            grain.add_to(&mut restored, 1.0).expect("add");
            for y in 0..height {
                for x in 0..width {
                    let channel = pattern.color_at(x, y).channel_index();
                    let value = restored.pixel(x, y).expect("pixel")[channel];
                    assert!(
                        (value - *mosaic.sample(x, y)).abs() < 1e-6,
                        "{pattern:?} ({x}, {y})"
                    );
                }
            }
        }
    }

    #[test]
    fn grain_scales_with_the_amount_and_vanishes_without_noise() {
        let (width, height) = (9, 8);
        let denoised = image(width, height);
        let mosaic = sampled(&denoised, BayerPattern::Rggb, 0.03);
        let grain = Grain::measure(&mosaic, &denoised).expect("grain");
        let added = |amount: f32| {
            let mut out = denoised.clone();
            grain.add_to(&mut out, amount).expect("add");
            out.data()
                .iter()
                .zip(denoised.data())
                .map(|(a, b)| a - b)
                .collect::<Vec<_>>()
        };
        let (half, full) = (added(0.5), added(1.0));
        assert!(
            half.iter()
                .zip(&full)
                .all(|(h, f)| (2.0 * h - f).abs() < 1e-6)
        );
        assert!(full.iter().any(|d| d.abs() > 1e-3));
        assert!(added(0.0).iter().all(|d| *d == 0.0));

        // A network that removed nothing leaves no grain.
        let clean = sampled(&denoised, BayerPattern::Rggb, 0.0);
        let mut exact = denoised.clone();
        Grain::measure(&clean, &denoised)
            .expect("grain")
            .add_to(&mut exact, 1.0)
            .expect("add");
        assert_eq!(exact.data(), denoised.data());
    }

    /// Frames of two or three photosites per side take the mirrored border for
    /// every pixel; the full grain must still land on the right channel.
    #[test]
    fn tiny_frames_restore_every_photosite() {
        for (width, height) in [(2, 2), (2, 5), (3, 2), (3, 3)] {
            for pattern in [BayerPattern::Rggb, BayerPattern::Grbg, BayerPattern::Bggr] {
                let denoised = image(width, height);
                let mosaic = sampled(&denoised, pattern, 0.03);
                let grain = Grain::measure(&mosaic, &denoised).expect("grain");
                let mut restored = denoised.clone();
                grain.add_to(&mut restored, 1.0).expect("add");
                for y in 0..height {
                    for x in 0..width {
                        let channel = pattern.color_at(x, y).channel_index();
                        let value = restored.pixel(x, y).expect("pixel")[channel];
                        assert!(
                            (value - *mosaic.sample(x, y)).abs() < 1e-6,
                            "{pattern:?} {width}x{height} ({x}, {y})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn frames_too_small_to_mirror_are_rejected() {
        for (width, height) in [(1, 1), (1, 4), (3, 1)] {
            let denoised = image(width, height);
            let mosaic = sampled(&denoised, BayerPattern::Rggb, 0.0);
            assert!(
                Grain::measure(&mosaic, &denoised).is_err(),
                "{width}x{height}"
            );
        }
    }

    /// Interior pixels against the Python kernel: a red-site value spreads
    /// half to its edge neighbours and a quarter to its diagonals.
    #[test]
    fn one_red_photosite_spreads_with_the_bilinear_kernel() {
        let (width, height) = (8, 8);
        let mut residual = vec![0.0; width * height];
        residual[4 * width + 4] = 1.0; // red in RGGB
        let grain = Grain {
            residual: MosaicImage::new(width, height, width, BayerPattern::Rggb, residual)
                .expect("mosaic"),
        };
        let mut out = LinearRgbImage::new(
            width,
            height,
            3 * width,
            LinearRgbSpace::CameraNative,
            vec![0.0; 3 * width * height],
        )
        .expect("image");
        grain.add_to(&mut out, 1.0).expect("add");
        let red = |x: usize, y: usize| out.pixel(x, y).expect("pixel")[0];
        assert_eq!(
            [
                red(4, 4),
                red(5, 4),
                red(4, 3),
                red(5, 5),
                red(3, 3),
                red(6, 4)
            ],
            [1.0, 0.5, 0.5, 0.25, 0.25, 0.0]
        );
        assert!(out.data().chunks(3).all(|p| p[1] == 0.0 && p[2] == 0.0));
    }
}
