//! Interactive SAM 2.1 point-prompt segmentation (`mask` `.dtmodel` packages).
//!
//! Splits inference into a one-time [`InteractiveSegmenter::encode`] pass per
//! **Proxy** (longest-side resize to `1024`, zero-pad to `1024×1024`, ImageNet
//! normalization) producing a cacheable [`ImageEmbedding`], followed by cheap
//! [`InteractiveSegmenter::decode`] passes for point prompts and optional
//! previous-mask refinement.

#[cfg(test)]
mod tests;

use std::fmt;
#[cfg(feature = "onnx-runtime")]
use std::path::Path;

use rohditor_image::{DisplayColorSpace, DisplayRgbImage, allocate_zeroed_f32};

use crate::NeuralError;
use crate::model::ModelId;
use crate::runner::{SessionRunner, Tensor};
use crate::segment::MaskMap;
use crate::segment::resize::resize_plane;
#[cfg(feature = "onnx-runtime")]
use crate::{Backend, InteractiveMaskArch, ModelPackage, ModelTask, OrtSession};

/// Square encoder input side length expected by SAM 2.1 (`1024×1024`).
pub const SAM2_INPUT_SIZE: usize = 1024;

/// Square low-resolution refinement mask side length expected by SAM 2.1 (`256×256`).
pub const SAM2_LOW_RES_MASK_SIZE: usize = 256;

const ENCODER_INPUT_IMAGE: &str = "image";
const ENCODER_OUTPUT_HIGH_RES_0: &str = "high_res_feats_0";
const ENCODER_OUTPUT_HIGH_RES_1: &str = "high_res_feats_1";
const ENCODER_OUTPUT_IMAGE_EMBED: &str = "image_embed";

const DECODER_INPUT_IMAGE_EMBED: &str = "image_embed";
const DECODER_INPUT_HIGH_RES_0: &str = "high_res_feats_0";
const DECODER_INPUT_HIGH_RES_1: &str = "high_res_feats_1";
const DECODER_INPUT_POINT_COORDS: &str = "point_coords";
const DECODER_INPUT_POINT_LABELS: &str = "point_labels";
const DECODER_INPUT_MASK_INPUT: &str = "mask_input";
const DECODER_INPUT_HAS_MASK_INPUT: &str = "has_mask_input";

const DECODER_OUTPUT_MASKS: &str = "masks";
const DECODER_OUTPUT_IOU: &str = "iou_predictions";
const DECODER_OUTPUT_LOW_RES_MASKS: &str = "low_res_masks";

const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];

/// Whether a prompt click selects or excludes a region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PromptLabel {
    Foreground,
    Background,
}

impl PromptLabel {
    /// Numeric label expected by the SAM 2.1 decoder (`1.0` or `0.0`).
    #[must_use]
    pub const fn as_sam_label(self) -> f32 {
        match self {
            Self::Foreground => 1.0,
            Self::Background => 0.0,
        }
    }
}

/// Interactive prompt coordinate normalized to `[0.0, 1.0]` over the upright **Proxy**.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PromptPoint {
    pub x: f32,
    pub y: f32,
    pub label: PromptLabel,
}

impl PromptPoint {
    #[must_use]
    pub const fn foreground(x: f32, y: f32) -> Self {
        Self {
            x,
            y,
            label: PromptLabel::Foreground,
        }
    }

    #[must_use]
    pub const fn background(x: f32, y: f32) -> Self {
        Self {
            x,
            y,
            label: PromptLabel::Background,
        }
    }
}

/// Cached encoder feature maps for one upright sRGB **Proxy**.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageEmbedding {
    model_id: ModelId,
    image_width: usize,
    image_height: usize,
    input_size: usize,
    scale: f32,
    scaled_width: usize,
    scaled_height: usize,
    high_res_feats_0: Tensor,
    high_res_feats_1: Tensor,
    image_embed: Tensor,
}

