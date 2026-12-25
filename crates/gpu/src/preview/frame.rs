//! The resident GPU frame one preview dispatch renders into.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// GPU textures produced by one downstream preview dispatch.
pub struct GpuPreviewFrame {
    pub(crate) _memory: crate::memory::Reservation,
    // Keep the linear texture alive for future stages even though the current
    // fused dispatch does not read it back in a second pass.
    pub(crate) _working_texture: Option<wgpu::Texture>,
    pub(crate) working_view: Option<wgpu::TextureView>,
    pub(crate) display_texture: wgpu::Texture,
    pub(crate) display_view: wgpu::TextureView,
    pub(crate) source_dimensions: (u32, u32),
    pub(crate) output_dimensions: (u32, u32),
    pub(crate) submission_time: Duration,
    pub(crate) queue_completion_nanos: Arc<AtomicU64>,
    pub(crate) textures_reused: bool,
}

impl std::fmt::Debug for GpuPreviewFrame {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GpuPreviewFrame")
            .field("source_dimensions", &self.source_dimensions)
            .field("output_dimensions", &self.output_dimensions)
            .field("estimated_bytes", &self.estimated_bytes())
            .field("textures_reused", &self.textures_reused)
            .finish_non_exhaustive()
    }
}

impl GpuPreviewFrame {
    /// The oriented display texture view, ready to sample on the shared device.
    /// A frontend registers this view with its own toolkit's renderer, or reads
    /// it back ([`crate::GpuPreviewProcessor::begin_display_readback`]) when its
    /// toolkit cannot sample the device.
    #[must_use]
    pub const fn display_view(&self) -> &wgpu::TextureView {
        &self.display_view
    }

    /// Dimensions after physical orientation.
    #[must_use]
    pub const fn output_dimensions(&self) -> (u32, u32) {
        self.output_dimensions
    }

    /// CPU time spent encoding and submitting the dispatch. This is not a GPU
    /// execution measurement; timestamp-query availability is reported through
    /// [`GpuCapabilities`].
    #[must_use]
    pub const fn submission_time(&self) -> Duration {
        self.submission_time
    }

    /// Wall time until the shared queue reports all work submitted before this
    /// preview as complete. This includes queueing delay and is an intentionally
    /// conservative fallback when timestamp queries are unavailable.
    #[must_use]
    pub fn queue_completion_time(&self) -> Option<Duration> {
        let nanos = self.queue_completion_nanos.load(Ordering::Acquire);
        (nanos != 0).then(|| Duration::from_nanos(nanos))
    }

    /// Whether this dispatch reused both output textures from the prior frame.
    #[must_use]
    pub const fn textures_reused(&self) -> bool {
        self.textures_reused
    }

    /// Estimated bytes occupied by the working and display textures.
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        let working = self.working_view.as_ref().map_or(0, |_| {
            (self.source_dimensions.0 as usize)
                .saturating_mul(self.source_dimensions.1 as usize)
                .saturating_mul(8)
        });
        let display = (self.output_dimensions.0 as usize)
            .saturating_mul(self.output_dimensions.1 as usize)
            .saturating_mul(4);
        working.saturating_add(display)
    }

    /// Let go of the linear working texture and its memory, for a frame that is only shown. The
    /// next render of this frame cannot reuse its textures.
    #[must_use]
    pub fn into_display_only(mut self) -> Self {
        self._working_texture = None;
        self.working_view = None;
        self._memory.release_to(self.estimated_bytes() as u64);
        self
    }

    pub(crate) fn can_reuse(
        &self,
        source_dimensions: (u32, u32),
        output_dimensions: (u32, u32),
    ) -> bool {
        self.working_view.is_some()
            && self.source_dimensions == source_dimensions
            && self.output_dimensions == output_dimensions
    }

    pub(crate) fn can_reuse_display_only(&self, output_dimensions: (u32, u32)) -> bool {
        self.working_view.is_none() && self.output_dimensions == output_dimensions
    }
}
