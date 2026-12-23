//! Measures on the samples how much brighter one frame is than another.
//!
//! The exposure in a file is a rounded number (1/250 s is often 1/256 s), and the light may have
//! changed between two photos. Even a few percent would show as an edge where the merged photo
//! changes from one frame to the other.

use rayon::prelude::*;

use crate::align::Movement;
use crate::site_planes::SitePlanes;

/// Side of the squares that are compared, in site-plane pixels. Each site has its own.
const SQUARE: usize = 8;
/// Squares with a sample brighter than this fraction of white say too little: they may be clipped.
const BRIGHTEST: f32 = 0.9;
/// Darker squares depend on the black level being exact.
const DARKEST: f32 = 0.004;
const MIN_SQUARES: usize = 50;

/// How many times brighter `other` is than `base`: the median over the squares that both frames
/// recorded well, where `movement` says that they show the same. `None` when there are too few.
pub(super) fn measure_ratio(
    base: &SitePlanes,
    other: &SitePlanes,
    movement: Movement,
) -> Option<f32> {
    let (width, height) = (base.width(), base.height());
    let brightest = BRIGHTEST * other.white_on_scale_of(base);
    let center = [width, height].map(|length| length as f32 / 2.0);
    let mut squares: Vec<(f32, f32)> = (0..height / SQUARE)
        .into_par_iter()
        .flat_map_iter(|row| (0..width / SQUARE).map(move |column| [column, row]))
        .flat_map_iter(|square| {
            let corner = square.map(|i| i * SQUARE);
            let middle = [0, 1].map(|i| (corner[i] + SQUARE / 2) as f32 - center[i]);
            let shift = movement.at(middle).map(|shift| shift.round() as isize);
            (0..4).filter_map(move |site| {
                let own = mean(base, site, corner, brightest)?;
                let moved = [
                    corner[0].checked_add_signed(shift[0])?,
                    corner[1].checked_add_signed(shift[1])?,
                ];
                let others = mean(other, site, moved, brightest)?;
                Some((others / own, others.min(own)))
            })
        })
        .collect();
    (squares.len() >= MIN_SQUARES).then(|| weighted_median(&mut squares))
}

/// The mean of a site's samples in a square. `None` when one is too bright, the mean is too dark
/// or the square is not all in the frame.
fn mean(planes: &SitePlanes, site: usize, [x, y]: [usize; 2], brightest: f32) -> Option<f32> {
    if x + SQUARE > planes.width() || y + SQUARE > planes.height() {
        return None;
    }
    let mut sum = 0.0;
    for y in y..y + SQUARE {
        for sample in planes.row(site, x, y, SQUARE) {
            if sample > brightest {
                return None;
            }
            sum += sample;
        }
    }
    let mean = sum / (SQUARE * SQUARE) as f32;
    (mean > DARKEST).then_some(mean)
}

/// Of the first of each pair, weighted by the second.
fn weighted_median(values: &mut [(f32, f32)]) -> f32 {
    values.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = 0.5 * values.iter().map(|value| value.1).sum::<f32>();
    let mut sum = 0.0;
    for (value, weight) in values.iter() {
        sum += weight;
        if sum >= half {
            return *value;
        }
    }
    1.0
}
