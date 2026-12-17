//! A smooth fill of values known at some pixels of a grid: the heal correction.
//!
//! # Maths
//!
//! The fill is a pull-push pyramid (Gortler et al., "The Lumigraph", 1996), a fast stand-in for
//! a membrane (Laplace) interpolation:
//!
//! * **Pull**: each coarser level averages 2x2 blocks of the finer one, weighted by how much of
//!   each pixel is known. A block's weight is the sum of its weights, capped at 1, so a coarse
//!   pixel counts as known as soon as some of its area is.
//! * **Push**: from the coarsest level down, every pixel keeps its own value as far as it is
//!   known and takes the rest from the bilinear interpolation of the level above:
//!   `v = w * v + (1 - w) * coarse`.
//!
//! Known values are reproduced where they are dense and blended smoothly into the unknown area
//! from all sides, at a cost linear in the number of pixels and with no iteration count. A
//! constant is filled exactly.
//!
//! The finest level is never stored: the pyramid starts at half resolution, built directly from
//! the caller's known values, and [`Membrane::at`] interpolates it. The heal only reads the fill
//! inside the spot, where the correction is smooth anyway.

/// One level of the pyramid: values (not premultiplied) and how much of each pixel is known.
#[derive(Debug, Clone)]
struct Level {
    width: usize,
    height: usize,
    values: Vec<[f32; 3]>,
    weights: Vec<f32>,
}

impl Level {
    fn empty(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            values: vec![[0.0; 3]; width * height],
            weights: vec![0.0; width * height],
        }
    }

    /// Bilinear value at the centre of pixel `(x, y)` of the level below, which is twice as
    /// large.
    fn sample_for_finer(&self, x: usize, y: usize) -> [f32; 3] {
        let (x0, x1, fx) = taps(x, self.width);
        let (y0, y1, fy) = taps(y, self.height);
        let at = |x: usize, y: usize| self.values[y * self.width + x];
        let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
        std::array::from_fn(|ch| {
            let top = a[ch] + (b[ch] - a[ch]) * fx;
            let bottom = c[ch] + (d[ch] - c[ch]) * fx;
            top + (bottom - top) * fy
        })
    }
}

/// The two coarse taps and the weight of the second for fine pixel `index`: its centre
/// `index + 0.5` is `(index + 0.5) / 2 - 0.5` in coarse pixel units.
fn taps(index: usize, coarse_size: usize) -> (usize, usize, f32) {
    let position = ((index as f32 + 0.5) * 0.5 - 0.5).clamp(0.0, (coarse_size - 1) as f32);
    let first = position.floor() as usize;
    (
        first,
        (first + 1).min(coarse_size - 1),
        position - first as f32,
    )
}

/// The fill of a `width` x `height` grid; see the module documentation.
#[derive(Debug, Clone)]
pub(crate) struct Membrane {
    /// The filled half-resolution level.
    half: Level,
}