impl ImageEmbedding {
    #[must_use]
    pub const fn model_id(&self) -> ModelId {
        self.model_id
    }

    #[must_use]
    pub const fn image_width(&self) -> usize {
        self.image_width
    }

    #[must_use]
    pub const fn image_height(&self) -> usize {
        self.image_height
    }

    #[must_use]
    pub const fn input_size(&self) -> usize {
        self.input_size
    }

    #[must_use]
    pub const fn scale(&self) -> f32 {
        self.scale
    }

    #[must_use]
    pub const fn scaled_width(&self) -> usize {
        self.scaled_width
    }

    #[must_use]
    pub const fn scaled_height(&self) -> usize {
        self.scaled_height
    }

    #[must_use]
    pub fn high_res_feats_0(&self) -> &Tensor {
        &self.high_res_feats_0
    }

    #[must_use]
    pub fn high_res_feats_1(&self) -> &Tensor {
        &self.high_res_feats_1
    }

    #[must_use]
    pub fn image_embed(&self) -> &Tensor {
        &self.image_embed
    }

    /// Heap bytes occupied by the cached feature tensors, for cache budgets.
    #[must_use]
    pub fn byte_size(&self) -> usize {
        self.high_res_feats_0.byte_size()
            + self.high_res_feats_1.byte_size()
            + self.image_embed.byte_size()
    }
}

/// Low-resolution logits tensor (`[1, 1, size, size]`) fed back into subsequent
/// [`InteractiveSegmenter::decode`] calls for iterative refinement.
#[derive(Debug, Clone, PartialEq)]
pub struct LowResMask {
    size: usize,
    tensor: Tensor,
}

impl LowResMask {
    /// Construct a `[1, 1, size, size]` refinement mask from finite logit values.
    pub fn new(size: usize, data: Vec<f32>) -> Result<Self, NeuralError> {
        if size == 0 {
            return Err(NeuralError::invalid_input(
                "low-resolution mask size must be positive",
            ));
        }
        let tensor = Tensor::new(vec![1, 1, size, size], data)?;
        if tensor.has_non_finite() {
            return Err(NeuralError::invalid_input(
                "low-resolution mask contains non-finite values",
            ));
        }
        Ok(Self { size, tensor })
    }

    #[must_use]
    pub const fn size(&self) -> usize {
        self.size
    }

    #[must_use]
    pub fn data(&self) -> &[f32] {
        self.tensor.data()
    }

    #[must_use]
    pub fn byte_size(&self) -> usize {
        self.tensor.byte_size()
    }
}

/// Output of one [`InteractiveSegmenter::decode`] call.
#[derive(Debug, Clone, PartialEq)]
pub struct InteractiveMask {
    pub mask: MaskMap,
    pub low_res_mask: LowResMask,
    pub iou: f32,
    pub selected_candidate: usize,
}

/// Split encoder/decoder SAM 2.1 interactive segmenter operating on sRGB **Proxy** images.
pub struct InteractiveSegmenter {
    encoder: Box<dyn SessionRunner>,
    decoder: Box<dyn SessionRunner>,
    id: ModelId,
    input_size: usize,
    low_res_size: usize,
}

impl InteractiveSegmenter {
    /// Construct an interactive segmenter backed by any pair of [`SessionRunner`]s,
    /// defaulting to `1024×1024` encoder inputs and `256×256` refinement masks.
    #[must_use]
    pub fn new(
        encoder: Box<dyn SessionRunner>,
        decoder: Box<dyn SessionRunner>,
        id: ModelId,
    ) -> Self {
        Self {
            encoder,
            decoder,
            id,
            input_size: SAM2_INPUT_SIZE,
            low_res_size: SAM2_LOW_RES_MASK_SIZE,
        }
    }

