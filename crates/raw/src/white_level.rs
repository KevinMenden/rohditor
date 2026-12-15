//! The white level a file really saturates at, measured on its data.
//!
//! `rawler` takes Canon white levels from the ColorData specular white or its
//! camera database, and the format qualification (`crates/raw/QUALIFICATION.md`)
//! found them wrong both ways: too low for bodies such as the EOS 5D Mark IV
//! (blown skies turn magenta, because the channels are clipped at white before
//! they really saturate) and too high for bodies such as the EOS 50D (the
//! sensor saturates at 0.90 of white, so highlight handling never sees the
//! clipping). DNGs from phones and action cameras are off the same way: many
//! Huawei phones clip at 0.94 of the declared white, and a YI 4K reaches twice
//! it. Where the data piles up at its maximum, that pile is where the sensor
//! saturates.

use rawler::decoders::FormatHint;

use crate::ImageRect;

/// Width of the window at the top of the histogram, as a share of the
/// black-to-maximum range. Clipping piles up within it; Sony bodies, for
/// comparison, saturate over a shoulder about 3% wide.
const PLATEAU_WINDOW: f32 = 0.02;
/// The top window holds a clipped plateau when it has at least this many
/// photosites and this many times as many as the window just below it. A
/// natural highlight tail thins out toward its maximum; clipping piles up.
const MIN_PLATEAU_SITES: u64 = 50;
const MIN_PLATEAU_RATIO: u64 = 3;
/// A plateau this far or less from black to the metadata white is a dark,
/// flat channel rather than saturation. The lowest real one found so far is the
/// EOS 1000D's, at 0.23 of `rawler`'s 14-bit white for its 12-bit data.
const MIN_PLATEAU_LEVEL: f32 = 0.2;

/// Whether this format's white level is measured on the data.
pub(crate) fn is_measured(format_hint: FormatHint) -> bool {
    matches!(
        format_hint,
        FormatHint::CR2 | FormatHint::CR3 | FormatHint::CRW | FormatHint::DNG
    )
}

/// The red, green and blue white levels for `area` of the mosaic, whose
/// photosite at (`x`, `y`) has the color `color_at(x, y)` (0 red, 1 green,
/// 2 blue). Canon channels saturate at slightly different values (the EOS 50D
/// at 0.90, 0.92 and 0.90 of its metadata white), so each color is measured on
/// its own: the top of its clipped plateau when it has one, otherwise the
/// metadata white, raised to the color's maximum if the data goes past it.
pub(crate) fn measured(
    mosaic: &[u16],
    row_stride: usize,
    area: ImageRect,
    color_at: impl Fn(usize, usize) -> usize,
    black_levels: &[f32],
    white_levels: &[f32],
) -> Vec<f32> {
    // Per-site black differences are a few codes at most, far below the
    // plateau window and the level threshold.
    let black = black_levels.iter().sum::<f32>() / black_levels.len().max(1) as f32;
    let metadata_white = white_levels.iter().copied().fold(0.0, f32::max);
    let histograms = histograms(mosaic, row_stride, area, color_at);
    histograms
        .map(|histogram| channel_white(&histogram, black, metadata_white))
        .to_vec()
}

fn channel_white(histogram: &[u64], black: f32, metadata_white: f32) -> f32 {
    let Some(maximum) = histogram.iter().rposition(|count| *count > 0) else {
        return metadata_white;
    };
    let window = (PLATEAU_WINDOW * (maximum as f32 - black)).ceil().max(1.0) as usize;
    let top_start = maximum.saturating_sub(window - 1);
    let below_start = top_start.saturating_sub(window);
    let top_sites: u64 = histogram[top_start..=maximum].iter().sum();
    let below_sites: u64 = histogram[below_start..top_start].iter().sum();
    // Without a usable metadata white (missing, or not above black) there is
    // no range to place the plateau in, so the plateau test decides alone.
    let high_enough = metadata_white <= black
        || (maximum as f32 - black) / (metadata_white - black) > MIN_PLATEAU_LEVEL;
    if high_enough && top_sites >= MIN_PLATEAU_SITES && top_sites >= MIN_PLATEAU_RATIO * below_sites
    {
        maximum as f32
    } else {
        metadata_white.max(maximum as f32)
    }
}

