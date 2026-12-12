//! AI upscaling (`upscale` `.dtmodel` packages such as RealPLKSR and BSRGAN).
//!
//! Operates on sRGB `[0, 1]` **Display RGB** images in fixed mirror-padded `T×T`
//! planar NCHW tiles (`model_x2.onnx` or `model_x4.onnx`) with overlap-trimmed
//! stitching, cancellation between tiles, and non-finite sample validation.

#[cfg(test)]
mod tests;

use std::fmt;
#[cfg(feature = "onnx-runtime")]
use std::path::Path;

use rohditor_image::{DisplayColorSpace, DisplayRgbImage, allocate_zeroed_f32};
use serde::{Deserialize, Serialize};

use crate::NeuralError;
use crate::model::ModelId;
use crate::runner::{TileRunner, TileTensor};
#[cfg(feature = "onnx-runtime")]
use crate::{Backend, ModelPackage, ModelTask, OrtRunner};

/// Overlap in input pixels around each tile's core region (`step = tile - 2 * overlap`).
pub const DEFAULT_UPSCALE_OVERLAP: usize = 16;

/// Spatial upscaling factor supported by AI upscale packages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpscaleFactor {
    X2,
    X4,
}

impl UpscaleFactor {
    /// Integer scaling multiplier (`2` or `4`).
    #[must_use]
    pub const fn scale(self) -> usize {
        match self {
            Self::X2 => 2,
            Self::X4 => 4,
        }
    }

    /// Integer scaling multiplier as declared in `.dtmodel` manifests (`2` or `4`).
    #[must_use]
    pub const fn scale_u8(self) -> u8 {
        match self {
            Self::X2 => 2,
            Self::X4 => 4,
        }
    }

    /// Short human- and CLI-readable label (`"2x"` or `"4x"`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::X2 => "2x",
            Self::X4 => "4x",
        }
    }

    /// Convert a numeric manifest scale (`2` or `4`) into an [`UpscaleFactor`].
    #[must_use]
    pub const fn from_scale(scale: u8) -> Option<Self> {
        match scale {
            2 => Some(Self::X2),
            4 => Some(Self::X4),
            _ => None,
        }
    }
}

impl fmt::Display for UpscaleFactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Loaded `.dtmodel` upscaler ready to scale sRGB Display RGB images by 2× or 4×.
pub struct Upscaler {
    runner: Box<dyn TileRunner>,
    id: ModelId,
    factor: UpscaleFactor,
    tile_size: usize,
    overlap: usize,
}

impl Upscaler {
    /// Construct an upscaler backed by any [`TileRunner`], using [`DEFAULT_UPSCALE_OVERLAP`].
    pub fn new(
        runner: Box<dyn TileRunner>,
        id: ModelId,
        factor: UpscaleFactor,
        tile_size: usize,
    ) -> Result<Self, NeuralError> {
        validate_tiling(tile_size, DEFAULT_UPSCALE_OVERLAP, factor)?;
        Ok(Self {
            runner,
            id,
            factor,
            tile_size,
            overlap: DEFAULT_UPSCALE_OVERLAP,
        })
    }

    /// Override the input-space overlap used when running fixed `T×T` tiles.
    pub fn with_overlap(mut self, overlap: usize) -> Result<Self, NeuralError> {
        validate_tiling(self.tile_size, overlap, self.factor)?;
        self.overlap = overlap;
        Ok(self)
    }

    /// Load a `.dtmodel` `upscale` package directory for `factor` (`model_x2.onnx` or
    /// `model_x4.onnx`).
    #[cfg(feature = "onnx-runtime")]
    pub fn load_package(
        dir: &Path,
        factor: UpscaleFactor,
        backend: Backend,
    ) -> Result<Self, NeuralError> {
        let package = ModelPackage::open(dir)?;
        let manifest = package.manifest();
        let spec = match &manifest.task {
            ModelTask::Upscale(spec) => spec,
            other => {
                return Err(NeuralError::unsupported_model(
                    &manifest.id,
                    format!(
                        "package task '{}' cannot be loaded as an upscaler",
                        other.kind()
                    ),
                ));
            }
        };
        let variant = spec.variant(factor).ok_or_else(|| {
            NeuralError::unsupported_model(
                &manifest.id,
                format!("package does not provide a {} variant", factor.label()),
            )
        })?;
        let onnx_path = package.file_path(&variant.file)?;
        let id = package.model_id(&[&variant.file])?;
        let runner = match backend {
            Backend::Gpu => OrtRunner::preferring_gpu_from_file(&onnx_path)?,
            Backend::Cpu => OrtRunner::from_file(&onnx_path, Backend::Cpu)?,
        };
        tracing::info!(
            dir = %dir.display(),
            model = %manifest.id,
            factor = %factor,
            tile_size = variant.tile_size,
            backend = %runner.backend(),
            id = %id,
            "upscale model package loaded"
        );
        Self::new(Box::new(runner), id, factor, variant.tile_size)
    }

