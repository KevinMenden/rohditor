//! Copies of the displayed GPU frame, for a frontend that cannot sample the engine's device.
//!
//! A frontend whose toolkit draws on the engine's wgpu device shows the display texture without
//! a copy ([`DocumentPreview::gpu_display`]). One whose toolkit doesn't (GPUI on macOS and
//! Windows) gives the engine a device of its own and polls
//! [`PreviewRuntime::poll_display_copy`] instead, which reads the displayed frame back into plain
//! RGBA8 pixels without blocking.
//!
//! One readback is in flight at a time; once it is done, the next one copies the newest frame.
//! A copy is delivered as long as a GPU frame of the same resolution is still displayed, so the
//! frames of a drag keep arriving, at most one readback behind the GPU. It is dropped when a CPU
//! frame replaced the GPU frame (see [`DocumentPreview::release_gpu`]) or the view switched
//! between fit and Source 1:1.

use std::time::{Duration, Instant};

use rohditor_gpu::{GpuClippingOverlay, GpuDisplayReadback, GpuDisplayReadbackPending};
use tracing::warn;

use super::{DocumentPreview, PreviewRuntime};
use crate::coordinator::PreviewResolution;

/// Polling interval while a readback is in flight.
const POLL_INTERVAL: Duration = Duration::from_millis(4);

/// The displayed GPU frame as plain pixels.
pub struct DisplayCopy {
    pub width: u32,
    pub height: u32,
    /// Packed, row-major RGBA8.
    pub rgba: Vec<u8>,
    /// The clipping overlay of the same frame, straight-alpha RGBA8 of the same size, when it
    /// was asked for.
    pub clipping: Option<Vec<u8>>,
    /// From the start of the readback until the pixels were in CPU memory.
    pub latency: Duration,
}

/// Progress of the display copy.
#[derive(Default)]
pub struct CopyPoll {
    /// A copy to show in place of the previous one.
    pub copy: Option<DisplayCopy>,
    /// Call again after this long.
    pub repaint_after: Option<Duration>,
}

/// What the last finished readback copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CopiedFrame {
    /// [`DocumentPreview::display_generation`] of the frame.
    generation: u64,
    /// Whether its clipping overlay came along.
    clipping: bool,
}

/// A readback of the displayed frame on its way back from the GPU.
pub(super) struct PendingCopy {
    copied: CopiedFrame,
    resolution: PreviewResolution,
    started: Instant,
    pixels: Readback,
    clipping: Option<Readback>,
}

/// One texture's readback, remembering when it completed.
struct Readback {
    pending: GpuDisplayReadbackPending,
    ready: bool,
}

impl Readback {
    fn new(pending: GpuDisplayReadbackPending) -> Self {
        Self {
            pending,
            ready: false,
        }
    }

    fn poll_ready(&mut self) -> Result<bool, rohditor_gpu::GpuPreviewError> {
        if !self.ready {
            self.ready = self.pending.poll_ready()?;
        }
        Ok(self.ready)
    }
}

impl PreviewRuntime {
    /// Advance the copy of the displayed GPU frame. With `clipping`, the frame's clipping
    /// overlay is rendered with it on the engine's device (the overlay must have been created
    /// on [`super::GpuRuntime::context`]) and read back too. Never waits for the GPU.
    pub fn poll_display_copy(
        &self,
        preview: &mut DocumentPreview,
        clipping: Option<&mut GpuClippingOverlay>,
    ) -> CopyPoll {
        let mut delivered = None;
        if let Some(mut pending) = preview.pending_copy.take() {
            self.poll_device();
            match ready(&mut pending) {
                Ok(false) => {
                    preview.pending_copy = Some(pending);
                    return CopyPoll {
                        copy: None,
                        repaint_after: Some(POLL_INTERVAL),
                    };
                }
                Ok(true) => delivered = finish(preview, pending),
                Err(error) => {
                    // Not retried: the next frame tries again.
                    warn!(%error, "GPU display copy failed");
                    preview.copied = Some(pending.copied);
                }
            }
        }
        let started = self.begin(preview, clipping);
        CopyPoll {
            copy: delivered,
            repaint_after: started.then_some(POLL_INTERVAL),
        }
    }

    /// Start the readback of the displayed frame unless it was copied already. Returns whether
    /// one started.
    fn begin(
        &self,
        preview: &mut DocumentPreview,
        clipping: Option<&mut GpuClippingOverlay>,
    ) -> bool {
        let (Some(resident), Some(runtime)) = (preview.gpu.as_ref(), self.gpu.as_ref()) else {
            return false;
        };
        let copied = CopiedFrame {
            generation: preview.display_generation(),
            clipping: clipping.is_some(),
        };
        // A copy that brought an overlay along also serves without one.
        let done = preview.copied.is_some_and(|done| {
            done.generation == copied.generation && (done.clipping || !copied.clipping)
        });
        if done {
            return false;
        }
        let frame = &resident.frame;
        let (width, height) = frame.output_dimensions();
        let readbacks = runtime
            .processor()
            .begin_display_readback(frame)
            .and_then(|pixels| {
                let clipping = clipping
                    .map(|overlay| overlay.begin_readback(frame.display_view(), width, height))
                    .transpose()?;
                Ok((pixels, clipping))
            });
        match readbacks {
            Ok((pixels, clipping)) => {
                preview.pending_copy = Some(PendingCopy {
                    copied,
                    resolution: resident.resolution,
                    started: Instant::now(),
                    pixels: Readback::new(pixels),
                    clipping: clipping.map(Readback::new),
                });
                true
            }
            Err(error) => {
                warn!(%error, "could not start the GPU display copy");
                preview.copied = Some(copied);
                false
            }
        }
    }
}

/// Whether every readback of `pending` completed.
fn ready(pending: &mut PendingCopy) -> Result<bool, rohditor_gpu::GpuPreviewError> {
    let pixels = pending.pixels.poll_ready()?;
    let clipping = match pending.clipping.as_mut() {
        Some(clipping) => clipping.poll_ready()?,
        None => true,
    };
    Ok(pixels && clipping)
}

/// The copy of a completed readback, unless the frame it shows was superseded.
fn finish(preview: &mut DocumentPreview, pending: PendingCopy) -> Option<DisplayCopy> {
    preview.copied = Some(pending.copied);
    let still_shown = preview
        .gpu
        .as_ref()
        .is_some_and(|resident| resident.resolution == pending.resolution);
    if !still_shown {
        return None;
    }
    let pixels = pending.pixels.pending.finish();
    let clipping = pending
        .clipping
        .map(|clipping| clipping.pending.finish())
        .transpose();
    let (pixels, clipping) = match pixels.and_then(|pixels| Ok((pixels, clipping?))) {
        Ok(result) => result,
        Err(error) => {
            warn!(%error, "GPU display copy failed");
            return None;
        }
    };
    let latency = pending.started.elapsed();
    if pending.copied.generation == preview.display_generation()
        && let Some(diagnostics) = preview.diagnostics.as_mut()
    {
        diagnostics.gpu_display_copy = Some(latency);
    }
    let GpuDisplayReadback {
        width,
        height,
        rgba,
    } = pixels;
    Some(DisplayCopy {
        width,
        height,
        rgba,
        clipping: clipping.map(|clipping| clipping.rgba),
        latency,
    })
}