/// One value histogram per color. Colors beyond blue (a fourth CFA color) are
/// left out.
fn histograms(
    mosaic: &[u16],
    row_stride: usize,
    area: ImageRect,
    color_at: impl Fn(usize, usize) -> usize,
) -> [Vec<u64>; 3] {
    let mut histograms = [(); 3].map(|()| vec![0_u64; usize::from(u16::MAX) + 1]);
    for (y, row) in mosaic
        .chunks_exact(row_stride)
        .enumerate()
        .skip(area.y)
        .take(area.height)
    {
        for (x, &value) in row.iter().enumerate().skip(area.x).take(area.width) {
            if let Some(histogram) = histograms.get_mut(color_at(x, y)) {
                histogram[usize::from(value)] += 1;
            }
        }
    }
    histograms
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 40;

    /// A 40x40 mosaic of `base` with `count` sites set to each listed value,
    /// and a bright masked border column that the area leaves out.
    fn mosaic(base: u16, entries: &[(u16, usize)]) -> (Vec<u16>, ImageRect) {
        let mut mosaic = vec![base; WIDTH * WIDTH];
        let mut next = 0;
        for &(value, count) in entries {
            for site in &mut mosaic[next..next + count] {
                *site = value;
            }
            next += count;
        }
        let area = ImageRect {
            x: 0,
            y: 0,
            width: WIDTH - 1,
            height: WIDTH,
        };
        for row in mosaic.as_chunks_mut::<WIDTH>().0 {
            row[WIDTH - 1] = u16::MAX;
        }
        (mosaic, area)
    }

    /// The measured white of an all-green mosaic.
    fn white(data: &[u16], area: ImageRect, black: f32, metadata_white: f32) -> f32 {
        measured(data, WIDTH, area, |_, _| 1, &[black], &[metadata_white])[1]
    }

    #[test]
    fn each_color_is_measured_on_its_own() {
        // RGGB with red clipped at 13060 and blue never reaching white.
        let mut data = vec![2000; WIDTH * WIDTH];
        let rggb = |x: usize, y: usize| [[0, 1], [1, 2]][y % 2][x % 2];
        for y in 0..WIDTH {
            for x in 0..WIDTH {
                if rggb(x, y) == 0 && y < 20 {
                    data[y * WIDTH + x] = 13_060;
                }
            }
        }
        let area = ImageRect {
            x: 0,
            y: 0,
            width: WIDTH,
            height: WIDTH,
        };

        assert_eq!(
            measured(&data, WIDTH, area, rggb, &[1024.0; 4], &[14_512.0]),
            [13_060.0, 14_512.0, 14_512.0]
        );
    }

    #[test]
    fn a_plateau_below_white_lowers_it() {
        // EOS 50D: clipped at 0.90 of the metadata white.
        let (data, area) = mosaic(2000, &[(12_900, 10), (13_060, 300)]);

        assert_eq!(white(&data, area, 1024.0, 14_512.0), 13_060.0);
    }

    #[test]
    fn a_plateau_above_white_raises_it() {
        // EOS 5D Mark IV: clipped at 16383 against a metadata white of 14008.
        let (data, area) = mosaic(2000, &[(16_000, 20), (16_383, 400)]);

        assert_eq!(white(&data, area, 512.0, 14_008.0), 16_383.0);
    }

    #[test]
    fn a_thinning_tail_keeps_white_unless_the_data_passes_it() {
        let tail = [(9_200, 400), (9_400, 60), (9_500, 10)];
        let (data, area) = mosaic(2000, &tail);
        assert_eq!(white(&data, area, 512.0, 14_008.0), 14_008.0);

        let (data, area) = mosaic(2000, &[(13_500, 400), (14_100, 10)]);
        assert_eq!(white(&data, area, 512.0, 14_008.0), 14_100.0);
    }

    #[test]
    fn without_a_metadata_white_the_plateau_decides_alone() {
        let (data, area) = mosaic(2000, &[(12_900, 10), (13_060, 300)]);
        assert_eq!(white(&data, area, 1024.0, 0.0), 13_060.0);
        assert_eq!(white(&data, area, 1024.0, 1024.0), 13_060.0);

        // No plateau: the data's maximum is the only white there is.
        let (data, area) = mosaic(2000, &[(9_200, 400), (9_400, 60), (9_500, 10)]);
        assert_eq!(white(&data, area, 1024.0, 0.0), 9_500.0);
    }

    #[test]
    fn too_few_sites_at_the_top_are_no_plateau() {
        let (data, area) = mosaic(2000, &[(13_060, 49)]);

        assert_eq!(white(&data, area, 1024.0, 14_512.0), 14_512.0);
    }

    #[test]
    fn only_canon_and_dng_are_measured() {
        assert!(is_measured(FormatHint::CR2));
        assert!(is_measured(FormatHint::CR3));
        assert!(!is_measured(FormatHint::ARW));
        assert!(is_measured(FormatHint::DNG));
        assert!(!is_measured(FormatHint::NEF));
    }
}
