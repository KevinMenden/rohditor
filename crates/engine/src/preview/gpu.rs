//! GPU preview resources that are tied to the frontend's wgpu device.
//!
//! The frontend injects its adapter, device, queue and display format as a
//! [`WgpuContext`]; nothing here creates a device of its own. The resulting
//! display texture is exposed as a plain `wgpu::TextureView` that the
//! frontend registers with whatever toolkit it uses, or, where the toolkit
//! doesn't draw on that device, read back into plain pixels (`copy.rs`).

use rohditor_core::LutSet;
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{EditRecipe, OpticsAdjustments};
use rohditor_gpu::{GpuCapabilities, GpuPreviewFrame, GpuPreviewProcessor, GpuPreviewSource};
use tracing::info;

use crate::coordinator::PreviewResolution;
use crate::document::PreviewTicket;

/// The wgpu objects a frontend shares with the engine. All four come from one
/// device: the one the frontend displays with, or a device the frontend
/// created for the engine when it shows copies of the frames.
#[derive(Clone)]
pub struct WgpuContext {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// Format of the surface the frontend draws into.
    pub target_format: wgpu::TextureFormat,
}

/// A validated GPU preview processor on the frontend's device.
pub struct GpuRuntime {
    context: WgpuContext,
    processor: GpuPreviewProcessor,
}

impl GpuRuntime {
    /// Create the processor, refusing software adapters: GPU processing is
    /// intentionally limited to real hardware.
    pub fn new(context: WgpuContext) -> Result<Self, String> {
        let capabilities =
            GpuCapabilities::detect(&context.adapter, &context.device, context.target_format);
        if !capabilities.is_hardware_adapter() {
            return Err(format!(
                "wgpu selected the {} CPU adapter; GPU processing is intentionally disabled",
                capabilities.adapter_name
            ));
        }
        Self::on_any_adapter(context)
    }

    /// [`Self::new`], also on a software adapter.
    pub(super) fn on_any_adapter(context: WgpuContext) -> Result<Self, String> {
        let processor = GpuPreviewProcessor::new(
            &context.adapter,
            &context.device,
            &context.queue,
            context.target_format,
        )
        .map_err(|error| error.to_string())?;
        let capabilities = processor.capabilities();
        info!(
            adapter = capabilities.adapter_name,
            backend = capabilities.backend,
            device_type = capabilities.device_type,
            target_format = capabilities.target_format,
            timestamp_queries = capabilities.timestamp_queries,
            "GPU preview processor initialized from the frontend's shared wgpu state"
        );
        Ok(Self { context, processor })
    }

    pub const fn context(&self) -> &WgpuContext {
        &self.context
    }

    pub const fn processor(&self) -> &GpuPreviewProcessor {
        &self.processor
    }

    /// The processor, applying the LUT of recipes from `luts`.
    pub(super) fn processor_with_luts(&mut self, luts: LutSet) -> &GpuPreviewProcessor {
        self.processor.set_luts(luts);
        &self.processor
    }
}

/// What a document's displayed GPU frame was rendered from.
pub enum GpuDocumentSource {
    Reduced(Box<GpuPreviewSource>),
    /// Source 1:1. The worker keeps the camera planes and renders every frame.
    /// They still count as GPU memory of this document.
    Full {
        resident_bytes: u64,
    },
    /// The resident source of the document's edit, which rendered the **Before** too. The edit's
    /// preview holds it and counts its memory.
    Shared,
}

impl GpuDocumentSource {
    pub fn estimated_bytes(&self) -> usize {
        match self {
            Self::Reduced(source) => source.estimated_bytes(),
            Self::Full { resident_bytes } => usize::try_from(*resident_bytes).unwrap_or(usize::MAX),
            Self::Shared => 0,
        }
    }

    pub fn supports_white_balance_draft(&self, recipe: &EditRecipe) -> bool {
        match self {
            Self::Reduced(source) => source.supports_white_balance_draft(recipe),
            // Source 1:1 is an inspection mode. Rebuild exact clipped pixels
            // after WB edits instead of presenting a knowingly stale draft.
            Self::Full { .. } | Self::Shared => false,
        }
    }

    pub fn matches_recipe(&self, recipe: &EditRecipe) -> bool {
        match self {
            Self::Reduced(source) => source.matches_recipe(recipe),
            // Returning to fit view deliberately rebuilds the reduced source.
            Self::Full { .. } | Self::Shared => false,
        }
    }

    pub fn optics_matches_recipe(&self, adjustments: &OpticsAdjustments) -> bool {
        match self {
            Self::Reduced(source) => source.optics_matches_recipe(adjustments),
            Self::Full { .. } | Self::Shared => false,
        }
    }
}

/// A resident source plus the frame last rendered from it.
pub struct GpuDocumentPreview {
    pub ticket: PreviewTicket,
    pub algorithm: DemosaicAlgorithm,
    pub resolution: PreviewResolution,
    pub source: GpuDocumentSource,
    pub frame: GpuPreviewFrame,
}
