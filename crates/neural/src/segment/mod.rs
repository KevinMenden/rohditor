//! Segmentation of a photo into a soft mask (AI masks, epic #160).
//!
//! The model contract is in `ml/masks.md`: the photo is squashed (aspect ratio
//! not kept) to the network's square input size, scaled to `[0, 1]` and
//! normalised with the ImageNet mean and standard deviation; the network
//! returns `[1, 1, S, S]` as logits or as a probability, and the map is
//! stretched back to the photo's size. Inference sits behind [`TileRunner`],
//! like the demosaicer's.
//!
//! This crate knows nothing about photos, caches or threads: it turns one
//! proxy render into one [`MaskMap`].

pub(crate) mod resize;

use std::fmt;

use rohditor_image::DisplayRgbImage;

use crate::NeuralError;
use crate::model::ModelId;
use crate::runner::{TileRunner, TileTensor};
use resize::resize_plane;

const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];

/// What the network's mask output holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskOutput {
    /// Raw logits; a sigmoid turns them into probabilities.
    Logits,
    /// Probabilities already, only clamped to `[0, 1]`.
    Probability,
}

/// The input/output contract of one segmentation model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentationSpec {
    /// Side of the square network input.
    pub input_size: usize,
    pub output: MaskOutput,
    /// Index of the network output that holds the mask.
    pub output_index: usize,
}

impl SegmentationSpec {
    /// BiRefNet_lite: salient subject, 1024², logits.
    pub const SUBJECT: Self = Self {
        input_size: 1024,
        output: MaskOutput::Logits,
        output_index: 0,
    };

    /// skyseg: sky, 320², probability from the first of two outputs.
    pub const SKY: Self = Self {
        input_size: 320,
        output: MaskOutput::Probability,
        output_index: 0,
    };
}

/// A single-channel map of values in `[0, 1]`: the probability that each
/// pixel belongs to the mask.
#[derive(Debug, Clone, PartialEq)]
pub struct MaskMap {
    width: usize,
    height: usize,
    data: Vec<f32>,
}

impl MaskMap {
    pub fn new(width: usize, height: usize, data: Vec<f32>) -> Result<Self, NeuralError> {
        if width.checked_mul(height) != Some(data.len()) {
            return Err(NeuralError::invalid_input(format!(
                "a {width}x{height} mask needs {width}*{height} values, got {}",
                data.len()
            )));
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    #[must_use]
    pub const fn width(&self) -> usize {
        self.width
    }

    #[must_use]
    pub const fn height(&self) -> usize {
        self.height
    }

    /// Row-major, `width * height` values.
    #[must_use]
    pub fn data(&self) -> &[f32] {
        &self.data
    }

    /// Heap size, for cache budgets.
    #[must_use]
    pub fn byte_size(&self) -> usize {
        self.data.len() * size_of::<f32>()
    }
}

/// A loaded segmentation model.
pub struct Segmenter {
    runner: Box<dyn TileRunner>,
    spec: SegmentationSpec,
    id: ModelId,
}

impl Segmenter {
    /// Use any backend; `id` identifies its numerical behavior for caches.
    #[must_use]
    pub fn new(runner: Box<dyn TileRunner>, spec: SegmentationSpec, id: ModelId) -> Self {
        Self { runner, spec, id }
    }

    /// Load the model at `path` into ONNX Runtime. `Backend::Gpu` falls back
    /// to the CPU when no GPU session can be created.
    #[cfg(feature = "onnx-runtime")]
    pub fn load(
        path: &std::path::Path,
        spec: SegmentationSpec,
        backend: crate::Backend,
    ) -> Result<Self, NeuralError> {
        use crate::{Backend, ModelFile, OrtRunner};
        let model = ModelFile::read(path)?;
        let runner = match backend {
            Backend::Gpu => OrtRunner::preferring_gpu_with_output(&model, spec.output_index)?,
            Backend::Cpu => OrtRunner::new_with_output(&model, Backend::Cpu, spec.output_index)?,
        };
        tracing::info!(
            path = %path.display(),
            backend = %runner.backend(),
            id = %model.id(),
            "segmentation model loaded"
        );
        Ok(Self::new(Box::new(runner), spec, model.id()))
    }

    #[must_use]
    pub const fn model_id(&self) -> ModelId {
        self.id
    }

    /// Where inference runs, such as "CPU" or "GPU (WebGPU)".
    #[must_use]
    pub fn execution_provider(&self) -> String {
        self.runner.description()
    }

    /// The probability map of `photo`, at the size of `photo`. `cancelled` is
    /// polled before the network pass, which itself cannot be interrupted.
    pub fn segment(
        &self,
        photo: &DisplayRgbImage<u8>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<MaskMap, NeuralError> {
        let (width, height) = (photo.width(), photo.height());
        if width == 0 || height == 0 {
            return Err(NeuralError::invalid_input("the photo is empty"));
        }
        let input = self.input_tensor(photo)?;
        if cancelled() {
            return Err(NeuralError::Cancelled);
        }
        // Nothing is polled after the pass: it is the expensive part, and the
        // caller decides what to do with a mask that finished just too late.
        let output = self.runner.run_tile(&input)?;
        let size = self.spec.input_size;
        if output.shape() != [1, 1, size, size] {
            return Err(NeuralError::UnexpectedOutputShape {
                expected: [1, size, size],
                actual: output.shape()[1..].to_vec(),
            });
        }
        let mut probability = output.data().to_vec();
        for value in &mut probability {
            if !value.is_finite() {
                return Err(NeuralError::Runtime {
                    reason: "the model produced a non-finite value".to_owned(),
                });
            }
            *value = match self.spec.output {
                MaskOutput::Logits => 1.0 / (1.0 + (-*value).exp()),
                MaskOutput::Probability => value.clamp(0.0, 1.0),
            };
        }
        let mut data = resize_plane(&probability, (size, size), (width, height));
        // Interpolation of values in [0, 1] stays inside, up to rounding.
        for value in &mut data {
            *value = value.clamp(0.0, 1.0);
        }
        MaskMap::new(width, height, data)
    }

    /// `[1, 3, S, S]`: the photo squashed to the network size and normalised.
    fn input_tensor(&self, photo: &DisplayRgbImage<u8>) -> Result<TileTensor, NeuralError> {
        let size = self.spec.input_size;
        let (width, height) = (photo.width(), photo.height());
        let plane_len = size
            .checked_mul(size)
            .ok_or_else(|| NeuralError::invalid_input("the network input size overflowed"))?;
        let mut data = Vec::with_capacity(plane_len * 3);
        let mut plane = vec![0.0_f32; width * height];
        for channel in 0..3 {
            for (y, row) in plane.chunks_exact_mut(width).enumerate() {
                let start = y * photo.row_stride();
                let source = &photo.data()[start..start + width * 3];
                for (value, rgb) in row.iter_mut().zip(source.as_chunks::<3>().0) {
                    *value = f32::from(rgb[channel]) / 255.0;
                }
            }
            let (mean, std) = (IMAGENET_MEAN[channel], IMAGENET_STD[channel]);
            data.extend(
                resize_plane(&plane, (width, height), (size, size))
                    .into_iter()
                    .map(|value| (value - mean) / std),
            );
        }
        TileTensor::new(3, size, size, data)
    }
}

impl fmt::Debug for Segmenter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Segmenter")
            .field("id", &self.id)
            .field("spec", &self.spec)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests;
