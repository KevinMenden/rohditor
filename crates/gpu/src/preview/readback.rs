//! Display readback: for diagnostics, tests and the picker, and for a frontend
//! that cannot sample the shared device and shows copies of the frames.

use std::sync::mpsc;

use crate::GpuPreviewError;

/// RGBA8 pixels of a display texture, read back to CPU memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuDisplayReadback {
    /// Width of the oriented display image.
    pub width: u32,
    /// Height of the oriented display image.
    pub height: u32,
    /// Packed, row-major RGBA8 texels.
    pub rgba: Vec<u8>,
}

/// A display-texture readback in flight. Nothing waits for it: the device's
/// owner polls the device, then [`Self::poll_ready`] until it reports `true`.
///
/// The request owns the staging buffer until the map callback reports that it
/// is ready.
pub struct GpuDisplayReadbackPending {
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

/// Submit a copy of an RGBA8 `texture` (which needs `COPY_SRC`) into a
/// mappable buffer, without waiting for it.
pub(crate) fn begin_texture_readback(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
) -> Result<GpuDisplayReadbackPending, GpuPreviewError> {
    let (width, height) = (texture.width(), texture.height());
    let unpadded_bytes_per_row = usize::try_from(width)
        .ok()
        .and_then(|width| width.checked_mul(4))
        .ok_or_else(|| GpuPreviewError::Readback {
            reason: "RGBA8 row byte count overflowed".to_owned(),
        })?;
    let alignment = usize::try_from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT).map_err(|_| {
        GpuPreviewError::Readback {
            reason: "GPU row alignment does not fit in memory".to_owned(),
        }
    })?;
    let padded_bytes_per_row = unpadded_bytes_per_row
        .checked_add(alignment - 1)
        .map(|value| value / alignment * alignment)
        .ok_or_else(|| GpuPreviewError::Readback {
            reason: "padded row byte count overflowed".to_owned(),
        })?;
    let buffer_size = u64::try_from(padded_bytes_per_row)
        .ok()
        .and_then(|row| row.checked_mul(u64::from(height)))
        .ok_or_else(|| GpuPreviewError::Readback {
            reason: "readback buffer size overflowed".to_owned(),
        })?;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rohditor GPU preview asynchronous readback"),
        size: buffer_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("rohditor GPU preview readback commands"),
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(u32::try_from(padded_bytes_per_row).map_err(|_| {
                    GpuPreviewError::Readback {
                        reason: "padded row byte count does not fit wgpu".to_owned(),
                    }
                })?),
                rows_per_image: Some(height),
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    let (ready_sender, ready_receiver) = mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            drop(ready_sender.send(result));
        });
    Ok(GpuDisplayReadbackPending {
        buffer,
        width,
        height,
        unpadded_bytes_per_row,
        padded_bytes_per_row,
        ready: ready_receiver,
    })
}