    /// Override the square encoder input and low-resolution refinement sizes.
    pub fn with_sizes(
        mut self,
        input_size: usize,
        low_res_size: usize,
    ) -> Result<Self, NeuralError> {
        if input_size == 0 || low_res_size == 0 {
            return Err(NeuralError::invalid_input(
                "SAM2 input_size and low_res_size must be positive",
            ));
        }
        self.input_size = input_size;
        self.low_res_size = low_res_size;
        Ok(self)
    }

    /// Open a split SAM 2.1 `mask` `.dtmodel` package (`encoder.onnx` + `decoder.onnx`)
    /// and verify its declared named tensors.
    #[cfg(feature = "onnx-runtime")]
    pub fn load_package(dir: &Path, backend: Backend) -> Result<Self, NeuralError> {
        let package = ModelPackage::open(dir)?;
        let manifest = package.manifest();
        let spec = match &manifest.task {
            ModelTask::InteractiveMask(spec) => spec,
            other => {
                return Err(NeuralError::unsupported_model(
                    &manifest.id,
                    format!(
                        "package task '{}' cannot be loaded as an interactive segmenter",
                        other.kind()
                    ),
                ));
            }
        };
        if spec.arch != InteractiveMaskArch::Sam2 {
            return Err(NeuralError::unsupported_model(
                &manifest.id,
                "only SAM 2.1 ('sam2') interactive mask packages are supported",
            ));
        }

        let encoder_path = package.file_path(&spec.encoder_file)?;
        let decoder_path = package.file_path(&spec.decoder_file)?;
        let id = package.model_id(&[&spec.encoder_file, &spec.decoder_file])?;

        let encoder = match backend {
            Backend::Gpu => OrtSession::preferring_gpu_from_file(&encoder_path)?,
            Backend::Cpu => OrtSession::from_file(&encoder_path, Backend::Cpu)?,
        };
        let decoder = match backend {
            Backend::Gpu => OrtSession::preferring_gpu_from_file(&decoder_path)?,
            Backend::Cpu => OrtSession::from_file(&decoder_path, Backend::Cpu)?,
        };

        validate_sam2_sessions(&manifest.id, &encoder, &decoder)?;

        tracing::info!(
            dir = %dir.display(),
            model = %manifest.id,
            encoder_backend = %encoder.backend(),
            decoder_backend = %decoder.backend(),
            id = %id,
            "interactive SAM2 segmenter loaded"
        );
        Ok(Self::new(Box::new(encoder), Box::new(decoder), id))
    }

    #[must_use]
    pub const fn model_id(&self) -> ModelId {
        self.id
    }

    #[must_use]
    pub const fn input_size(&self) -> usize {
        self.input_size
    }

    #[must_use]
    pub const fn low_res_size(&self) -> usize {
        self.low_res_size
    }

    /// Description of the underlying execution providers, for logs and status reports.
    #[must_use]
    pub fn execution_provider(&self) -> String {
        let enc = self.encoder.description();
        let dec = self.decoder.description();
        if enc == dec {
            enc
        } else {
            format!("encoder: {enc}, decoder: {dec}")
        }
    }

