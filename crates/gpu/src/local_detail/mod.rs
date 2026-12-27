//! The developed copies that mask layers with their own noise reduction, moiré suppression or
//! sharpening blend in (**Local detail**), on the GPU.
//!
//! A source holds its copies next to its own pixels. The shaders address them by their index in
//! [`local_detail_variants`] of the rendered recipe (`masks/local_detail.wgsl`), so a render
//! picks them by the detail work they were made with: a source may hold copies in another order,
//! or ones that the recipe has stopped using.

#[cfg(test)]
mod tests;
#[cfg(test)]
mod timing_tests;

use rohditor_core::{DetailProvenance, local_detail_variants};
use rohditor_edit::{DetailSettings, EditRecipe, MAX_LOCAL_DETAIL_VARIANTS};

use crate::preview::processor::view_entry;
use crate::spatial::source::ResidentCameraPlanes;
use crate::{GpuPreviewError, GpuPreviewSource, GpuSpatialFullSource};

/// Copies a source at full resolution can have. Each binds three textures, and a third copy
/// would exceed the 16 that a shader stage is guaranteed.
pub(crate) const MAX_FULL_RESOLUTION_COPIES: usize = 2;

/// First binding of the copies of a reduced source (`masks/reduced_detail.wgsl`).
const REDUCED_COPY_BINDING: u32 = 12;
/// First binding of the copies of a full-resolution source (`spatial/detail_planes.wgsl`).
const FULL_COPY_BINDING: u32 = 5;

/// The settings a full-resolution source of `recipe` needs a copy for each of.
///
/// # Errors
/// [`GpuPreviewError::UnsupportedEdits`] when there are more than the shaders can bind.
pub fn full_resolution_detail_variants(
    recipe: &EditRecipe,
) -> Result<Vec<DetailSettings>, GpuPreviewError> {
    let variants = local_detail_variants(recipe);
    if variants.len() > MAX_FULL_RESOLUTION_COPIES {
        return Err(GpuPreviewError::UnsupportedEdits {
            reason: format!(
                "more than {MAX_FULL_RESOLUTION_COPIES} different local noise reduction, moiré or \
                 sharpening settings are not available on the GPU at full resolution"
            ),
        });
    }
    Ok(variants)
}

/// The copies among `copies` that `recipe` needs, in the order the shaders index them, or `None`
/// if one is missing. `detail` tells which work a copy was developed with.
fn copies_for_recipe<'a, T>(
    copies: &'a [T],
    recipe: &EditRecipe,
    detail: impl Fn(&T) -> Option<DetailProvenance>,
) -> Option<Vec<&'a T>> {
    local_detail_variants(recipe)
        .into_iter()
        .map(|settings| {
            let work = DetailProvenance::for_settings(settings);
            copies.iter().find(|copy| detail(copy) == work)
        })
        .collect()
}

fn missing_copy() -> GpuPreviewError {
    GpuPreviewError::BaseMismatch {
        reason: "the GPU source lacks a copy with the detail settings of a mask layer".into(),
    }
}

/// A reduced source with the copies one recipe blends in.
#[derive(Clone, Copy)]
pub(crate) struct ReducedImages<'a> {
    pub(crate) source_id: u64,
    base: &'a wgpu::TextureView,
    copies: [Option<&'a wgpu::TextureView>; MAX_LOCAL_DETAIL_VARIANTS],
}

impl<'a> ReducedImages<'a> {
    /// The base camera-native texture view.
    pub(crate) const fn base(&self) -> &'a wgpu::TextureView {
        self.base
    }

    /// The images' bindings in the color group: the source itself, then its copies.
    pub(crate) fn entries(self, empty: &'a EmptyCopies) -> Vec<wgpu::BindGroupEntry<'a>> {
        let copies = (REDUCED_COPY_BINDING..).zip(self.copies);
        std::iter::once(view_entry(0, self.base))
            .chain(
                copies.map(|(binding, view)| view_entry(binding, view.unwrap_or(&empty.texture))),
            )
            .collect()
    }
}

impl GpuPreviewSource {
    /// Free the copies. The source then only serves recipes without local detail.
    pub fn drop_detail_copies(&mut self) {
        self.detail_copies.clear();
    }

    /// Free the copies that `recipe` does not blend in. The source then only serves recipes with
    /// the detail settings of the others.
    pub fn drop_unused_detail_copies(&mut self, recipe: &EditRecipe) {
        let needed = local_detail_variants(recipe);
        self.detail_copies.retain(|copy| {
            let work = copy.description.detail();
            (needed.iter()).any(|settings| DetailProvenance::for_settings(*settings) == work)
        });
    }

