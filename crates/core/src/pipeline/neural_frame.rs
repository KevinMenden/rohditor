//! The neural demosaic's result, kept so the denoise strength can change (#253).
//!
//! The network runs once, fully denoising. A camera source keeps that frame and
//! the noise it removed ([`Grain`]), and composes its image at the recipe's
//! strength: a new strength costs one bilinear pass, not the network.

use std::sync::Arc;

use rohditor_edit::EditRecipe;
use rohditor_image::LinearRgbImage;
use rohditor_neural::Grain;

use crate::PipelineError;

/// Whether pixels developed at neural denoise strength `applied` (`None`: not
/// by the neural demosaic, which no strength changes) serve `recipe`. Retained
/// sources must check this besides their detail provenance, which leaves the
/// strength out because it acts before the detail stage.
#[must_use]
pub fn neural_denoise_matches(applied: Option<f32>, recipe: &EditRecipe) -> bool {
    applied.is_none_or(|strength| strength == recipe.noise_reduction.neural)
}

#[derive(Debug, Clone)]
pub(super) struct NeuralFrame {
    denoised: Arc<LinearRgbImage<f32>>,
    grain: Arc<Grain>,
    /// The strength of the image composed last.
    strength: f32,
}

impl NeuralFrame {
    /// Keep `denoised` and its `grain`; also returns the image at `strength`.
    pub(super) fn new(
        denoised: LinearRgbImage<f32>,
        grain: Grain,
        strength: f32,
    ) -> Result<(Self, Arc<LinearRgbImage<f32>>), PipelineError> {
        let frame = Self {
            denoised: Arc::new(denoised),
            grain: Arc::new(grain),
            strength,
        };
        let image = frame.compose()?;
        Ok((frame, image))
    }

    /// The image at `strength`, or `None` if the last one already had it.
    pub(super) fn recompose(
        &mut self,
        strength: f32,
    ) -> Result<Option<Arc<LinearRgbImage<f32>>>, PipelineError> {
        if strength == self.strength {
            return Ok(None);
        }
        self.strength = strength;
        self.compose().map(Some)
    }

    /// Bytes held besides `image`, the composed image.
    pub(super) fn extra_bytes(&self, image: &Arc<LinearRgbImage<f32>>) -> usize {
        let denoised = if Arc::ptr_eq(image, &self.denoised) {
            0
        } else {
            size_of_val(self.denoised.data())
        };
        denoised + self.grain.buffer_bytes()
    }

    /// At full strength the image is the denoised frame itself.
    fn compose(&self) -> Result<Arc<LinearRgbImage<f32>>, PipelineError> {
        if self.strength >= 1.0 {
            return Ok(Arc::clone(&self.denoised));
        }
        let mut image = LinearRgbImage::clone(&self.denoised);
        self.grain.add_to(&mut image, 1.0 - self.strength)?;
        Ok(Arc::new(image))
    }
}