    /// Run the heavy image encoder once for `photo` and return cached embeddings.
    /// `cancelled` is polled before preprocessing and before calling the encoder.
    pub fn encode(
        &self,
        photo: &DisplayRgbImage<u8>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ImageEmbedding, NeuralError> {
        let (width, height) = (photo.width(), photo.height());
        if width == 0 || height == 0 {
            return Err(NeuralError::invalid_input("the proxy photo is empty"));
        }
        if photo.color_space() != DisplayColorSpace::SRGB {
            return Err(NeuralError::invalid_input(
                "SAM2 encoding requires sRGB Display RGB proxy inputs",
            ));
        }
        if cancelled() {
            return Err(NeuralError::Cancelled);
        }

        let (input_tensor, scale, scaled_width, scaled_height) =
            preprocess_sam2_image(photo, self.input_size)?;
        if cancelled() {
            return Err(NeuralError::Cancelled);
        }

        let outputs = self.encoder.run(&[(ENCODER_INPUT_IMAGE, &input_tensor)])?;
        let high_res_feats_0 = take_required_tensor(&outputs, ENCODER_OUTPUT_HIGH_RES_0)?;
        let high_res_feats_1 = take_required_tensor(&outputs, ENCODER_OUTPUT_HIGH_RES_1)?;
        let image_embed = take_required_tensor(&outputs, ENCODER_OUTPUT_IMAGE_EMBED)?;

        Ok(ImageEmbedding {
            model_id: self.id,
            image_width: width,
            image_height: height,
            input_size: self.input_size,
            scale,
            scaled_width,
            scaled_height,
            high_res_feats_0,
            high_res_feats_1,
            image_embed,
        })
    }

    /// Decode point prompts against a cached [`ImageEmbedding`], selecting the
    /// highest-IoU candidate mask, unpadding, resizing to **Proxy** dimensions,
    /// and applying sigmoid.
    pub fn decode(
        &self,
        embedding: &ImageEmbedding,
        points: &[PromptPoint],
        previous_mask: Option<&LowResMask>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<InteractiveMask, NeuralError> {
        if embedding.model_id != self.id || embedding.input_size != self.input_size {
            return Err(NeuralError::invalid_input(
                "image embedding does not match this segmenter",
            ));
        }
        if points.is_empty() {
            return Err(NeuralError::invalid_input(
                "interactive segmentation requires at least one prompt point",
            ));
        }
        for point in points {
            if !point.x.is_finite()
                || !point.y.is_finite()
                || !(0.0..=1.0).contains(&point.x)
                || !(0.0..=1.0).contains(&point.y)
            {
                return Err(NeuralError::invalid_input(format!(
                    "prompt point ({}, {}) must be finite and within [0.0, 1.0]",
                    point.x, point.y
                )));
            }
        }
        if let Some(prev) = previous_mask
            && prev.size != self.low_res_size
        {
            return Err(NeuralError::invalid_input(format!(
                "previous mask size {} does not match expected {}",
                prev.size, self.low_res_size
            )));
        }
        if cancelled() {
            return Err(NeuralError::Cancelled);
        }

        let total_points = points.len() + 1;
        let mut coord_data = Vec::with_capacity(total_points * 2);
        let mut label_data = Vec::with_capacity(total_points);
        let mapped_w = embedding.image_width as f32 * embedding.scale;
        let mapped_h = embedding.image_height as f32 * embedding.scale;
        for point in points {
            coord_data.push(point.x * mapped_w);
            coord_data.push(point.y * mapped_h);
            label_data.push(point.label.as_sam_label());
        }
        // SAM ONNX decoders expect a trailing padding point `(0, 0)` with label `-1`.
        coord_data.push(0.0);
        coord_data.push(0.0);
        label_data.push(-1.0);

        let point_coords = Tensor::new(vec![1, total_points, 2], coord_data)?;
        let point_labels = Tensor::new(vec![1, total_points], label_data)?;
        let empty_mask = if previous_mask.is_none() {
            let elements = self
                .low_res_size
                .checked_mul(self.low_res_size)
                .ok_or_else(|| NeuralError::invalid_input("low-resolution mask size overflowed"))?;
            Some(Tensor::new(
                vec![1, 1, self.low_res_size, self.low_res_size],
                allocate_zeroed_f32(elements)?,
            )?)
        } else {
            None
        };
        let mask_input = previous_mask
            .map(|prev| &prev.tensor)
            .or(empty_mask.as_ref())
            .ok_or_else(|| NeuralError::invalid_input("missing mask input buffer"))?;
        let has_mask_input = Tensor::new(
            vec![1],
            vec![if previous_mask.is_some() { 1.0 } else { 0.0 }],
        )?;

        let inputs = [
            (DECODER_INPUT_IMAGE_EMBED, &embedding.image_embed),
            (DECODER_INPUT_HIGH_RES_0, &embedding.high_res_feats_0),
            (DECODER_INPUT_HIGH_RES_1, &embedding.high_res_feats_1),
            (DECODER_INPUT_POINT_COORDS, &point_coords),
            (DECODER_INPUT_POINT_LABELS, &point_labels),
            (DECODER_INPUT_MASK_INPUT, mask_input),
            (DECODER_INPUT_HAS_MASK_INPUT, &has_mask_input),
        ];
        let outputs = self.decoder.run(&inputs)?;

        let masks = find_required_tensor(&outputs, DECODER_OUTPUT_MASKS)?;
        let ious = find_required_tensor(&outputs, DECODER_OUTPUT_IOU)?;
        let low_res_masks = find_optional_tensor(&outputs, DECODER_OUTPUT_LOW_RES_MASKS)?;

        let [batch, candidates, mask_h, mask_w] = masks.shape() else {
            return Err(NeuralError::Runtime {
                reason: format!(
                    "decoder output '{DECODER_OUTPUT_MASKS}' has shape {:?}, expected [1, M, H, W]",
                    masks.shape()
                ),
            });
        };
        if *batch != 1 || *candidates == 0 || *mask_h == 0 || *mask_w == 0 {
            return Err(NeuralError::Runtime {
                reason: format!(
                    "decoder output '{DECODER_OUTPUT_MASKS}' has invalid shape {:?}",
                    masks.shape()
                ),
            });
        }
        if ious.shape() != [1, *candidates] {
            return Err(NeuralError::Runtime {
                reason: format!(
                    "decoder output '{DECODER_OUTPUT_IOU}' has shape {:?}, expected [1, {candidates}]",
                    ious.shape()
                ),
            });
        }

        let (selected_candidate, &iou) = ious
            .data()
            .iter()
            .enumerate()
            .max_by(|(_, left), (_, right)| left.total_cmp(right))
            .ok_or_else(|| NeuralError::Runtime {
                reason: "decoder returned no candidate IoU scores".to_owned(),
            })?;

        let plane_len = mask_h
            .checked_mul(*mask_w)
            .ok_or_else(|| NeuralError::invalid_input("decoder mask plane size overflowed"))?;
        let mask_start = selected_candidate * plane_len;
        let selected_logits = &masks.data()[mask_start..mask_start + plane_len];

        let low_res_mask = extract_low_res_mask(
            low_res_masks,
            selected_logits,
            (*mask_w, *mask_h),
            *candidates,
            selected_candidate,
            self.low_res_size,
        )?;
        let probabilities = unpad_and_resize_logits(
            selected_logits,
            (*mask_w, *mask_h),
            embedding.scale,
            embedding.input_size,
            (embedding.image_width, embedding.image_height),
        );
        let mask = MaskMap::new(embedding.image_width, embedding.image_height, probabilities)?;

        Ok(InteractiveMask {
            mask,
            low_res_mask,
            iou,
            selected_candidate,
        })
    }
}

impl fmt::Debug for InteractiveSegmenter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InteractiveSegmenter")
            .field("id", &self.id)
            .field("input_size", &self.input_size)
            .field("low_res_size", &self.low_res_size)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "onnx-runtime")]
