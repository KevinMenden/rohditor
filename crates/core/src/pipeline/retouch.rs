//! Retouch: the recipe's spot heal and clone spots, applied to the base.
//!
//! The spots run in the **Working space**, in linear light, after camera color conversion and
//! before every adjustment, so each slider still applies on top of them. They are part of the
//! [`DemosaicedBase`](super::DemosaicedBase) and of its cache level: moving a slider reuses the
//! retouched base, and only a change of the spots (or of what comes before them) repeats them.
//! A fit preview applies them to its reduced base, an export to the full-size one; the spots
//! are in normalized coordinates, so both show the same content, up to the rounding of a
//! spot's source offset to whole pixels at each size (at most half a fit-preview pixel).

use std::time::{Duration, Instant};

use rohditor_edit::EditRecipe;
use rohditor_image::LinearRgbImage;
use rohditor_retouch::{RetouchError, apply_spots, scratch_bytes};

use super::memory::{dimension_overflow, validate_working_set};
use crate::{CancellationToken, PipelineError};

/// Applies `recipe`'s spots to `image` in place; returns the time spent (zero without spots).
///
/// `retained_bytes` are the other buffers alive meanwhile (the decoded RAW), for the
/// working-set check.
pub(super) fn apply(
    image: &mut LinearRgbImage<f32>,
    recipe: &EditRecipe,
    retained_bytes: usize,
    cancellation: &CancellationToken,
) -> Result<Duration, PipelineError> {
    cancellation.checkpoint()?;
    if !recipe.retouch.is_active() {
        return Ok(Duration::ZERO);
    }
    let started = Instant::now();
    let spots = &recipe.retouch.spots;
    let (width, height) = (image.width(), image.height());
    let scratch = scratch_bytes(spots, width, height);
    let peak = retained_bytes
        .checked_add(size_of_val(image.data()))
        .and_then(|bytes| bytes.checked_add(scratch))
        .ok_or_else(|| dimension_overflow(width, height))?;
    validate_working_set(peak)?;
    apply_spots(image, spots, &|| cancellation.is_cancelled()).map_err(retouch_error)?;
    Ok(started.elapsed())
}

fn retouch_error(error: RetouchError) -> PipelineError {
    match error {
        RetouchError::Cancelled => PipelineError::Cancelled,
        RetouchError::Mask(error) => PipelineError::InvalidRecipe {
            field: "retouch.spots",
            reason: error.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use rohditor_edit::{MaskPoint, RetouchMode, RetouchSpot};
    use rohditor_image::LinearRgbSpace;

    use super::*;

    /// 9x5, the value of each pixel its column.
    fn columns() -> LinearRgbImage<f32> {
        let data = (0..5)
            .flat_map(|_| (0..9).flat_map(|x| [x as f32; 3]))
            .collect();
        LinearRgbImage::new(9, 5, 27, LinearRgbSpace::Rec2020D65, data).expect("image")
    }

    fn recipe_with_clone() -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.retouch.spots.push(RetouchSpot {
            mode: RetouchMode::Clone,
            points: vec![MaskPoint {
                x: 2.5 / 9.0,
                y: 0.5,
            }],
            radius: 0.5 / 9.0,
            feather: 0.0,
            opacity: 1.0,
            source_offset: MaskPoint {
                x: 4.0 / 9.0,
                y: 0.0,
            },
        });
        recipe
    }

    #[test]
    fn spots_change_the_image_and_no_spots_change_nothing() {
        let token = CancellationToken::new();
        let mut image = columns();
        let elapsed = apply(&mut image, &EditRecipe::default(), 0, &token).expect("apply");
        assert!(elapsed.is_zero());
        assert_eq!(image, columns());

        apply(&mut image, &recipe_with_clone(), 0, &token).expect("apply");
        assert_eq!(image.pixel(2, 2), Some([6.0; 3].as_slice()));
        assert_eq!(image.pixel(3, 2), Some([3.0; 3].as_slice()));
    }

    #[test]
    fn cancellation_and_the_working_set_limit_stop_the_spots() {
        let token = CancellationToken::new();
        token.cancel();
        let mut image = columns();
        assert!(matches!(
            apply(&mut image, &recipe_with_clone(), 0, &token),
            Err(PipelineError::Cancelled)
        ));
        let token = CancellationToken::new();
        assert!(matches!(
            apply(&mut image, &recipe_with_clone(), usize::MAX / 2, &token),
            Err(PipelineError::WorkingSetLimit { .. })
        ));
        assert_eq!(image, columns());
    }
}
