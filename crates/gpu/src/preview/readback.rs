//! Explicit display readback for diagnostics, tests and the picker.

use std::sync::mpsc;

use crate::GpuPreviewError;

/// RGBA8 pixels obtained through an explicit test/diagnostics readback.
/// Normal desktop preview display never constructs this type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuDisplayReadback {
    /// Width of the oriented display image.
    pub width: u32,
    /// Height of the oriented display image.
    pub height: u32,
    /// Packed, row-major RGBA8 texels.
    pub rgba: Vec<u8>,
}

/// A display-texture readback in flight, behind [`GpuPreviewProcessor::readback_display`].
///
/// The request owns the staging buffer until the map callback reports that it
/// is ready.
pub(crate) struct GpuDisplayReadbackPending {
    pub(crate) buffer: wgpu::Buffer,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) unpadded_bytes_per_row: usize,
    pub(crate) padded_bytes_per_row: usize,
    pub(crate) ready: mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
}

impl GpuDisplayReadbackPending {
    /// Whether the GPU has completed the copy, so that [`Self::finish`] can follow. Must not be
    /// called again once it returned `true`.
    pub fn poll_ready(&mut self) -> Result<bool, GpuPreviewError> {
        let result = match self.ready.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return Ok(false),
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err(GpuPreviewError::Readback {
                    reason: "GPU readback completion channel closed unexpectedly".to_owned(),
                });
            }
        };
        result.map_err(|error| GpuPreviewError::Readback {
            reason: error.to_string(),
        })?;
        Ok(true)
    }

    /// Copy the pixels out after [`Self::poll_ready`] returned `true`. Takes several milliseconds
    /// for a large frame; may run on any thread.
    pub fn finish(self) -> Result<GpuDisplayReadback, GpuPreviewError> {
        let mapped = self.buffer.slice(..).get_mapped_range()?;
        let output_len = self
            .unpadded_bytes_per_row
            .checked_mul(self.height as usize)
            .ok_or_else(|| GpuPreviewError::Readback {
                reason: "readback output size overflowed".to_owned(),
            })?;
        let mut rgba = Vec::with_capacity(output_len);
        for row in mapped
            .chunks_exact(self.padded_bytes_per_row)
            .take(self.height as usize)
        {
            rgba.extend_from_slice(&row[..self.unpadded_bytes_per_row]);
        }
        drop(mapped);
        self.buffer.unmap();
        Ok(GpuDisplayReadback {
            width: self.width,
            height: self.height,
            rgba,
        })
    }
}