fn validate_sam2_sessions(
    model_id: &str,
    encoder: &OrtSession,
    decoder: &OrtSession,
) -> Result<(), NeuralError> {
    let require = |names: &[String], expected: &str, role: &str| -> Result<(), NeuralError> {
        if names.iter().any(|name| name == expected) {
            Ok(())
        } else {
            Err(NeuralError::unsupported_model(
                model_id,
                format!("SAM2 {role} is missing tensor '{expected}' (found {names:?})"),
            ))
        }
    };

    require(encoder.input_names(), ENCODER_INPUT_IMAGE, "encoder input")?;
    for output in [
        ENCODER_OUTPUT_HIGH_RES_0,
        ENCODER_OUTPUT_HIGH_RES_1,
        ENCODER_OUTPUT_IMAGE_EMBED,
    ] {
        require(encoder.output_names(), output, "encoder output")?;
    }

    for input in [
        DECODER_INPUT_IMAGE_EMBED,
        DECODER_INPUT_HIGH_RES_0,
        DECODER_INPUT_HIGH_RES_1,
        DECODER_INPUT_POINT_COORDS,
        DECODER_INPUT_POINT_LABELS,
        DECODER_INPUT_MASK_INPUT,
        DECODER_INPUT_HAS_MASK_INPUT,
    ] {
        require(decoder.input_names(), input, "decoder input")?;
    }
    for output in [DECODER_OUTPUT_MASKS, DECODER_OUTPUT_IOU] {
        require(decoder.output_names(), output, "decoder output")?;
    }
    Ok(())
}

