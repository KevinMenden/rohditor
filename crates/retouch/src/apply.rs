//! Applying spots to an image: clone and heal.

use rohditor_edit::{RetouchMode, RetouchSpot};
use rohditor_image::LinearRgbImage;

use crate::RetouchError;
use crate::membrane::Membrane;
use crate::spot::{Located, ResolvedSpot, Window, locate, resolve};

/// Applies the active spots of `spots` to `image` in order, each to the result of the ones
/// before it. See the crate documentation for what Clone and Heal do. `is_cancelled` is checked
/// before every spot and inside a heal, once per row of its fill, so a spot with a large
/// window does not hold up a cancelled render.
///
/// # Errors
/// [`RetouchError::Cancelled`], or [`RetouchError::Mask`] for a stroke that cannot be
/// rasterized at this frame size. The image may then hold some of the spots.
pub fn apply_spots(
    image: &mut LinearRgbImage<f32>,
    spots: &[RetouchSpot],
    is_cancelled: &dyn Fn() -> bool,
) -> Result<(), RetouchError> {
    for spot in spots.iter().filter(|spot| spot.is_active()) {
        if is_cancelled() {
            return Err(RetouchError::Cancelled);
        }
        if let Some(resolved) = resolve(spot, image.width(), image.height())? {
            apply_spot(image, spot, &resolved, is_cancelled)?;
        }
    }
    Ok(())
}

/// The most scratch bytes [`apply_spots`] holds at once for `spots` on a `width` x `height`
/// frame: the source copy, the alpha and the heal pyramid of its largest spot. Only the windows are needed, so no stroke is rasterized.
pub fn scratch_bytes(spots: &[RetouchSpot], width: usize, height: usize) -> usize {
    let mut largest = 0usize;
    for spot in spots.iter().filter(|spot| spot.is_active()) {
        if let Some(Located { window, .. }) = locate(spot, width, height) {
            let pixel = size_of::<[f32; 3]>() + size_of::<f32>();
            let mut bytes = window.pixels().saturating_mul(pixel);
            if spot.mode == RetouchMode::Heal {
                bytes = bytes.saturating_add(Membrane::bytes(window.width(), window.height()));
            }
            largest = largest.max(bytes);
        }
    }
    largest
}

