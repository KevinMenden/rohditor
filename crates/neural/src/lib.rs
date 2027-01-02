//! Neural joint demosaic + denoise (epic #115).
//!
//! Runs the U-Net from `ml/` on a normalized Bayer mosaic, following the
//! contract in `ml/contract.json`: the mosaic is phase-aligned to RGGB,
//! white balanced to green = 1, packed into `[R, G1, G2, B]` channels, run
//! in 1024 px tiles with a 128 px halo, and the balanced RGB output is stitched
//! and brought back to camera-native linear RGB.
//!
//! This crate knows nothing about RAW decoding, recipes or the UI. It owns
//! model verification, packing, tiling, stitching, the highlight fallback blend
//! and cancellation between tiles; inference sits behind [`TileRunner`].
//! [`Grain`] keeps the noise a reconstruction removed, so any part of it can
//! be put back without running the network again (the denoise strength).
//!
//! It also runs segmentation models ([`Segmenter`]) that turn a proxy render
//! of a photo into a soft mask (AI masks, epic #160).

mod bayer_v1;
mod error;
mod grain;
mod highlights;
mod interactive;
mod layout;
mod lazy;
mod manifest;
mod model;
#[cfg(feature = "onnx-runtime")]
mod ort_runner;
mod pack;
mod runner;
mod segment;
mod upscale;

use std::fmt;

use rohditor_image::{LinearRgbImage, LinearRgbSpace, MosaicImage, allocate_zeroed_f32};

pub use bayer_v1::DEFAULT_BAYER_OVERLAP_PACKED;
pub use error::NeuralError;
pub use grain::Grain;
pub use highlights::{FALLBACK_FULL, FALLBACK_START, blend_highlights, needs_highlight_fallback};
pub use interactive::{
    ImageEmbedding, InteractiveMask, InteractiveSegmenter, LowResMask, PromptLabel, PromptPoint,
    SAM2_INPUT_SIZE, SAM2_LOW_RES_MASK_SIZE,
};
pub use layout::{SIZE_MULTIPLE, Tiling};
pub use lazy::LazyDemosaicer;
pub use manifest::{
    BayerContract, BayerEdgePad, BayerOrientation, BayerVariant, CONFIG_FILE_NAME,
    InteractiveMaskArch, InteractiveMaskSpec, LinearColorSpace, LinearDenoiseContract,
    LinearVariant, MAX_MANIFEST_BYTES, ModelCard, ModelManifest, ModelPackage, ModelTask,
    OutputScale, RawDenoiseSpec, TaskKind, UpscaleSpec, UpscaleVariant, WhiteBalanceNorm,
};
pub use model::{
    CONTRACT_VERSION, ModelFile, ModelId, PACKAGE_CONTRACT_VERSION, WGSL_GRAPH_CONTRACT_VERSION,
    hash_file,
};
#[cfg(feature = "onnx-runtime")]
pub use ort_runner::{Backend, BackendChoice, ModelSource, OrtRunner, OrtSession, check_onnx_file};
pub use pack::Balance;
pub use runner::{SessionRunner, Tensor, TileRunner, TileTensor};
pub use segment::{MaskMap, MaskOutput, SegmentationSpec, Segmenter};
pub use upscale::{DEFAULT_UPSCALE_OVERLAP, UpscaleFactor, Upscaler};

use layout::Canvas;

/// Input/output and tiling contract used by a [`NeuralDemosaicer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeuralDemosaicContract {
    /// Rohditor's native dynamic v1 contract (`ml/contract.json`).
    RohditorV1(Tiling),
    /// Fixed-tile `bayer_v1` contract from a `.dtmodel` `rawdenoise` manifest.
    BayerV1(BayerContract),
}

/// The variant of a package that [`NeuralDemosaicer`] runs.
fn bayer_variant(manifest: &ModelManifest) -> Result<&BayerVariant, NeuralError> {
    match &manifest.task {
        ModelTask::RawDenoise(spec) => spec.bayer.as_ref().ok_or_else(|| {
            NeuralError::unsupported_model(
                &manifest.id,
                "package does not declare a model_bayer variant",
            )
        }),
        _ => Err(NeuralError::unsupported_model(
            &manifest.id,
            format!(
                "package task '{}' cannot be loaded as a Bayer demosaicer",
                manifest.task.kind()
            ),
        )),
    }
}

/// The identity [`NeuralDemosaicer::load_package`] gives the package in `dir`. Reads its files but
/// does not load the model.
pub fn demosaic_package_id(dir: &std::path::Path) -> Result<ModelId, NeuralError> {
    let package = ModelPackage::open(dir)?;
    package.model_id(&[&bayer_variant(package.manifest())?.file])
}

