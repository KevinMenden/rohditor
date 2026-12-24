//! Texture, clarity and dehaze of mask layers.
//!
//! The presence filters look at neighbourhoods, so they run after the per-pixel adjustment
//! loop, on the whole image. A layer cannot blend its own filtered copy in the way the
//! per-pixel terms do; instead it varies the slider amounts across the frame. With `a_i` the
//! alpha of layer `i`, a slider's amount at a pixel is
//! `global + sum a_i * local_i`, clamped to the slider range by `rohditor_detail`. The filtered
//! planes are computed once, and only the final blend differs per pixel.
//!
//! The alphas are evaluated on the image as it enters the adjustment stage, before the per-pixel
//! loop changes it, so range masks select exactly what they select for the other terms.

use rayon::prelude::*;
use rohditor_detail::LocalPresence;
use rohditor_edit::PresenceAdjustments;
use rohditor_image::LinearRgbImage;

use super::{LocalStage, RowAlphas};
use crate::{CancellationToken, PipelineError};

/// The three presence sliders, in the order of [`PresenceOffsets::planes`].
const SLIDERS: [fn(&PresenceAdjustments) -> f32; 3] = [
    |presence| presence.texture,
    |presence| presence.clarity,
    |presence| presence.dehaze,
];

/// Per-pixel offsets on the global texture, clarity and dehaze of one frame. A plane only
/// exists for a slider that some layer sets.
#[derive(Debug, Default)]
pub(crate) struct PresenceOffsets {
    /// Texture, clarity and dehaze; each `width * height` values in row order.
    planes: [Option<Vec<f32>>; 3],
}

impl PresenceOffsets {
    /// The offsets as the presence filters take them.
    pub(crate) fn as_local(&self) -> LocalPresence<'_> {
        let [texture, clarity, dehaze] = self.planes.each_ref().map(Option::as_deref);
        LocalPresence {
            texture,
            clarity,
            dehaze,
        }
    }

    /// Bytes of the offset planes.
    pub(crate) fn bytes(&self) -> usize {
        let planes = self.planes.iter().flatten();
        planes.map(|plane| size_of_val(plane.as_slice())).sum()
    }
}

impl LocalStage {
    /// How many offset planes [`Self::presence_offsets`] allocates.
    pub(super) fn presence_planes(&self) -> usize {
        SLIDERS
            .iter()
            .filter(|slider| self.sets_presence(**slider))
            .count()
    }

    fn sets_presence(&self, slider: fn(&PresenceAdjustments) -> f32) -> bool {
        self.presence
            .iter()
            .any(|&index| slider(&self.layers[index].presence) != 0.0)
    }

    /// The local presence offsets for `image` (the frame as it enters the adjustment stage), or
    /// `None` when no layer has texture, clarity or dehaze. `to_reference` is the same function
    /// that [`Self::evaluate_row`] takes.
    pub(crate) fn presence_offsets(
        &self,
        image: &LinearRgbImage<f32>,
        to_reference: impl Fn(&mut [f32; 3]) + Sync,
        cancellation: &CancellationToken,
    ) -> Result<Option<PresenceOffsets>, PipelineError> {
        if self.presence.is_empty() {
            return Ok(None);
        }
        let (width, stride) = (self.width, image.row_stride());
        let used: Vec<usize> = (0..SLIDERS.len())
            .filter(|&slider| self.sets_presence(SLIDERS[slider]))
            .collect();
        let mut planes: Vec<Vec<f32>> = used
            .iter()
            .map(|_| vec![0.0; width * self.height])
            .collect();
        // One row of every used plane per task.
        let mut rows: Vec<Vec<&mut [f32]>> = (0..self.height)
            .map(|_| Vec::with_capacity(used.len()))
            .collect();
        for plane in &mut planes {
            for (row, out) in rows.iter_mut().zip(plane.chunks_mut(width)) {
                row.push(out);
            }
        }
        rows.into_par_iter().enumerate().try_for_each_init(
            RowAlphas::default,
            |alphas, (y, mut outs)| -> Result<(), PipelineError> {
                cancellation.checkpoint()?;
                let pixels = &image.data()[y * stride..][..width * 3];
                self.evaluate_row(y, pixels, &to_reference, alphas);
                for (out, &slider) in outs.iter_mut().zip(&used) {
                    self.sum_row(alphas, SLIDERS[slider], out);
                }
                Ok(())
            },
        )?;
        let mut offsets = PresenceOffsets::default();
        for (plane, slider) in planes.into_iter().zip(used) {
            offsets.planes[slider] = Some(plane);
        }
        Ok(Some(offsets))
    }

    /// `out[x] = sum a_i * slider_i` over the layers with presence, for the row in `alphas`.
    fn sum_row(
        &self,
        alphas: &RowAlphas,
        slider: fn(&PresenceAdjustments) -> f32,
        out: &mut [f32],
    ) {
        for &index in &self.presence {
            let amount = slider(&self.layers[index].presence);
            if amount == 0.0 {
                continue;
            }
            let layer_alphas = &alphas.values[index * self.width..][..self.width];
            for (out, &alpha) in out.iter_mut().zip(layer_alphas) {
                if alpha > 0.0 {
                    *out += alpha * amount;
                }
            }
        }
    }
}