impl Membrane {
    /// Fits the fill to the values `known(x, y)` returns for the pixels where it knows one.
    /// Without a single known value the fill is 0. `is_cancelled` is checked once per row of
    /// every level, so a fit over a large window stops promptly; `None` then.
    pub(crate) fn fit(
        width: usize,
        height: usize,
        known: impl Fn(usize, usize) -> Option<[f32; 3]>,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Option<Self> {
        let mut levels = vec![pull(
            width.div_ceil(2),
            height.div_ceil(2),
            is_cancelled,
            |x, y| {
                // The 2x2 block of the grid under half-resolution pixel (x, y).
                let mut sum = ([0.0f32; 3], 0.0f32);
                for fy in 2 * y..(2 * y + 2).min(height) {
                    for fx in 2 * x..(2 * x + 2).min(width) {
                        if let Some(value) = known(fx, fy) {
                            add(&mut sum, value, 1.0);
                        }
                    }
                }
                sum
            },
        )?];
        while levels
            .last()
            .is_some_and(|last| last.width > 1 || last.height > 1)
        {
            let last = &levels[levels.len() - 1];
            let (w, h) = (last.width.div_ceil(2), last.height.div_ceil(2));
            let coarser = pull(w, h, is_cancelled, |x, y| {
                let mut sum = ([0.0f32; 3], 0.0f32);
                for fy in 2 * y..(2 * y + 2).min(last.height) {
                    for fx in 2 * x..(2 * x + 2).min(last.width) {
                        let index = fy * last.width + fx;
                        add(&mut sum, last.values[index], last.weights[index]);
                    }
                }
                sum
            })?;
            levels.push(coarser);
        }
        for index in (0..levels.len() - 1).rev() {
            let (fine, coarse) = levels.split_at_mut(index + 1);
            push(&coarse[0], &mut fine[index], is_cancelled)?;
        }
        Some(Self {
            half: levels.swap_remove(0),
        })
    }

    /// The fill at pixel `(x, y)` of the grid.
    pub(crate) fn at(&self, x: usize, y: usize) -> [f32; 3] {
        self.half.sample_for_finer(x, y)
    }

    /// Bytes the pyramid of a `width` x `height` grid holds at its largest.
    pub(crate) fn bytes(width: usize, height: usize) -> usize {
        let pixel = size_of::<[f32; 3]>() + size_of::<f32>();
        let (mut w, mut h, mut total) = (width, height, 0usize);
        loop {
            (w, h) = (w.div_ceil(2), h.div_ceil(2));
            total = total.saturating_add(w.saturating_mul(h).saturating_mul(pixel));
            if w <= 1 && h <= 1 {
                return total;
            }
        }
    }
}

/// Adds `value` with `weight` to a running (weighted sum, weight) pair.
fn add(sum: &mut ([f32; 3], f32), value: [f32; 3], weight: f32) {
    for (total, v) in sum.0.iter_mut().zip(value) {
        *total += v * weight;
    }
    sum.1 += weight;
}

/// A level whose pixel `(x, y)` is the weighted average `block(x, y)` sums up; `None` when
/// cancelled.
fn pull(
    width: usize,
    height: usize,
    is_cancelled: &dyn Fn() -> bool,
    block: impl Fn(usize, usize) -> ([f32; 3], f32),
) -> Option<Level> {
    let mut level = Level::empty(width, height);
    for y in 0..height {
        if is_cancelled() {
            return None;
        }
        for x in 0..width {
            let (sum, weight) = block(x, y);
            let index = y * width + x;
            if weight > 0.0 {
                level.values[index] = sum.map(|v| v / weight);
                level.weights[index] = weight.min(1.0);
            }
        }
    }
    Some(level)
}

/// Fills what `fine` does not know from `coarse`; afterwards all of `fine` is known. `None`
/// when cancelled.
fn push(coarse: &Level, fine: &mut Level, is_cancelled: &dyn Fn() -> bool) -> Option<()> {
    for y in 0..fine.height {
        if is_cancelled() {
            return None;
        }
        for x in 0..fine.width {
            let index = y * fine.width + x;
            let weight = fine.weights[index];
            if weight < 1.0 {
                let from_coarse = coarse.sample_for_finer(x, y);
                let own = fine.values[index];
                fine.values[index] =
                    std::array::from_fn(|ch| own[ch] * weight + from_coarse[ch] * (1.0 - weight));
            }
            fine.weights[index] = 1.0;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_constant_is_filled_exactly_and_nothing_known_fills_zero() {
        // 13x7, known only on the border.
        let border = |x: usize, y: usize| x == 0 || y == 0 || x == 12 || y == 6;
        let constant = [0.25, -0.5, 2.0];
        let membrane =
            Membrane::fit(13, 7, |x, y| border(x, y).then_some(constant), &|| false).unwrap();
        for y in 0..7 {
            for x in 0..13 {
                let value = membrane.at(x, y);
                for ch in 0..3 {
                    assert!((value[ch] - constant[ch]).abs() < 1e-6, "({x}, {y})");
                }
            }
        }
        let nothing = Membrane::fit(5, 3, |_, _| None, &|| false).unwrap();
        assert_eq!(nothing.at(2, 1), [0.0; 3]);
    }

    #[test]
    fn a_hole_in_a_ramp_is_filled_smoothly_between_its_sides() {
        // Known: a horizontal ramp 0..1 over 41x17, except a disc of radius 6 around (20, 8).
        let (width, height) = (41, 17);
        let ramp = |x: usize| x as f32 / (width - 1) as f32;
        let hole = |x: usize, y: usize| (x as f32 - 20.0).hypot(y as f32 - 8.0) <= 6.0;
        let membrane = Membrane::fit(
            width,
            height,
            |x, y| (!hole(x, y)).then_some([ramp(x), 1.0 - ramp(x), 0.5]),
            &|| false,
        )
        .unwrap();
        let mut previous = f32::NEG_INFINITY;
        for x in 14..=26 {
            let value = membrane.at(x, 8);
            // Close to the ramp, rising across the hole, and the other channels follow.
            assert!((value[0] - ramp(x)).abs() < 0.06, "x={x}: {value:?}");
            assert!(value[0] > previous, "x={x}");
            assert!((value[0] + value[1] - 1.0).abs() < 1e-5);
            assert!((value[2] - 0.5).abs() < 1e-6);
            previous = value[0];
        }
    }

    #[test]
    fn a_cancelled_fit_returns_nothing() {
        assert!(Membrane::fit(40, 30, |_, _| Some([1.0; 3]), &|| true).is_none());
    }

    #[test]
    fn the_pyramid_bytes_cover_every_level() {
        let pixel = 16;
        // 5x3 -> 3x2 -> 2x1 -> 1x1.
        assert_eq!(Membrane::bytes(5, 3), (6 + 2 + 1) * pixel);
        assert_eq!(Membrane::bytes(1, 1), pixel);
    }
}
