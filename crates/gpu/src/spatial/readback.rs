//! The reduced camera pixels back on the CPU, for tools that read the developed photo there.

use rohditor_core::{CancellationToken, ReconstructedPreview, StageTimings};
use rohditor_image::{LinearRgbImage, LinearRgbSpace};

use super::reduction::map_staging;
use super::{GpuSpatialPreview, check_cancel, invalid};
use crate::GpuPreviewError;

const TEXEL_BYTES: usize = 16;

impl super::GpuSpatialProcessor {
    /// Read `preview` back as the reconstruction the CPU would have made from the same recipe.
    /// `timings` are those of the work that produced it.
    ///
    /// # Errors
    /// [`GpuPreviewError::BaseMismatch`] for a preview with retouch spots: its pixels are in the
    /// working space, not camera-native.
    pub fn read_reconstruction(
        &self,
        preview: &GpuSpatialPreview,
        timings: StageTimings,
        cancellation: &CancellationToken,
    ) -> Result<ReconstructedPreview, GpuPreviewError> {
        check_cancel(cancellation)?;
        if preview.working.is_some() {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "a retouched preview has no camera-native pixels to read back".into(),
            });
        }
        let (width, height) = preview.dimensions();
        let row_bytes = width * TEXEL_BYTES;
        let padded_row_bytes =
            row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let staging_bytes = (padded_row_bytes * height) as u64;
        if staging_bytes > self.device.limits().max_buffer_size {
            return Err(GpuPreviewError::OverBudget {
                reason: "the camera pixels exceed the device's buffer limit".into(),
            });
        }
        let data = self.scoped(staging_bytes, || {
            let staging = self.copy_to_staging(&preview.texture, padded_row_bytes, staging_bytes);
            self.wait(cancellation)?;
            map_staging(&self.device, &staging)?;
            let mapped = staging.slice(..).get_mapped_range()?;
            let mut rgb = Vec::with_capacity(width * height * 3);
            for row in mapped.chunks_exact(padded_row_bytes) {
                let texels: &[[f32; 4]] = bytemuck::cast_slice(&row[..row_bytes]);
                rgb.extend(
                    texels
                        .iter()
                        .flat_map(|[red, green, blue, _]| [*red, *green, *blue]),
                );
            }
            Ok(rgb)
        })?;
        let image =
            LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::CameraNative, data)
                .map_err(|error| invalid(&error.to_string()))?;
        ReconstructedPreview::from_completion(&preview.description, image, timings)
            .map_err(|error| invalid(&error.to_string()))
    }

    /// Submit a copy of `texture` into a new buffer that can be mapped for reading.
    fn copy_to_staging(
        &self,
        texture: &wgpu::Texture,
        padded_row_bytes: usize,
        staging_bytes: u64,
    ) -> wgpu::Buffer {
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("reduced camera source readback"),
            size: staging_bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("reduced camera source readback"),
            });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes as u32),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        staging
    }
}
