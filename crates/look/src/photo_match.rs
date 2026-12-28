use rohditor_edit::ToneCurve;

use crate::tone_fit::fit_tone;
use crate::{LUMA_BINS, LuminanceHistogram, ToneFitError};

/// Where the matched curve gets its points, denser in the shadows like the knots of the fit.
/// With the two end points they fill a [`ToneCurve`].
const CURVE_INPUTS: [f32; 14] = [
    0.02, 0.05, 0.09, 0.14, 0.20, 0.27, 0.34, 0.42, 0.50, 0.59, 0.68, 0.77, 0.86, 0.94,
];

/// The tone curve that gives one photo the tones of another, already edited one.
///
/// `photo` is the histogram of the photo rendered with `current` as its tone curve, and
/// `reference` that of the other photo. The fit maps the first distribution onto the second,
/// and the result is that map applied after `current`, so the photo's other edits stay as
/// they are and matching again changes little.
///
/// The two photos usually show different scenes, so this matches how much of the picture is
/// dark, middle and bright, not any particular subject. No curve can split an even area, such
/// as a clipped sky, into the tones of the reference, so the match can stay incomplete: measure
/// the new render with [`tone_difference`].
pub fn match_tone_curve(
    current: &ToneCurve,
    photo: &LuminanceHistogram,
    reference: &LuminanceHistogram,
) -> Result<ToneCurve, ToneFitError> {
    let fit = fit_tone(photo, reference, ["photo", "reference"])?;
    let mut previous = 0.0_f32;
    // The fit keeps black and white, so the ends only move if those of `current` did.
    let points = [&[0.0], CURVE_INPUTS.as_slice(), &[1.0]]
        .concat()
        .into_iter();
    let points = points.map(|input| {
        // Rounding in the two splines must not make the curve fall.
        previous = (fit.tone.evaluate(current.evaluate(input))).clamp(previous, 1.0);
        [input, previous]
    });
    Ok(ToneCurve {
        points: points.collect(),
    })
}

/// How far apart the tones of two images are: the mean distance, in 8-bit display levels,
/// between equally ranked pixels (darkest with darkest, up to brightest with brightest).
///
/// Unlike [`crate::compare_proxies`] it does not compare positions, so it also works for
/// photos of different scenes. `None` when an image has no pixels.
#[must_use]
pub fn tone_difference(a: &LuminanceHistogram, b: &LuminanceHistogram) -> Option<f32> {
    let (a_total, b_total) = (a.iter().sum::<u64>(), b.iter().sum::<u64>());
    if a_total == 0 || b_total == 0 {
        return None;
    }
    // The mean distance between ranked values is the area between the cumulative shares.
    let (mut a_sum, mut b_sum) = (0_u64, 0_u64);
    let area: f64 = (0..LUMA_BINS)
        .map(|level| {
            a_sum += a[level];
            b_sum += b[level];
            (a_sum as f64 / a_total as f64 - b_sum as f64 / b_total as f64).abs()
        })
        .sum();
    Some(area as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An asymmetric distribution peaking at `peak`, over levels 5 to 230.
    fn histogram(peak: i64) -> LuminanceHistogram {
        std::array::from_fn(|level| {
            let level = level as i64;
            if (5..=230).contains(&level) {
                (2_000 - 9 * (level - peak).abs()).max(50) as u64
            } else {
                0
            }
        })
    }

    /// `source` as it looks after `curve`.
    fn through(source: &LuminanceHistogram, curve: &ToneCurve) -> LuminanceHistogram {
        let mut mapped = [0; LUMA_BINS];
        for (level, &count) in source.iter().enumerate() {
            let output = curve.evaluate(level as f32 / 255.0) * 255.0;
            mapped[output.round() as usize] += count;
        }
        mapped
    }

    #[test]
    fn the_matched_curve_gives_the_photo_the_reference_tones() {
        let (photo, reference) = (histogram(60), histogram(150));
        let curve = match_tone_curve(&ToneCurve::default(), &photo, &reference).expect("fit");
        curve.validate().expect("valid curve");
        let before = tone_difference(&photo, &reference).expect("pixels");
        let after = tone_difference(&through(&photo, &curve), &reference).expect("pixels");
        assert!(before > 15.0, "{before}");
        assert!(after < 1.5, "{after}");
    }

    #[test]
    fn the_match_is_applied_after_the_curve_the_photo_has() {
        let (unedited, reference) = (histogram(60), histogram(150));
        // The photo starts with a curve that darkens it, and is measured with it.
        let current = ToneCurve::through(&[[0.4, 0.25], [0.8, 0.7]]);
        let photo = through(&unedited, &current);
        let curve = match_tone_curve(&current, &photo, &reference).expect("fit");
        let after = tone_difference(&through(&unedited, &curve), &reference).expect("pixels");
        assert!(after < 2.5, "{after}");
    }

    #[test]
    fn matching_works_through_a_faded_curve() {
        let (unedited, reference) = (histogram(60), histogram(150));
        let current = ToneCurve::through(&[[0.0, 0.15], [0.5, 0.5], [1.0, 0.85]]);
        let photo = through(&unedited, &current);
        let curve = match_tone_curve(&current, &photo, &reference).expect("fit");
        curve.validate().expect("valid curve");
        let after = tone_difference(&through(&unedited, &curve), &reference).expect("pixels");
        assert!(after < 2.5, "{after}");
        // Matched to itself, the photo keeps its lifted black and lowered white.
        let same = match_tone_curve(&current, &photo, &photo).expect("fit");
        for (input, kept) in [(0.0, 0.15), (1.0, 0.85)] {
            let output = same.evaluate(input);
            assert!((output - kept).abs() < 0.02, "{input} became {output}");
        }
    }

    #[test]
    fn a_photo_that_cannot_be_matched_is_named() {
        let mut flat = [0; LUMA_BINS];
        flat[100] = 10_000;
        let curve = ToneCurve::default();
        assert_eq!(
            match_tone_curve(&curve, &flat, &histogram(150)),
            Err(ToneFitError::LowContrast { image: "photo" })
        );
        assert_eq!(
            match_tone_curve(&curve, &histogram(60), &flat),
            Err(ToneFitError::LowContrast { image: "reference" })
        );
    }

    #[test]
    fn tone_difference_is_the_mean_level_distance() {
        let at = |level: usize, count| {
            let mut histogram = [0; LUMA_BINS];
            histogram[level] = count;
            histogram
        };
        // Images of different sizes compare by share.
        let difference = tone_difference(&at(40, 10), &at(65, 300)).expect("pixels");
        assert!((difference - 25.0).abs() < 1.0e-4);
        assert_eq!(tone_difference(&at(40, 10), &at(40, 7)), Some(0.0));
        assert_eq!(tone_difference(&at(40, 0), &at(40, 7)), None);
    }
}
