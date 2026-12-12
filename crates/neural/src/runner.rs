//! The inference boundary: one tensor in, one tensor out.
//!
//! Tiling, packing and stitching never see the backend. ONNX Runtime on the CPU
//! is the first implementation (`ort_runner.rs`); a second one (tract, WGSL)
//! only has to implement [`TileRunner`]. Demosaicing runs it once per tile;
//! segmentation runs it once per photo.

use crate::NeuralError;

/// A dense float32 `[1, channels, height, width]` tensor (NCHW, batch 1).
#[derive(Debug, Clone, PartialEq)]
pub struct TileTensor {
    channels: usize,
    height: usize,
    width: usize,
    data: Vec<f32>,
}

impl TileTensor {
    pub fn new(
        channels: usize,
        height: usize,
        width: usize,
        data: Vec<f32>,
    ) -> Result<Self, NeuralError> {
        let expected = channels
            .checked_mul(height)
            .and_then(|n| n.checked_mul(width))
            .ok_or_else(|| NeuralError::invalid_input("tile tensor size overflowed"))?;
        if data.len() != expected {
            return Err(NeuralError::invalid_input(format!(
                "tile tensor [{channels}, {height}, {width}] needs {expected} values, got {}",
                data.len()
            )));
        }
        Ok(Self {
            channels,
            height,
            width,
            data,
        })
    }

    #[must_use]
    pub const fn channels(&self) -> usize {
        self.channels
    }

    #[must_use]
    pub const fn height(&self) -> usize {
        self.height
    }

    #[must_use]
    pub const fn width(&self) -> usize {
        self.width
    }

    /// `[1, channels, height, width]`, as ONNX shapes are written.
    #[must_use]
    pub const fn shape(&self) -> [usize; 4] {
        [1, self.channels, self.height, self.width]
    }

    #[must_use]
    pub fn data(&self) -> &[f32] {
        &self.data
    }

    pub fn data_mut(&mut self) -> &mut [f32] {
        &mut self.data
    }

    /// The plane of one channel, `height * width` values.
    #[must_use]
    pub fn plane(&self, channel: usize) -> &[f32] {
        let size = self.height * self.width;
        &self.data[channel * size..(channel + 1) * size]
    }

    /// Consume the tensor and reclaim its backing storage.
    #[must_use]
    pub fn into_data(self) -> Vec<f32> {
        self.data
    }
}

/// Runs the network on one packed tile.
///
/// For demosaicing the input is the contract's `[1, 4, h/2, w/2]` balanced
/// mosaic and the output `[1, 3, h, w]` balanced linear RGB. For segmentation
/// see [`crate::Segmenter`].
pub trait TileRunner: Send + Sync {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError>;

    /// Where inference runs, for status displays and logs.
    fn description(&self) -> String {
        "custom backend".to_owned()
    }
}

/// A dense arbitrary-rank float32 tensor (e.g. `[1, N, 2]`, `[1, N]`, `[1]`, `[1, C, H, W]`).
#[derive(Debug, Clone, PartialEq)]
pub struct Tensor {
    shape: Vec<usize>,
    data: Vec<f32>,
}

impl Tensor {
    /// Construct a row-major float32 tensor with validated `shape` and element count.
    pub fn new(shape: Vec<usize>, data: Vec<f32>) -> Result<Self, NeuralError> {
        let expected = shape
            .iter()
            .try_fold(1_usize, |acc, &dim| acc.checked_mul(dim))
            .ok_or_else(|| NeuralError::invalid_input("tensor size overflowed"))?;
        if data.len() != expected {
            return Err(NeuralError::invalid_input(format!(
                "tensor shape {shape:?} needs {expected} values, got {}",
                data.len()
            )));
        }
        Ok(Self { shape, data })
    }

    #[must_use]
    pub fn shape(&self) -> &[usize] {
        &self.shape
    }

    #[must_use]
    pub fn data(&self) -> &[f32] {
        &self.data
    }

    /// Consume the tensor and reclaim its backing storage.
    #[must_use]
    pub fn into_data(self) -> Vec<f32> {
        self.data
    }

    /// Heap storage occupied by the float elements, for cache budgets.
    #[must_use]
    pub fn byte_size(&self) -> usize {
        self.data.len() * size_of::<f32>()
    }

    /// Whether any sample in the tensor is `NaN` or infinite.
    #[must_use]
    pub fn has_non_finite(&self) -> bool {
        self.data.iter().any(|value| !value.is_finite())
    }
}

/// Runs a neural model with named multi-tensor inputs and outputs.
///
/// Used by multi-input/multi-output architectures such as SAM 2.1 split
/// encoder/decoder graphs ([`crate::InteractiveSegmenter`]).
pub trait SessionRunner: Send + Sync {
    fn run(&self, inputs: &[(&str, &Tensor)]) -> Result<Vec<(String, Tensor)>, NeuralError>;

    /// Where inference runs, for status displays and logs.
    fn description(&self) -> String {
        "custom backend".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tensor_validates_arbitrary_rank_shapes_and_reports_properties() {
        let scalar_vec = Tensor::new(vec![1], vec![1.0]).expect("1D tensor");
        assert_eq!(scalar_vec.shape(), &[1]);
        assert_eq!(scalar_vec.byte_size(), 4);
        assert!(!scalar_vec.has_non_finite());

        let points = Tensor::new(vec![1, 3, 2], vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]).expect("3D");
        assert_eq!(points.shape(), &[1, 3, 2]);
        assert_eq!(points.data().len(), 6);
        assert_eq!(points.byte_size(), 24);

        let feats = Tensor::new(vec![1, 2, 2, 2], vec![0.5; 8]).expect("4D");
        assert_eq!(feats.into_data(), vec![0.5; 8]);

        let mismatch = Tensor::new(vec![1, 2, 2], vec![1.0, 2.0]).expect_err("wrong length");
        assert!(matches!(mismatch, NeuralError::InvalidInput { .. }));

        let overflow = Tensor::new(vec![usize::MAX, 2], Vec::new()).expect_err("overflow");
        assert!(matches!(overflow, NeuralError::InvalidInput { .. }));

        let nan_tensor = Tensor::new(vec![1, 2], vec![1.0, f32::NAN]).expect("2D NaN");
        assert!(nan_tensor.has_non_finite());
        let inf_tensor = Tensor::new(vec![1, 2], vec![1.0, f32::INFINITY]).expect("2D Inf");
        assert!(inf_tensor.has_non_finite());
    }
}