/// A loaded model, ready to reconstruct mosaics.
pub struct NeuralDemosaicer {
    runner: Box<dyn TileRunner>,
    id: ModelId,
    contract: NeuralDemosaicContract,
    bayer_overlap_packed: usize,
}

impl NeuralDemosaicer {
    /// Use any backend under Rohditor's v1 contract; `id` identifies its
    /// numerical behavior for caches.
    #[must_use]
    pub fn new(runner: Box<dyn TileRunner>, id: ModelId) -> Self {
        Self {
            runner,
            id,
            contract: NeuralDemosaicContract::RohditorV1(Tiling::CONTRACT),
            bayer_overlap_packed: DEFAULT_BAYER_OVERLAP_PACKED,
        }
    }

    /// Use any backend under a manifest-declared `bayer_v1` [`BayerContract`].
    #[must_use]
    pub fn with_bayer_contract(
        runner: Box<dyn TileRunner>,
        id: ModelId,
        contract: BayerContract,
    ) -> Self {
        Self {
            runner,
            id,
            contract: NeuralDemosaicContract::BayerV1(contract),
            bayer_overlap_packed: DEFAULT_BAYER_OVERLAP_PACKED,
        }
    }

    /// Load the model at `path` into ONNX Runtime under Rohditor's v1 contract.
    /// `Backend::Gpu` falls back to the CPU when no GPU session can be
    /// created; `Backend::Cpu` never touches the GPU.
    #[cfg(feature = "onnx-runtime")]
    pub fn load(path: &std::path::Path, backend: Backend) -> Result<Self, NeuralError> {
        let model = ModelFile::read(path)?;
        let runner = OrtRunner::open(
            ModelSource::Bytes(model.bytes()),
            backend.fallback_choice(),
            None,
        )?;
        tracing::info!(
            path = %path.display(),
            backend = %runner.backend(),
            id = %model.id(),
            "neural model loaded"
        );
        Ok(Self::new(Box::new(runner), model.id()))
    }

    /// Load a `.dtmodel` `rawdenoise` package directory declaring a `bayer_v1`
    /// `model_bayer` variant.
    #[cfg(feature = "onnx-runtime")]
    pub fn load_package(dir: &std::path::Path, backend: Backend) -> Result<Self, NeuralError> {
        let package = ModelPackage::open(dir)?;
        let manifest = package.manifest();
        let bayer = bayer_variant(manifest)?;
        let onnx_path = package.file_path(&bayer.file)?;
        let id = package.model_id(&[&bayer.file])?;
        let runner = OrtRunner::open(
            ModelSource::File(&onnx_path),
            backend.fallback_choice(),
            None,
        )?;
        tracing::info!(
            dir = %dir.display(),
            model = %manifest.id,
            backend = %runner.backend(),
            id = %id,
            "bayer_v1 model package loaded"
        );
        Ok(Self::with_bayer_contract(
            Box::new(runner),
            id,
            bayer.contract,
        ))
    }

    #[must_use]
    pub fn with_tiling(mut self, tiling: Tiling) -> Self {
        self.contract = NeuralDemosaicContract::RohditorV1(tiling);
        self
    }

    /// Override the packed-space overlap used when running a `bayer_v1` contract.
    pub fn with_bayer_overlap(mut self, overlap_packed: usize) -> Result<Self, NeuralError> {
        match self.contract {
            NeuralDemosaicContract::BayerV1(contract) => {
                bayer_v1::validate_tiling(contract.tile_size, overlap_packed)?;
            }
            NeuralDemosaicContract::RohditorV1(_) => {
                if overlap_packed == 0 {
                    return Err(NeuralError::invalid_input(
                        "bayer_v1 overlap must be at least 1 packed pixel",
                    ));
                }
            }
        }
        self.bayer_overlap_packed = overlap_packed;
        Ok(self)
    }

    #[must_use]
    pub const fn model_id(&self) -> ModelId {
        self.id
    }

    #[must_use]
    pub const fn contract(&self) -> NeuralDemosaicContract {
        self.contract
    }

    /// White-balance normalization applied by this demosaicer's contract.
    #[must_use]
    pub const fn wb_norm(&self) -> WhiteBalanceNorm {
        match self.contract {
            NeuralDemosaicContract::RohditorV1(_) => WhiteBalanceNorm::AsShot,
            NeuralDemosaicContract::BayerV1(contract) => contract.wb_norm,
        }
    }