    #[must_use]
    pub const fn model_id(&self) -> ModelId {
        self.id
    }

    #[must_use]
    pub const fn factor(&self) -> UpscaleFactor {
        self.factor
    }

    #[must_use]
    pub const fn tile_size(&self) -> usize {
        self.tile_size
    }

    #[must_use]
    pub const fn overlap(&self) -> usize {
        self.overlap
    }

    /// Description of the underlying inference backend, for logs and reports.
    #[must_use]
    pub fn backend_description(&self) -> String {
        self.runner.description()
    }

    /// Upscale an sRGB `[0, 1]` **Display RGB** image by [`Self::factor`].
    /// `cancelled` is polled between tiles.
    pub fn upscale(
        &self,
        image: &DisplayRgbImage<f32>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<DisplayRgbImage<f32>, NeuralError> {
        if image.color_space() != DisplayColorSpace::SRGB {
            return Err(NeuralError::invalid_input(
                "AI upscaling requires sRGB Display RGB inputs",
            ));
        }
        let (width, height, row_stride) = (image.width(), image.height(), image.row_stride());
        if width == 0 || height == 0 {
            return Err(NeuralError::invalid_input(
                "AI upscaling requires non-empty image dimensions",
            ));
        }
        validate_tiling(self.tile_size, self.overlap, self.factor)?;

        let visible_stride = width
            .checked_mul(3)
            .ok_or_else(|| NeuralError::invalid_input("RGB row stride overflowed"))?;
        let samples = image.data();
        for y in 0..height {
            let row = &samples[y * row_stride..y * row_stride + visible_stride];
            if let Some(pos) = row.iter().position(|value| !value.is_finite()) {
                return Err(NeuralError::invalid_input(format!(
                    "non-finite input pixel at ({}, {y})",
                    pos / 3
                )));
            }
        }

        let scale = self.factor.scale();
        let out_width = width
            .checked_mul(scale)
            .ok_or_else(|| NeuralError::invalid_input("upscaled width overflowed"))?;
        let out_height = height
            .checked_mul(scale)
            .ok_or_else(|| NeuralError::invalid_input("upscaled height overflowed"))?;
        let out_stride = out_width
            .checked_mul(3)
            .ok_or_else(|| NeuralError::invalid_input("upscaled RGB stride overflowed"))?;
        let out_elements = out_stride
            .checked_mul(out_height)
            .ok_or_else(|| NeuralError::invalid_input("upscaled sample count overflowed"))?;
        let out_tile = self
            .tile_size
            .checked_mul(scale)
            .ok_or_else(|| NeuralError::invalid_input("upscale tile dimensions overflowed"))?;
        let in_elements = self
            .tile_size
            .checked_mul(self.tile_size)
            .and_then(|n| n.checked_mul(3))
            .ok_or_else(|| NeuralError::invalid_input("upscale input tile overflowed"))?;

        let mut output = allocate_zeroed_f32(out_elements)?;
        let step = self.tile_size - 2 * self.overlap;
        let cols = width.div_ceil(step);
        let rows = height.div_ceil(step);

        let span = tracing::info_span!(
            "neural.upscale",
            width,
            height,
            out_width,
            out_height,
            factor = %self.factor,
            tile_size = self.tile_size,
            overlap = self.overlap,
            tiles = cols * rows
        );
        let _guard = span.enter();

        let mut src_x = vec![0_usize; self.tile_size];
        let mut src_y = vec![0_usize; self.tile_size];
        let mut in_buf = allocate_zeroed_f32(in_elements)?;

        for ty in 0..rows {
            let core_y = ty * step;
            let core_h = (height - core_y).min(step);
            let origin_y = core_y as isize - self.overlap as isize;
            for (iy, dst) in src_y.iter_mut().enumerate() {
                *dst = mirror_index(origin_y + iy as isize, height);
            }

            for tx in 0..cols {
                if cancelled() {
                    return Err(NeuralError::Cancelled);
                }
                let core_x = tx * step;
                let core_w = (width - core_x).min(step);
                let origin_x = core_x as isize - self.overlap as isize;
                for (ix, dst) in src_x.iter_mut().enumerate() {
                    *dst = mirror_index(origin_x + ix as isize, width);
                }

                pack_tile(image, self.tile_size, &src_x, &src_y, &mut in_buf);
                let input_tensor = TileTensor::new(
                    3,
                    self.tile_size,
                    self.tile_size,
                    std::mem::take(&mut in_buf),
                )?;
                let rgb = self.runner.run_tile(&input_tensor)?;
                in_buf = input_tensor.into_data();

                validate_tile_output(&rgb, out_tile)?;
                copy_core(
                    &rgb,
                    scale,
                    self.overlap,
                    core_x,
                    core_y,
                    core_w,
                    core_h,
                    out_tile,
                    out_stride,
                    &mut output,
                );
            }
        }

        if cancelled() {
            return Err(NeuralError::Cancelled);
        }

        Ok(DisplayRgbImage::new(
            out_width,
            out_height,
            out_stride,
            DisplayColorSpace::SRGB,
            output,
        )?)
    }
}

impl fmt::Debug for Upscaler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Upscaler")
            .field("id", &self.id)
            .field("factor", &self.factor)
            .field("tile_size", &self.tile_size)
            .field("overlap", &self.overlap)
            .finish_non_exhaustive()
    }
}