    /// Whether the source holds every copy that `recipe` blends in.
    pub(crate) fn has_detail_copies(&self, recipe: &EditRecipe) -> bool {
        copies_for_recipe(&self.detail_copies, recipe, |copy| {
            copy.description.detail()
        })
        .is_some()
    }

    pub(crate) fn images_for(
        &self,
        recipe: &EditRecipe,
    ) -> Result<ReducedImages<'_>, GpuPreviewError> {
        let needed = copies_for_recipe(&self.detail_copies, recipe, |copy| {
            copy.description.detail()
        })
        .ok_or_else(missing_copy)?;
        let mut copies = [None; MAX_LOCAL_DETAIL_VARIANTS];
        for (slot, copy) in copies.iter_mut().zip(needed) {
            *slot = Some(&copy.view);
        }
        Ok(ReducedImages {
            source_id: self.id,
            base: &self.view,
            copies,
        })
    }
}

/// A full-resolution source with the copies one recipe blends in.
#[derive(Clone, Copy)]
pub(crate) struct FullImages<'a> {
    pub(crate) source: &'a GpuSpatialFullSource,
    copies: [Option<&'a ResidentCameraPlanes>; MAX_FULL_RESOLUTION_COPIES],
}

impl<'a> FullImages<'a> {
    /// The copies' bindings in the camera group.
    pub(crate) fn copy_entries(self, empty: &'a EmptyCopies) -> Vec<wgpu::BindGroupEntry<'a>> {
        let views = self
            .copies
            .into_iter()
            .flat_map(|copy| copy.map_or([&empty.planes; 3], ResidentCameraPlanes::storage_views));
        (FULL_COPY_BINDING..)
            .zip(views)
            .map(|(binding, view)| view_entry(binding, view))
            .collect()
    }
}

impl GpuSpatialFullSource {
    /// This source with `copies` of it, each developed with other detail settings
    /// ([`full_resolution_detail_variants`]) but otherwise with the same recipe.
    ///
    /// # Errors
    /// [`GpuPreviewError::BaseMismatch`] when a copy does not have the size, the plane layout or
    /// the optics of this source, which the shaders read all of them with.
    pub fn with_detail_copies(
        mut self,
        copies: Vec<GpuSpatialFullSource>,
    ) -> Result<Self, GpuPreviewError> {
        let same_frame = |copy: &GpuSpatialFullSource| {
            copy.planes.layout.same_tiles(&self.planes.layout)
                && copy.optics_provenance() == self.optics_provenance()
                && copy.description.optics().execution().is_some()
                    == self.description.optics().execution().is_some()
                && copy.working.is_some() == self.working.is_some()
        };
        if !copies.iter().all(same_frame) {
            return Err(GpuPreviewError::BaseMismatch {
                reason: "a local detail copy does not match its full-resolution source".into(),
            });
        }
        self.detail_copies = copies;
        Ok(self)
    }

    /// Whether the source holds every copy that `recipe` blends in.
    pub(crate) fn has_detail_copies(&self, recipe: &EditRecipe) -> bool {
        copies_for_recipe(&self.detail_copies, recipe, |copy| {
            copy.description.detail()
        })
        .is_some()
    }

    pub(crate) fn images_for(
        &self,
        recipe: &EditRecipe,
    ) -> Result<FullImages<'_>, GpuPreviewError> {
        full_resolution_detail_variants(recipe)?;
        let needed = copies_for_recipe(&self.detail_copies, recipe, |copy| {
            copy.description.detail()
        })
        .ok_or_else(missing_copy)?;
        let mut copies = [None; MAX_FULL_RESOLUTION_COPIES];
        for (slot, copy) in copies.iter_mut().zip(needed) {
            *slot = Some(&*copy.planes);
        }
        Ok(FullImages {
            source: self,
            copies,
        })
    }
}

/// What the bindings of copies that a recipe does not use get. The shaders never read it.
pub(crate) struct EmptyCopies {
    texture: wgpu::TextureView,
    planes: wgpu::TextureView,
}

impl EmptyCopies {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("unused local detail copy"),
            size: wgpu::Extent3d::default(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = |dimension| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(dimension),
                ..Default::default()
            })
        };
        Self {
            texture: view(wgpu::TextureViewDimension::D2),
            planes: view(wgpu::TextureViewDimension::D2Array),
        }
    }
}