    /// Reconstruct a normalized mosaic (black 0, white 1 per channel) into
    /// camera-native linear RGB. `as_shot` is the white balance the model
    /// reconstructs under when required by its contract. `cancelled` is polled
    /// between tiles.
    pub fn reconstruct(
        &self,
        mosaic: &MosaicImage<f32>,
        as_shot: [f32; 3],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<LinearRgbImage<f32>, NeuralError> {
        self.reconstruct_with_daylight(mosaic, as_shot, None, cancelled)
    }

    /// Like [`Self::reconstruct`], also supplying D65 daylight multipliers for
    /// `bayer_v1` models with `wb_norm: daylight` (falling back to `as_shot`
    /// when `daylight` is `None`).
    pub fn reconstruct_with_daylight(
        &self,
        mosaic: &MosaicImage<f32>,
        as_shot: [f32; 3],
        daylight: Option<[f32; 3]>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<LinearRgbImage<f32>, NeuralError> {
        match self.contract {
            NeuralDemosaicContract::RohditorV1(tiling) => {
                reconstruct_v1(&*self.runner, tiling, mosaic, as_shot, cancelled)
            }
            NeuralDemosaicContract::BayerV1(contract) => bayer_v1::reconstruct(
                &*self.runner,
                mosaic,
                contract,
                self.bayer_overlap_packed,
                as_shot,
                daylight,
                cancelled,
            ),
        }
    }
}

fn reconstruct_v1(
    runner: &dyn TileRunner,
    tiling: Tiling,
    mosaic: &MosaicImage<f32>,
    as_shot: [f32; 3],
    cancelled: &dyn Fn() -> bool,
) -> Result<LinearRgbImage<f32>, NeuralError> {
    let balance = Balance::new(as_shot)?;
    let (width, height) = (mosaic.width(), mosaic.height());
    let canvas = Canvas::new(width, height, mosaic.pattern(), tiling)?;
    let stride = width
        .checked_mul(3)
        .ok_or_else(|| NeuralError::invalid_input("RGB stride overflowed"))?;
    let elements = stride
        .checked_mul(height)
        .ok_or_else(|| NeuralError::invalid_input("RGB sample count overflowed"))?;
    let mut output = allocate_zeroed_f32(elements)?;
    let tiles = canvas.tiles();
    let span = tracing::info_span!("neural.reconstruct", width, height, tiles = tiles.len());
    let _guard = span.enter();
    for tile in tiles {
        if cancelled() {
            return Err(NeuralError::Cancelled);
        }
        let input = pack::pack(mosaic, &canvas, tile.input, balance)?;
        let rgb = runner.run_tile(&input)?;
        pack::unpack_core(&rgb, &canvas, tile, balance, &mut output, (width, height))?;
    }
    if cancelled() {
        return Err(NeuralError::Cancelled);
    }
    if let Some(index) = output.iter().position(|value| !value.is_finite()) {
        return Err(NeuralError::Runtime {
            reason: format!(
                "the model produced a non-finite value at ({}, {})",
                (index / 3) % width,
                index / stride
            ),
        });
    }
    Ok(LinearRgbImage::new(
        width,
        height,
        stride,
        LinearRgbSpace::CameraNative,
        output,
    )?)
}

/// The whole image as the network's balanced, packed input, without halo:
/// what one untiled pass would see. Returns the tensor and the canvas position
/// of image pixel `(0, 0)` (the RGGB phase shift, `0` or `1` per axis); the
/// canvas is padded by mirroring to a multiple of [`SIZE_MULTIPLE`]. Used to
/// check the packing against the Python training pipeline.
pub fn pack_image(
    mosaic: &MosaicImage<f32>,
    as_shot: [f32; 3],
) -> Result<(TileTensor, (usize, usize)), NeuralError> {
    let balance = Balance::new(as_shot)?;
    let canvas = Canvas::new(
        mosaic.width(),
        mosaic.height(),
        mosaic.pattern(),
        Tiling::new(usize::MAX / 4 / SIZE_MULTIPLE * SIZE_MULTIPLE, 0)?,
    )?;
    let [tile] = canvas.tiles()[..] else {
        return Err(NeuralError::invalid_input(
            "the image needs more than one tile",
        ));
    };
    Ok((
        pack::pack(mosaic, &canvas, tile.input, balance)?,
        canvas.offset(),
    ))
}

impl fmt::Debug for NeuralDemosaicer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NeuralDemosaicer")
            .field("id", &self.id)
            .field("contract", &self.contract)
            .field("bayer_overlap_packed", &self.bayer_overlap_packed)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests;