fn preprocess_sam2_image(
    photo: &DisplayRgbImage<u8>,
    input_size: usize,
) -> Result<(Tensor, f32, usize, usize), NeuralError> {
    let (width, height, row_stride) = (photo.width(), photo.height(), photo.row_stride());
    let scale = input_size as f32 / width.max(height) as f32;
    let scaled_w = ((width as f32 * scale).round() as usize).clamp(1, input_size);
    let scaled_h = ((height as f32 * scale).round() as usize).clamp(1, input_size);

    let plane = input_size
        .checked_mul(input_size)
        .ok_or_else(|| NeuralError::invalid_input("encoder input dimensions overflowed"))?;
    let total = plane
        .checked_mul(3)
        .ok_or_else(|| NeuralError::invalid_input("encoder input sample count overflowed"))?;
    let mut data = allocate_zeroed_f32(total)?;
    let (r_plane, rest) = data.split_at_mut(plane);
    let (g_plane, b_plane) = rest.split_at_mut(plane);

    let src = photo.data();
    let max_src_x = (width - 1) as f32;
    let max_src_y = (height - 1) as f32;
    let inv_scale = 1.0 / scale;

    for y in 0..scaled_h {
        let src_y = ((y as f32 + 0.5) * inv_scale - 0.5).clamp(0.0, max_src_y);
        let y0 = src_y.floor() as usize;
        let y1 = (y0 + 1).min(height - 1);
        let fy = src_y - y0 as f32;
        let row0 = &src[y0 * row_stride..];
        let row1 = &src[y1 * row_stride..];
        let dst_off = y * input_size;

        for x in 0..scaled_w {
            let src_x = ((x as f32 + 0.5) * inv_scale - 0.5).clamp(0.0, max_src_x);
            let x0 = src_x.floor() as usize;
            let x1 = (x0 + 1).min(width - 1);
            let fx = src_x - x0 as f32;
            let p00 = x0 * 3;
            let p01 = x1 * 3;

            let interp = |c: usize| -> f32 {
                let v00 = f32::from(row0[p00 + c]);
                let v01 = f32::from(row0[p01 + c]);
                let v10 = f32::from(row1[p00 + c]);
                let v11 = f32::from(row1[p01 + c]);
                let top = v00 + (v01 - v00) * fx;
                let bottom = v10 + (v11 - v10) * fx;
                let normalized_u8 = (top + (bottom - top) * fy) / 255.0;
                (normalized_u8 - IMAGENET_MEAN[c]) / IMAGENET_STD[c]
            };

            let dst_idx = dst_off + x;
            r_plane[dst_idx] = interp(0);
            g_plane[dst_idx] = interp(1);
            b_plane[dst_idx] = interp(2);
        }
    }

    let tensor = Tensor::new(vec![1, 3, input_size, input_size], data)?;
    Ok((tensor, scale, scaled_w, scaled_h))
}