pub(crate) fn validate_tiling(
    tile_size: usize,
    overlap: usize,
    factor: UpscaleFactor,
) -> Result<(), NeuralError> {
    let double_overlap = overlap
        .checked_mul(2)
        .ok_or_else(|| NeuralError::invalid_input("upscale overlap overflowed"))?;
    if tile_size == 0 || tile_size <= double_overlap || !tile_size.is_multiple_of(4) {
        return Err(NeuralError::invalid_input(format!(
            "upscale tile size {tile_size} must be > {double_overlap} and a multiple of 4"
        )));
    }
    if tile_size.checked_mul(factor.scale()).is_none() {
        return Err(NeuralError::invalid_input(
            "upscale tile dimensions overflowed",
        ));
    }
    Ok(())
}

fn mirror_index(i: isize, n: usize) -> usize {
    if n <= 1 {
        0
    } else {
        crate::layout::mirror(i, n)
    }
}

fn pack_tile(
    image: &DisplayRgbImage<f32>,
    tile_size: usize,
    src_x: &[usize],
    src_y: &[usize],
    data: &mut [f32],
) {
    let stride = image.row_stride();
    let samples = image.data();
    let plane = tile_size * tile_size;
    let (r_plane, rest) = data.split_at_mut(plane);
    let (g_plane, b_plane) = rest.split_at_mut(plane);

    for (ty, &sy) in src_y.iter().enumerate() {
        let src_row = &samples[sy * stride..];
        let row_off = ty * tile_size;
        for (tx, &sx) in src_x.iter().enumerate() {
            let px = &src_row[sx * 3..sx * 3 + 3];
            let idx = row_off + tx;
            r_plane[idx] = px[0].clamp(0.0, 1.0);
            g_plane[idx] = px[1].clamp(0.0, 1.0);
            b_plane[idx] = px[2].clamp(0.0, 1.0);
        }
    }
}

fn validate_tile_output(rgb: &TileTensor, out_tile: usize) -> Result<(), NeuralError> {
    let expected = [3, out_tile, out_tile];
    if [rgb.channels(), rgb.height(), rgb.width()] != expected {
        return Err(NeuralError::UnexpectedOutputShape {
            expected,
            actual: rgb.shape().to_vec(),
        });
    }
    if rgb.data().iter().any(|value| !value.is_finite()) {
        return Err(NeuralError::Runtime {
            reason: "the model produced a non-finite value".to_owned(),
        });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn copy_core(
    rgb: &TileTensor,
    scale: usize,
    overlap: usize,
    core_x: usize,
    core_y: usize,
    core_w: usize,
    core_h: usize,
    out_tile: usize,
    out_stride: usize,
    output: &mut [f32],
) {
    let src_x0 = overlap * scale;
    let src_y0 = overlap * scale;
    let copy_w = core_w * scale;
    let copy_h = core_h * scale;
    let dst_x0 = core_x * scale;
    let dst_y0 = core_y * scale;
    let p0 = rgb.plane(0);
    let p1 = rgb.plane(1);
    let p2 = rgb.plane(2);

    for dy in 0..copy_h {
        let src_off = (src_y0 + dy) * out_tile + src_x0;
        let r_row = &p0[src_off..src_off + copy_w];
        let g_row = &p1[src_off..src_off + copy_w];
        let b_row = &p2[src_off..src_off + copy_w];
        let dst_start = (dst_y0 + dy) * out_stride + dst_x0 * 3;
        let dst_row = &mut output[dst_start..dst_start + copy_w * 3];
        for (dx, dst) in dst_row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            dst[0] = r_row[dx].clamp(0.0, 1.0);
            dst[1] = g_row[dx].clamp(0.0, 1.0);
            dst[2] = b_row[dx].clamp(0.0, 1.0);
        }
    }
}
