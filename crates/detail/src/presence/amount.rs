//! How strongly a presence slider acts at each pixel.
//!
//! The global slider is one number for the whole image. Mask layers add per-pixel offsets to it
//! (`alpha * local amount`, summed over layers), so the filtered planes of a stage are computed
//! once and only the final blend varies across the frame.

use crate::DetailError;

/// Per-pixel offsets on the presence sliders, one plane per slider that some mask uses.
///
/// Each plane holds `width * height` values in row order (no padding). `None` means no offset
/// anywhere, which is also what a plane of zeros does, only cheaper.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalPresence<'a> {
    pub texture: Option<&'a [f32]>,
    pub clarity: Option<&'a [f32]>,
    pub dehaze: Option<&'a [f32]>,
}

impl LocalPresence<'_> {
    pub(super) fn validate(&self, width: usize, height: usize) -> Result<(), DetailError> {
        let expected = width * height;
        for plane in [self.texture, self.clarity, self.dehaze]
            .into_iter()
            .flatten()
        {
            if plane.len() != expected {
                return Err(DetailError::DataLength {
                    width,
                    height,
                    expected,
                    actual: plane.len(),
                });
            }
        }
        Ok(())
    }
}

/// One slider over the image: the global value plus optional per-pixel offsets.
#[derive(Debug, Clone, Copy)]
pub(super) struct Amount<'a> {
    global: f32,
    offsets: Option<&'a [f32]>,
}

impl<'a> Amount<'a> {
    pub(super) const fn new(global: f32, offsets: Option<&'a [f32]>) -> Self {
        Self { global, offsets }
    }

    /// True when the stage has nothing to do anywhere.
    pub(super) fn is_neutral(self) -> bool {
        self.global == 0.0 && self.offsets.is_none()
    }

    /// The amounts of row `y` of a `width` wide image.
    pub(super) fn row(self, y: usize, width: usize) -> RowAmount<'a> {
        RowAmount {
            global: self.global,
            offsets: self.offsets.map(|plane| &plane[y * width..(y + 1) * width]),
        }
    }

    /// Whether any pixel gets a positive amount.
    pub(super) fn any_positive(self) -> bool {
        match self.offsets {
            None => self.global > 0.0,
            Some(plane) => plane
                .iter()
                .any(|&offset| combine(self.global, offset) > 0.0),
        }
    }
}

/// [`Amount`] for one row.
#[derive(Debug, Clone, Copy)]
pub(super) struct RowAmount<'a> {
    global: f32,
    offsets: Option<&'a [f32]>,
}

impl RowAmount<'_> {
    /// The amount at column `x`, in `-1..=1`.
    #[inline]
    pub(super) fn at(self, x: usize) -> f32 {
        match self.offsets {
            None => self.global,
            Some(offsets) => combine(self.global, offsets[x]),
        }
    }
}

/// Global plus a local offset, kept in the slider range. A non-finite offset counts as none.
#[inline]
fn combine(global: f32, offset: f32) -> f32 {
    if offset.is_finite() {
        (global + offset).clamp(-1.0, 1.0)
    } else {
        global
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_add_to_the_global_amount_and_stay_in_range() {
        let offsets = [0.0, 0.5, 2.0, -3.0, f32::NAN, 0.25];
        let amount = Amount::new(0.25, Some(&offsets));
        let second_row = amount.row(1, 3);
        assert_eq!(
            [second_row.at(0), second_row.at(1), second_row.at(2)],
            [-1.0, 0.25, 0.5]
        );
        let first_row = amount.row(0, 3);
        assert_eq!(
            [first_row.at(0), first_row.at(1), first_row.at(2)],
            [0.25, 0.75, 1.0]
        );
        assert!(!amount.is_neutral());
        assert!(Amount::new(0.0, None).is_neutral());
    }

    #[test]
    fn any_positive_looks_at_every_pixel() {
        assert!(!Amount::new(-0.5, None).any_positive());
        assert!(Amount::new(-0.5, Some(&[0.0, 0.0, 0.7])).any_positive());
        assert!(!Amount::new(0.0, Some(&[0.0, -0.2])).any_positive());
    }

    #[test]
    fn planes_must_cover_the_image() {
        let short = [0.0; 5];
        let local = LocalPresence {
            clarity: Some(&short),
            ..LocalPresence::default()
        };
        assert!(local.validate(2, 3).is_err());
        assert!(local.validate(5, 1).is_ok());
    }
}