fn extract_low_res_mask(
    low_res_masks: Option<&Tensor>,
    selected_logits: &[f32],
    (mask_w, mask_h): (usize, usize),
    candidates: usize,
    selected_candidate: usize,
    low_res_size: usize,
) -> Result<LowResMask, NeuralError> {
    if let Some(tensor) = low_res_masks {
        let expected = [1, candidates, low_res_size, low_res_size];
        if tensor.shape() != expected {
            return Err(NeuralError::Runtime {
                reason: format!(
                    "decoder output '{DECODER_OUTPUT_LOW_RES_MASKS}' has shape {:?}, expected {expected:?}",
                    tensor.shape()
                ),
            });
        }
        let plane = low_res_size * low_res_size;
        let start = selected_candidate * plane;
        return LowResMask::new(low_res_size, tensor.data()[start..start + plane].to_vec());
    }
    if mask_w == low_res_size && mask_h == low_res_size {
        return LowResMask::new(low_res_size, selected_logits.to_vec());
    }
    LowResMask::new(
        low_res_size,
        resize_plane(
            selected_logits,
            (mask_w, mask_h),
            (low_res_size, low_res_size),
        ),
    )
}

fn unpad_and_resize_logits(
    logits: &[f32],
    (mask_w, mask_h): (usize, usize),
    scale: f32,
    input_size: usize,
    (dst_w, dst_h): (usize, usize),
) -> Vec<f32> {
    let mask_scale_x = scale * (mask_w as f32 / input_size as f32);
    let mask_scale_y = scale * (mask_h as f32 / input_size as f32);
    let valid_w = ((dst_w as f32 * mask_scale_x).round() as usize).clamp(1, mask_w);
    let valid_h = ((dst_h as f32 * mask_scale_y).round() as usize).clamp(1, mask_h);
    let max_x = (valid_w - 1) as f32;
    let max_y = (valid_h - 1) as f32;

    let col_taps: Vec<(usize, usize, f32)> = (0..dst_w)
        .map(|x| {
            let sx = ((x as f32 + 0.5) * mask_scale_x - 0.5).clamp(0.0, max_x);
            let x0 = sx.floor() as usize;
            (x0, (x0 + 1).min(valid_w - 1), sx - x0 as f32)
        })
        .collect();

    let mut out = Vec::with_capacity(dst_w * dst_h);
    for y in 0..dst_h {
        let sy = ((y as f32 + 0.5) * mask_scale_y - 0.5).clamp(0.0, max_y);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(valid_h - 1);
        let fy = sy - y0 as f32;
        let row0 = &logits[y0 * mask_w..(y0 + 1) * mask_w];
        let row1 = &logits[y1 * mask_w..(y1 + 1) * mask_w];

        for &(x0, x1, fx) in &col_taps {
            let top = row0[x0] + (row0[x1] - row0[x0]) * fx;
            let bottom = row1[x0] + (row1[x1] - row1[x0]) * fx;
            let logit = top + (bottom - top) * fy;
            let prob = 1.0 / (1.0 + (-logit).exp());
            out.push(prob.clamp(0.0, 1.0));
        }
    }
    out
}

fn take_required_tensor(outputs: &[(String, Tensor)], name: &str) -> Result<Tensor, NeuralError> {
    let tensor = find_required_tensor(outputs, name)?;
    Ok(tensor.clone())
}

fn find_required_tensor<'a>(
    outputs: &'a [(String, Tensor)],
    name: &str,
) -> Result<&'a Tensor, NeuralError> {
    find_optional_tensor(outputs, name)?.ok_or_else(|| NeuralError::Runtime {
        reason: format!("model did not return required output tensor '{name}'"),
    })
}

fn find_optional_tensor<'a>(
    outputs: &'a [(String, Tensor)],
    name: &str,
) -> Result<Option<&'a Tensor>, NeuralError> {
    let Some((_, tensor)) = outputs.iter().find(|(out_name, _)| out_name == name) else {
        return Ok(None);
    };
    if tensor.has_non_finite() {
        return Err(NeuralError::Runtime {
            reason: format!("output tensor '{name}' contains a non-finite value"),
        });
    }
    Ok(Some(tensor))
}