fn apply_spot(
    image: &mut LinearRgbImage<f32>,
    spot: &RetouchSpot,
    resolved: &ResolvedSpot,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<(), RetouchError> {
    let window = &resolved.window;
    // Copied first: the source may overlap the target, which is written in place.
    let mut patch = source_patch(image, window, resolved.offset);
    if spot.mode == RetouchMode::Heal {
        heal(image, window, &resolved.alpha, &mut patch, is_cancelled)?;
    }
    let stride = image.row_stride();
    let data = image.data_mut();
    for (row, y) in window.rows.clone().enumerate() {
        for (column, x) in window.columns.clone().enumerate() {
            let index = row * window.width() + column;
            let amount = resolved.alpha[index] * spot.opacity;
            if amount <= 0.0 {
                continue;
            }
            let pixel = &mut data[y * stride + 3 * x..][..3];
            for (value, source) in pixel.iter_mut().zip(patch[index]) {
                *value += (source - *value) * amount;
            }
        }
    }
    Ok(())
}

/// The source pixels for each window pixel: the image at the pixel moved by `offset`, with
/// coordinates outside the frame clamped to its edge.
fn source_patch(image: &LinearRgbImage<f32>, window: &Window, offset: [isize; 2]) -> Vec<[f32; 3]> {
    let clamp = |position: usize, shift: isize, size: usize| {
        position.saturating_add_signed(shift).min(size - 1)
    };
    let mut patch = Vec::with_capacity(window.pixels());
    for y in window.rows.clone() {
        let sy = clamp(y, offset[1], image.height());
        for x in window.columns.clone() {
            let sx = clamp(x, offset[0], image.width());
            patch.push(pixel(image, sx, sy));
        }
    }
    patch
}

/// Corrects `patch` towards the target: the membrane fill of `log(target) - log(source)`, which
/// is known around the spot (alpha 0), is added to the logarithm of the source. The correction
/// is a smooth factor, so the source keeps its texture relative to its brightness and a result
/// is never negative, however dark the target's surroundings are.
///
/// # Errors
/// [`RetouchError::Cancelled`] when `is_cancelled` turns true while the fill is fitted.
fn heal(
    image: &LinearRgbImage<f32>,
    window: &Window,
    alpha: &[f32],
    patch: &mut [[f32; 3]],
    is_cancelled: &dyn Fn() -> bool,
) -> Result<(), RetouchError> {
    let width = window.width();
    let correction = Membrane::fit(
        width,
        window.height(),
        |column, row| {
            let index = row * width + column;
            (alpha[index] == 0.0).then(|| {
                let target = pixel(
                    image,
                    window.columns.start + column,
                    window.rows.start + row,
                );
                std::array::from_fn(|ch| encode(target[ch]) - encode(patch[index][ch]))
            })
        },
        is_cancelled,
    )
    .ok_or(RetouchError::Cancelled)?;
    for (index, source) in patch.iter_mut().enumerate() {
        if alpha[index] > 0.0 {
            let difference = correction.at(index % width, index / width);
            for (value, d) in source.iter_mut().zip(difference) {
                *value = decode(encode(*value) + d);
            }
        }
    }
    Ok(())
}

/// Offset that keeps the logarithm of black finite: a heal works on `ln(max(v, 0) + offset)`.
/// Public so that the GPU twin encodes with the same value.
pub const HEAL_LOG_OFFSET: f32 = 1e-3;

fn encode(value: f32) -> f32 {
    (value.max(0.0) + HEAL_LOG_OFFSET).ln()
}

fn decode(value: f32) -> f32 {
    (value.exp() - HEAL_LOG_OFFSET).max(0.0)
}

fn pixel(image: &LinearRgbImage<f32>, x: usize, y: usize) -> [f32; 3] {
    let start = y * image.row_stride() + 3 * x;
    let data = image.data();
    [data[start], data[start + 1], data[start + 2]]
}

#[cfg(test)]
mod tests {
    use rohditor_edit::MaskPoint;

    use super::*;
    use crate::test_support::{image_from, spot};

    /// A 37x23 image (odd and not square) that rises to the right and down by a constant factor
    /// per pixel, differently per channel.
    fn clean(x: usize, y: usize) -> [f32; 3] {
        let (x, y) = (x as f32, y as f32);
        [
            0.1 * (0.04 * x).exp(),
            0.2 * (0.02 * y).exp(),
            0.3 * (0.01 * (x + y)).exp(),
        ]
    }

    /// [`clean`] with a bright blemish of radius 3 px around (10, 11).
    fn gradient_with_blemish() -> LinearRgbImage<f32> {
        image_from(37, 23, |x, y| {
            if (x as f32 + 0.5 - 10.0).hypot(y as f32 + 0.5 - 11.0) < 3.0 {
                clean(x, y).map(|v| v + 0.5)
            } else {
                clean(x, y)
            }
        })
    }

    fn value(image: &LinearRgbImage<f32>, x: usize, y: usize) -> [f32; 3] {
        pixel(image, x, y)
    }

    #[test]
    fn clone_copies_the_source_inside_and_leaves_the_rest() {
        let input = gradient_with_blemish();
        let mut image = input.clone();
        // Radius 5/37 of the long edge: 5 px around (10, 11), hard edge; source 15 px right.
        let mut clone = spot(RetouchMode::Clone, (10.0 / 37.0, 11.0 / 23.0), 5.0 / 37.0);
        clone.source_offset = MaskPoint {
            x: 15.0 / 37.0,
            y: 0.0,
        };
        apply_spots(&mut image, &[clone], &|| false).unwrap();
        for y in 0..23 {
            for x in 0..37 {
                let inside = (x as f32 + 0.5 - 10.0).hypot(y as f32 + 0.5 - 11.0) < 4.9;
                let outside = (x as f32 + 0.5 - 10.0).hypot(y as f32 + 0.5 - 11.0) > 5.1;
                if inside {
                    let (got, want) = (value(&image, x, y), value(&input, x + 15, y));
                    for ch in 0..3 {
                        assert!((got[ch] - want[ch]).abs() < 1e-6, "({x}, {y})");
                    }
                } else if outside {
                    assert_eq!(value(&image, x, y), value(&input, x, y), "({x}, {y})");
                }
            }
        }
    }

    #[test]
    fn heal_matches_the_source_to_the_target_surroundings() {
        // Target and source differ by the same factor everywhere, so healing removes the blemish
        // (up to the small offset that keeps the logarithm of black finite), while a clone
        // keeps the source's brightness: a factor exp(0.04 * 15) brighter in red.
        let input = gradient_with_blemish();
        let mut heal = spot(RetouchMode::Heal, (10.0 / 37.0, 11.0 / 23.0), 5.0 / 37.0);
        heal.source_offset = MaskPoint {
            x: 15.0 / 37.0,
            y: 2.0 / 23.0,
        };
        let mut healed = input.clone();
        apply_spots(&mut healed, std::slice::from_ref(&heal), &|| false).unwrap();
        let mut cloned = input.clone();
        let clone = RetouchSpot {
            mode: RetouchMode::Clone,
            ..heal
        };
        apply_spots(&mut cloned, &[clone], &|| false).unwrap();
        for (x, y) in [(10, 11), (8, 12), (12, 9), (7, 11)] {
            let (got, want) = (value(&healed, x, y), clean(x, y));
            for ch in 0..3 {
                let error = (got[ch] / want[ch] - 1.0).abs();
                assert!(error < 2e-3, "({x}, {y}): {got:?} {want:?}");
            }
            let ratio = value(&cloned, x, y)[0] / want[0];
            assert!((ratio - 0.6f32.exp()).abs() < 1e-4, "{ratio}");
        }
    }

    #[test]
    fn heal_scales_a_bright_texture_into_a_dark_area_without_clipping() {
        // A dark left half (0.01) and a striped bright right half (0.2 / 1.0 by column). An
        // additive correction would put the dark stripes far below black; a factor keeps them
        // positive and keeps the stripes' contrast ratio.
        let input = image_from(40, 20, |x, _| {
            if x < 20 {
                [0.01; 3]
            } else if x % 2 == 0 {
                [0.2; 3]
            } else {
                [1.0; 3]
            }
        });
        let mut heal = spot(RetouchMode::Heal, (8.0 / 40.0, 0.5), 4.0 / 40.0);
        heal.source_offset = MaskPoint {
            x: 20.0 / 40.0,
            y: 0.0,
        };
        let mut image = input.clone();
        apply_spots(&mut image, &[heal], &|| false).unwrap();
        let (dark, bright) = (value(&image, 8, 10)[0], value(&image, 9, 10)[0]);
        assert!(dark > 0.0 && bright > dark, "{dark} {bright}");
        assert!(bright < 0.05, "{bright}");
        assert!(bright / dark > 2.0, "{dark} {bright}");
    }

    #[test]
    fn opacity_and_feather_blend_part_of_the_way() {
        let input = gradient_with_blemish();
        let mut half = spot(RetouchMode::Clone, (10.0 / 37.0, 11.0 / 23.0), 5.0 / 37.0);
        half.source_offset = MaskPoint {
            x: 15.0 / 37.0,
            y: 0.0,
        };
        half.opacity = 0.5;
        let mut image = input.clone();
        apply_spots(&mut image, std::slice::from_ref(&half), &|| false).unwrap();
        let (before, source, after) = (
            value(&input, 10, 11),
            value(&input, 25, 11),
            value(&image, 10, 11),
        );
        for ch in 0..3 {
            assert!((after[ch] - (before[ch] + source[ch]) / 2.0).abs() < 1e-6);
        }

        // With a full feather the alpha falls off from the centre to the rim.
        let mut soft = half.clone();
        soft.opacity = 1.0;
        soft.feather = 1.0;
        let mut image = input.clone();
        apply_spots(&mut image, &[soft], &|| false).unwrap();
        let share = |x: usize| {
            let (before, source, after) = (
                value(&input, x, 11)[0],
                value(&input, x + 15, 11)[0],
                value(&image, x, 11)[0],
            );
            (after - before) / (source - before)
        };
        assert!(share(10) > 0.9 && share(12) < share(11) && share(13) < share(12));
        assert!(share(13) > 0.0);
    }

    #[test]
    fn spots_apply_in_order_and_inactive_ones_are_skipped() {
        // The second spot clones from where the first one painted.
        let input = image_from(30, 10, |x, _| [x as f32, 0.0, 1.0]);
        let mut first = spot(RetouchMode::Clone, (5.0 / 30.0, 0.5), 1.0 / 30.0);
        first.source_offset = MaskPoint {
            x: 20.0 / 30.0,
            y: 0.0,
        };
        let mut second = spot(RetouchMode::Clone, (15.0 / 30.0, 0.5), 1.0 / 30.0);
        second.source_offset = MaskPoint {
            x: -10.0 / 30.0,
            y: 0.0,
        };
        let mut image = input.clone();
        apply_spots(&mut image, &[first.clone(), second.clone()], &|| false).unwrap();
        // (4, 5) is inside both: the first spot writes 24 at x=4 and the second copies it to 14.
        assert_eq!(value(&image, 4, 4)[0], 24.0);
        assert_eq!(value(&image, 14, 4)[0], 24.0);

        let mut hidden = second;
        hidden.opacity = 0.0;
        let mut image = input.clone();
        apply_spots(&mut image, &[first, hidden], &|| false).unwrap();
        assert_eq!(value(&image, 14, 4)[0], 14.0);
    }

    #[test]
    fn a_source_beyond_the_frame_repeats_its_edge_and_cancellation_stops() {
        let input = image_from(20, 12, |x, y| [x as f32, y as f32, 0.5]);
        let mut edge = spot(RetouchMode::Clone, (0.9, 0.5), 1.5 / 20.0);
        edge.source_offset = MaskPoint { x: 0.5, y: 0.0 };
        let mut image = input.clone();
        apply_spots(&mut image, std::slice::from_ref(&edge), &|| false).unwrap();
        assert_eq!(value(&image, 18, 6), [19.0, 6.0, 0.5]);

        let mut image = input.clone();
        assert_eq!(
            apply_spots(&mut image, &[edge], &|| true),
            Err(RetouchError::Cancelled)
        );
        assert_eq!(image, input);
    }

    #[test]
    fn a_heal_stops_inside_its_fill_when_cancelled() {
        // The flag turns true on the second check, which is after the per-spot check and so
        // inside the fill of the one heal; the image must be left as it was.
        let input = gradient_with_blemish();
        let heal = spot(RetouchMode::Heal, (10.0 / 37.0, 11.0 / 23.0), 5.0 / 37.0);
        let checks = std::cell::Cell::new(0);
        let cancelled = || {
            checks.set(checks.get() + 1);
            checks.get() > 1
        };
        let mut image = input.clone();
        assert_eq!(
            apply_spots(&mut image, &[heal], &cancelled),
            Err(RetouchError::Cancelled)
        );
        assert_eq!(image, input);
    }

    #[test]
    fn scratch_covers_the_largest_spot_and_heal_needs_more() {
        let clone = spot(RetouchMode::Clone, (0.5, 0.5), 0.1);
        let heal = spot(RetouchMode::Heal, (0.5, 0.5), 0.1);
        let small = spot(RetouchMode::Heal, (0.5, 0.5), 0.02);
        let cloned = scratch_bytes(std::slice::from_ref(&clone), 300, 200);
        let healed = scratch_bytes(&[small.clone(), heal], 300, 200);
        assert!(cloned > 0 && healed > cloned);
        assert!(scratch_bytes(std::slice::from_ref(&small), 300, 200) < healed);
        assert_eq!(scratch_bytes(&[], 300, 200), 0);
    }
}
