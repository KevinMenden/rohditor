//! How sharp a frame is, to suggest a base.

use rohditor_raw::RawFrame;

use crate::pyramid::Pyramid;
use crate::site_planes::SitePlanes;
use crate::{IsCancelled, MergeError};

/// A sharpness score of `frame`. Only frames of the same burst can be compared; the one with the
/// highest score makes the best base.
///
/// It is the mean squared difference between neighbors in the brightness image, relative to its
/// squared mean. Noise adds to it, but equally in every frame of a burst.
///
/// # Errors
/// [`MergeError::Unsupported`] for a frame that is not a Bayer mosaic, or
/// [`MergeError::Cancelled`].
pub fn sharpness(frame: &RawFrame, is_cancelled: IsCancelled) -> Result<f64, MergeError> {
    let pyramid = Pyramid::new(&SitePlanes::new(frame)?, is_cancelled)?;
    let levels = pyramid.levels();
    // The second level has a quarter of the noise variance and still shows camera shake.
    let image = levels.get(1).unwrap_or(&levels[0]);
    let width = image.width();
    let mut differences = 0.0;
    let mut sum = 0.0;
    for rows in image
        .data()
        .chunks_exact(width)
        .collect::<Vec<_>>()
        .windows(2)
    {
        let mut row_differences = 0.0;
        for x in 0..width - 1 {
            let across = rows[0][x + 1] - rows[0][x];
            let down = rows[1][x] - rows[0][x];
            row_differences += across * across + down * down;
        }
        differences += f64::from(row_differences);
        sum += f64::from(rows[0].iter().sum::<f32>());
    }
    let samples = (width * (image.height() - 1)) as f64;
    let mean = (sum / samples).max(f64::EPSILON);
    Ok(differences / samples / (mean * mean))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Scene;

    #[test]
    fn a_shaken_frame_scores_lower() {
        let score = |shake| {
            let scene = Scene {
                shake,
                noise: 0.02,
                ..Scene::default()
            };
            sharpness(&scene.frame(400, 300), &|| false).unwrap()
        };
        let (steady, slight, strong) = (score(0.0), score(4.0), score(12.0));
        assert!(
            steady > slight && slight > strong,
            "{steady} {slight} {strong}"
        );
    }
}
