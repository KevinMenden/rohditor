//! The table of the recipe's 3D LUT on the GPU (`lut.wgsl`).
//!
//! It is a 3D texture that the shader reads texel by texel. A storage buffer would exceed the
//! default limit of eight per shader stage in the staged export.

use rohditor_core::LutSet;
use rohditor_edit::EditRecipe;
use rohditor_lut::CubeLut;

use crate::GpuPreviewError;
use crate::error_scopes::ErrorScopes;
use crate::memory::{MemoryBudget, Reservation};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
const TEXEL_BYTES: u32 = 16;

/// The uploaded table, kept between renders so that only another LUT uploads again.
pub(crate) struct LutTable {
    /// Bound while there is no table; the shader does not read it then.
    empty: wgpu::TextureView,
    resident: Option<ResidentTable>,
}

struct ResidentTable {
    /// Of the `.cube` file, so it identifies the table.
    content_hash: String,
    view: wgpu::TextureView,
    _memory: Reservation,
}

impl LutTable {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        Self {
            empty: create_texture(device, 1).create_view(&Default::default()),
            resident: None,
        }
    }

    /// The texture to bind. It is stale after a recipe without an active LUT, whose amount in
    /// the shader parameters is 0.
    pub(crate) fn view(&self) -> &wgpu::TextureView {
        (self.resident.as_ref()).map_or(&self.empty, |resident| &resident.view)
    }

    /// Upload the table of the LUT that `recipe` applies from `luts`, unless it is there already.
    ///
    /// # Errors
    ///
    /// Fails when the table does not fit the GPU `budget` or the device cannot create it.
    pub(crate) fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        luts: &LutSet,
        recipe: &EditRecipe,
        budget: MemoryBudget,
    ) -> Result<(), GpuPreviewError> {
        let (Some((lut, _)), Some(look)) = (luts.active(recipe), &recipe.lut) else {
            return Ok(());
        };
        if (self.resident.as_ref())
            .is_some_and(|resident| resident.content_hash == look.content_hash)
        {
            return Ok(());
        }
        // Release the old table first: the budget must not have to fit both.
        self.resident = None;
        let texels = (lut.size() as u64).pow(3) * u64::from(TEXEL_BYTES);
        // The texture and its upload staging.
        let memory = Reservation::try_new(2 * texels, budget)?;
        let scopes = ErrorScopes::push(device);
        let view = upload(device, queue, lut);
        if let Some(error) = scopes.finish() {
            return Err(GpuPreviewError::Unsupported {
                reason: format!("the LUT could not be uploaded: {error}"),
            });
        }
        self.resident = Some(ResidentTable {
            content_hash: look.content_hash.clone(),
            view,
            _memory: memory,
        });
        Ok(())
    }
}

fn upload(device: &wgpu::Device, queue: &wgpu::Queue, lut: &CubeLut) -> wgpu::TextureView {
    let size = lut.size() as u32;
    let texture = create_texture(device, size);
    let texels: Vec<[f32; 4]> = (lut.table().iter())
        .map(|&[red, green, blue]| [red, green, blue, 1.0])
        .collect();
    queue.write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(&texels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size * TEXEL_BYTES),
            rows_per_image: Some(size),
        },
        texture.size(),
    );
    texture.create_view(&Default::default())
}

fn create_texture(device: &wgpu::Device, size: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rohditor 3D LUT"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: size,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

#[cfg(test)]
pub(crate) mod test_luts;

#[cfg(test)]
mod tests;
