//! The preview cache itself: the values of each level, lookup across lanes and eviction.
//! What the levels are keyed by lives in `keys.rs`.

use std::mem::size_of;
use std::sync::Arc;

use rohditor_core::{
    CameraProfileKey, CpuPipeline, CpuPreviewWorkspace, DemosaicedBase, GamutMappingDiagnostics,
    MemoryEstimate, PluginStageCache, PreviewOptions, RawCropPolicy, ReconstructedPreview,
    camera_profile_key,
};
#[cfg(test)]
use rohditor_core::{DatabaseProvenance, LensProfileSummary};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{EditRecipe, MAX_LOCAL_DETAIL_VARIANTS};
use rohditor_image::DisplayRgbImage;
use rohditor_raw::RawFrame;

use crate::document::PreviewLane;

#[path = "spatial.rs"]
mod spatial;
pub use spatial::NeuralKey;

use super::keys::{
    AdjustedPreviewKey, DecodedRawKey, DemosaicedBaseKey, DetailKey, HighlightKey, PluginInputKey,
    PreviewCacheKeys, ReconstructedCameraRgbKey,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PreviewCacheHits {
    pub decoded: bool,
    pub reconstructed: bool,
    pub demosaiced: bool,
    /// The frame before the **Plugin stage**; only kept while plugin edits run.
    pub plugin_input: bool,
    pub adjusted: bool,
}

#[derive(Debug)]
struct DecodedEntry {
    key: DecodedRawKey,
    frame: Arc<RawFrame>,
}

#[derive(Debug)]
struct ReconstructedEntry {
    key: ReconstructedCameraRgbKey,
    preview: ReconstructedPreview,
}

#[derive(Debug)]
struct LocalDetailEntry {
    key: ReconstructedCameraRgbKey,
    preview: ReconstructedPreview,
}

#[derive(Debug)]
struct DemosaicedEntry {
    key: DemosaicedBaseKey,
    base: DemosaicedBase,
}

/// The frame before the plugins and one inside their chain, see [`PluginStageCache`].
#[derive(Debug)]
struct PluginStageEntry {
    key: PluginInputKey,
    frames: PluginStageCache,
}

#[derive(Debug)]
pub struct AdjustedPreviewEntry {
    key: AdjustedPreviewKey,
    pub image: DisplayRgbImage<u8>,
    pub memory: MemoryEstimate,
    pub output_gamut_diagnostics: GamutMappingDiagnostics,
}

/// The levels a lane keeps of its own: what depends on the lane's recipe.
#[derive(Debug, Default)]
struct LaneLevels {
    reconstructed: Option<ReconstructedEntry>,
    demosaiced: Option<DemosaicedEntry>,
    plugin_stage: Option<PluginStageEntry>,
    adjusted: Option<AdjustedPreviewEntry>,
}

/// Bounded one-document preview cache with deterministic cascading eviction.
/// Each conceptual level retains at most one value per lane.
///
/// The decoded frame, the spatial source, the local detail copies and the
/// workspace belong to the document. The reconstructed, demosaiced and adjusted
/// levels exist once for the edited lane and once for the comparison lane, so
/// rendering the before never evicts the edit's levels (or the other way
/// round). A lookup tries the lane's own level first and then the other
/// lane's: when both renders need the same reconstruction, base or picture, it
/// is computed once. A level is only ever stored in the lane that built it.
///
/// The frames around the plugins are the exception: a render changes them, so each lane uses only
/// its own.
#[derive(Debug, Default)]
pub struct PreviewCache {
    spatial: spatial::SpatialCache,
    decoded: Option<DecodedEntry>,
    /// Reconstructions of the copies mask layers blend in, so changing one layer's detail
    /// sliders leaves the others' work alone. See [`Self::insert_local_detail`] for the bound.
    local_detail: Vec<LocalDetailEntry>,
    /// Indexed by [`PreviewLane::index`].
    lanes: [LaneLevels; 2],
    /// Whether levels in `lanes` may come from pixels that the GPU developed, see
    /// [`Self::select_cpu`].
    lanes_from_gpu: bool,
    workspace: CpuPreviewWorkspace,
}

/// The lanes to look in for the levels of `lane`: its own first, then the other's.
const fn lookup_order(lane: PreviewLane) -> [usize; 2] {
    let own = lane.index();
    [own, 1 - own]
}

impl PreviewCache {
    pub fn configure_capture_device(
        &mut self,
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) {
        self.spatial
            .configure(adapter, device, queue, target_format);
    }
    pub fn capture_recovery(&self) -> Option<&str> {
        self.spatial.recovery.as_deref()
    }
    /// Install the current decoded source key and evict every level of the
    /// keys' lane whose explicit key no longer matches. The hits include the
    /// levels of the other lane that the request can reuse.
    pub fn prepare(&mut self, keys: &PreviewCacheKeys, frame: &Arc<RawFrame>) -> PreviewCacheHits {
        let decoded = self.prepare_decoded(keys, frame);
        let hits = PreviewCacheHits {
            decoded,
            reconstructed: self.reconstructed(keys).is_some(),
            demosaiced: self.demosaiced(keys).is_some(),
            plugin_input: self.has_plugin_input(keys),
            adjusted: self.adjusted(keys).is_some(),
        };

        // Each level's key contains the key of the level above, so a level
        // that no longer matches takes everything below it along.
        let own = &mut self.lanes[keys.lane.index()];
        if own
            .reconstructed
            .as_ref()
            .is_some_and(|entry| entry.key != keys.reconstructed)
        {
            *own = LaneLevels::default();
        }
        if own
            .demosaiced
            .as_ref()
            .is_some_and(|entry| entry.key != keys.demosaiced)
        {
            own.demosaiced = None;
            own.plugin_stage = None;
            own.adjusted = None;
        }
        if own
            .plugin_stage
            .as_ref()
            .is_some_and(|entry| entry.key != keys.plugin_input)
        {
            own.plugin_stage = None;
            own.adjusted = None;
        }
        if own
            .adjusted
            .as_ref()
            .is_some_and(|entry| entry.key != keys.adjusted)
        {
            own.adjusted = None;
        }
        hits
    }

    /// Install the current decoded source key and evict everything if it was another one. Returns
    /// whether it was the same. The levels of the lanes stay, whatever their settings.
    fn prepare_decoded(&mut self, keys: &PreviewCacheKeys, frame: &Arc<RawFrame>) -> bool {
        let decoded = self
            .decoded
            .as_ref()
            .is_some_and(|entry| entry.key == keys.decoded);
        if !decoded {
            self.spatial.clear_images();
            self.decoded = Some(DecodedEntry {
                key: keys.decoded.clone(),
                frame: Arc::clone(frame),
            });
            self.local_detail.clear();
            self.lanes = Default::default();
        }
        decoded
    }

    /// The reconstruction for a CPU source-scale preview, from the camera source and capture that
    /// the fit view uses too. `keys` are those of `options`, which ask for the size of the source.
    /// The levels of the lanes stay for the return to the fit view, and the result is not kept.
    ///
    /// `None` when the camera source cannot stay in memory next to a render of `render_bytes`.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_source_scale(
        &mut self,
        pipeline: &CpuPipeline,
        frame: &Arc<RawFrame>,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        render_bytes: usize,
        cancellation: &rohditor_core::CancellationToken,
    ) -> Result<Option<ReconstructedPreview>, rohditor_core::PipelineError> {
        self.prepare_decoded(keys, frame);
        self.workspace = CpuPreviewWorkspace::default();
        let retained = self
            .resident_bytes()
            .saturating_sub(self.spatial.resident_bytes());
        let key = NeuralKey::new(keys, options, recipe);
        if !self
            .spatial
            .fits_source_scale(&key, frame, recipe, render_bytes, retained)
        {
            return Ok(None);
        }
        self.prepare_spatial(pipeline, frame, recipe, options, keys, false, cancellation)
            .map(Some)
    }

    /// Drop the levels of `lane`, for instance when a comparison ends. The
    /// other lane's levels, and the document's shared work, stay.
    pub fn release_lane(&mut self, lane: PreviewLane) {
        self.lanes[lane.index()] = LaneLevels::default();
    }

    /// Whether a finished neural camera source matches `key`.
    pub fn has_neural(&self, key: &NeuralKey) -> bool {
        self.spatial.has_neural(key)
    }

    /// Keep a neural camera source finished in the background. It is dropped
    /// (returning `false`) when the cache has moved on to another decoded
    /// frame meanwhile.
    pub fn install_neural(
        &mut self,
        keys: &PreviewCacheKeys,
        key: NeuralKey,
        source: rohditor_core::DemosaicedCameraSource,
    ) -> bool {
        let current = self
            .decoded
            .as_ref()
            .is_some_and(|entry| entry.key == keys.decoded);
        if current {
            self.spatial.install_neural(key, source);
        }
        current
    }

    pub fn reconstructed(&self, keys: &PreviewCacheKeys) -> Option<&ReconstructedPreview> {
        lookup_order(keys.lane).into_iter().find_map(|lane| {
            self.lanes[lane]
                .reconstructed
                .as_ref()
                .filter(|entry| entry.key == keys.reconstructed)
                .map(|entry| &entry.preview)
        })
    }

    /// The reconstruction for `recipe`: read back from the GPU if it developed the photo with
    /// these settings, otherwise developed on the CPU. After [`Self::select_cpu`] it is always
    /// the CPU's.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_spatial(
        &mut self,
        pipeline: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        prefer_gpu: bool,
        cancellation: &rohditor_core::CancellationToken,
    ) -> Result<ReconstructedPreview, rohditor_core::PipelineError> {
        self.workspace = CpuPreviewWorkspace::default();
        cancellation.checkpoint()?;
        if let Some(reconstructed) = self.spatial.read_back_reconstruction(
            pipeline,
            frame,
            recipe,
            options,
            keys,
            cancellation,
        ) {
            self.lanes_from_gpu = true;
            return Ok(reconstructed);
        }
        let retained = self
            .resident_bytes()
            .saturating_sub(self.spatial.resident_bytes());
        self.spatial.prepare(
            pipeline,
            frame,
            recipe,
            options,
            keys,
            prefer_gpu,
            retained,
            cancellation,
        )
    }

    /// The CPU levels of the lanes stay: [`Self::prepare`] evicted those of other settings, and a
    /// tool that reads the developed photo can use the rest again. A Source 1:1 preview has other
    /// settings (its size) than the tools, so it still evicts their base; [`Self::prepare_spatial`]
    /// then reads it back from the GPU.
    pub fn prepare_gpu_spatial(
        &mut self,
        pipeline: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        cancellation: &rohditor_core::CancellationToken,
    ) -> Result<
        (
            rohditor_gpu::GpuSpatialPreview,
            rohditor_gpu::SpatialMetrics,
        ),
        rohditor_gpu::GpuPreviewError,
    > {
        self.workspace = CpuPreviewWorkspace::default();
        self.local_detail.clear();
        self.spatial
            .prepare_gpu(pipeline, frame, recipe, options, keys, cancellation)
    }

    pub fn prepare_gpu_full(
        &mut self,
        pipeline: &CpuPipeline,
        frame: &RawFrame,
        recipe: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        cancellation: &rohditor_core::CancellationToken,
    ) -> Result<
        (
            rohditor_gpu::GpuSpatialFullSource,
            rohditor_gpu::SpatialMetrics,
        ),
        rohditor_gpu::GpuPreviewError,
    > {
        self.workspace = CpuPreviewWorkspace::default();
        self.local_detail.clear();
        self.spatial
            .prepare_gpu_full(pipeline, frame, recipe, options, keys, cancellation)
    }

    pub fn render_gpu_full(
        &mut self,
        pipeline: &CpuPipeline,
        source: &rohditor_gpu::GpuSpatialFullSource,
        recipe: &EditRecipe,
        output_policy: rohditor_core::OutputPolicy,
        cancellation: &rohditor_core::CancellationToken,
    ) -> Result<rohditor_gpu::GpuPreviewFrame, rohditor_gpu::GpuPreviewError> {
        self.spatial
            .render_gpu_full(pipeline, source, recipe, output_policy, cancellation)
    }

    /// Previews are rendered on the CPU now: drop what the GPU holds, and the levels made from
    /// pixels that a tool read back from it, so that CPU previews never show GPU pixels.
    pub fn select_cpu(&mut self) {
        self.spatial.release_gpu_images();
        if std::mem::take(&mut self.lanes_from_gpu) {
            self.lanes = Default::default();
        }
    }

    pub fn insert_reconstructed(&mut self, keys: &PreviewCacheKeys, preview: ReconstructedPreview) {
        self.lanes[keys.lane.index()] = LaneLevels {
            reconstructed: Some(ReconstructedEntry {
                key: keys.reconstructed.clone(),
                preview,
            }),
            ..LaneLevels::default()
        };
    }

    /// The reconstruction of a local detail copy; `keys` are those of its variant recipe.
    pub fn local_detail(&self, keys: &PreviewCacheKeys) -> Option<&ReconstructedPreview> {
        self.local_detail
            .iter()
            .find(|entry| entry.key == keys.reconstructed)
            .map(|entry| &entry.preview)
    }

    /// Develops a local detail copy from the retained camera source when there is one. Leaves
    /// the cached capture of the global settings in place.
    pub fn prepare_local_detail(
        &self,
        pipeline: &CpuPipeline,
        frame: &RawFrame,
        variant: &EditRecipe,
        options: PreviewOptions,
        keys: &PreviewCacheKeys,
        cancellation: &rohditor_core::CancellationToken,
    ) -> Result<ReconstructedPreview, rohditor_core::PipelineError> {
        self.spatial
            .prepare_local_detail(pipeline, frame, variant, options, keys, cancellation)
    }

    /// Keeps one copy more than a recipe can use, so switching a layer off and on again is
    /// instant. To stay within that, the oldest copy that `needed` doesn't name is evicted: a
    /// slider drag on one layer must not push out the copy of another.
    pub fn insert_local_detail(
        &mut self,
        keys: &PreviewCacheKeys,
        preview: ReconstructedPreview,
        needed: &[PreviewCacheKeys],
    ) {
        if self.local_detail.len() > MAX_LOCAL_DETAIL_VARIANTS
            && let Some(unused) = self
                .local_detail
                .iter()
                .position(|entry| !needed.iter().any(|keys| keys.reconstructed == entry.key))
        {
            self.local_detail.remove(unused);
        }
        self.local_detail.push(LocalDetailEntry {
            key: keys.reconstructed.clone(),
            preview,
        });
    }

    pub fn demosaiced(&self, keys: &PreviewCacheKeys) -> Option<&DemosaicedBase> {
        self.demosaiced_entry(keys).map(|entry| &entry.base)
    }

    fn demosaiced_entry(&self, keys: &PreviewCacheKeys) -> Option<&DemosaicedEntry> {
        lookup_order(keys.lane).into_iter().find_map(|lane| {
            self.lanes[lane]
                .demosaiced
                .as_ref()
                .filter(|entry| entry.key == keys.demosaiced)
        })
    }

    pub fn insert_demosaiced(&mut self, keys: &PreviewCacheKeys, base: DemosaicedBase) {
        let own = &mut self.lanes[keys.lane.index()];
        own.demosaiced = Some(DemosaicedEntry {
            key: keys.demosaiced.clone(),
            base,
        });
        own.plugin_stage = None;
        own.adjusted = None;
    }

    fn has_plugin_input(&self, keys: &PreviewCacheKeys) -> bool {
        self.lanes[keys.lane.index()]
            .plugin_stage
            .as_ref()
            .is_some_and(|entry| entry.key == keys.plugin_input)
    }

    /// Take the frames around the plugins out for a render, or an empty cache to fill. Give them
    /// back with [`Self::insert_plugin_stage`], also after a cancelled render.
    pub fn take_plugin_stage(&mut self, keys: &PreviewCacheKeys) -> PluginStageCache {
        self.lanes[keys.lane.index()]
            .plugin_stage
            .take_if(|entry| entry.key == keys.plugin_input)
            .map(|entry| entry.frames)
            .unwrap_or_default()
    }

    /// Keep `frames` for the next render, unless there is nothing in them (no plugin ran).
    pub fn insert_plugin_stage(&mut self, keys: &PreviewCacheKeys, frames: PluginStageCache) {
        self.lanes[keys.lane.index()].plugin_stage = frames.has_input().then(|| PluginStageEntry {
            key: keys.plugin_input.clone(),
            frames,
        });
    }

    pub fn adjusted(&self, keys: &PreviewCacheKeys) -> Option<&AdjustedPreviewEntry> {
        lookup_order(keys.lane).into_iter().find_map(|lane| {
            self.lanes[lane]
                .adjusted
                .as_ref()
                .filter(|entry| entry.key == keys.adjusted)
        })
    }

    pub fn insert_adjusted(
        &mut self,
        keys: &PreviewCacheKeys,
        image: DisplayRgbImage<u8>,
        memory: MemoryEstimate,
        output_gamut_diagnostics: GamutMappingDiagnostics,
    ) {
        self.lanes[keys.lane.index()].adjusted = Some(AdjustedPreviewEntry {
            key: keys.adjusted.clone(),
            image,
            memory,
            output_gamut_diagnostics,
        });
    }

    pub fn base_and_workspace(
        &mut self,
        keys: &PreviewCacheKeys,
    ) -> Option<(&DemosaicedBase, &mut CpuPreviewWorkspace)> {
        let Self {
            lanes, workspace, ..
        } = self;
        lookup_order(keys.lane)
            .into_iter()
            .find_map(|lane| {
                lanes[lane]
                    .demosaiced
                    .as_ref()
                    .filter(|entry| entry.key == keys.demosaiced)
                    .map(|entry| &entry.base)
            })
            .map(|base| (base, workspace))
    }

    pub fn workspace_reusable(&self, keys: &PreviewCacheKeys) -> bool {
        self.demosaiced(keys)
            .is_some_and(|base| self.workspace.can_reuse(base))
    }

    pub fn clear_document(&mut self, document_id: u64) {
        if self
            .decoded
            .as_ref()
            .is_some_and(|entry| entry.key.document_id == document_id)
        {
            let mut spatial = std::mem::take(&mut self.spatial);
            spatial.clear_images();
            *self = Self {
                spatial,
                ..Self::default()
            };
        }
    }

    /// Deterministic total of retained CPU image buffers. This is deliberately
    /// distinct from process RSS and may count a decoded `Arc` also held by UI.
    pub fn resident_bytes(&self) -> usize {
        let decoded = self.decoded.as_ref().map_or(0, |entry| {
            entry.frame.mosaic.len().saturating_mul(size_of::<u16>())
        });
        let local_detail = self.local_detail.iter().fold(0, |bytes: usize, entry| {
            bytes.saturating_add(entry.preview.buffer_bytes())
        });
        let lanes = self.lanes.iter().fold(0, |bytes: usize, lane| {
            let reconstructed = lane
                .reconstructed
                .as_ref()
                .map_or(0, |entry| entry.preview.buffer_bytes());
            let demosaiced = lane
                .demosaiced
                .as_ref()
                .map_or(0, |entry| entry.base.buffer_bytes());
            let plugin_stage = lane
                .plugin_stage
                .as_ref()
                .map_or(0, |entry| entry.frames.buffer_bytes());
            let adjusted = lane
                .adjusted
                .as_ref()
                .map_or(0, |entry| entry.image.data().len());
            bytes
                .saturating_add(reconstructed)
                .saturating_add(demosaiced)
                .saturating_add(plugin_stage)
                .saturating_add(adjusted)
        });
        decoded
            .saturating_add(self.spatial.resident_bytes())
            .saturating_add(local_detail)
            .saturating_add(lanes)
            .saturating_add(self.workspace.buffer_bytes())
    }
}

#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;
