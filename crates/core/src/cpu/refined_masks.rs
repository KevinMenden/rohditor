//! Edge refinement of mask layers (see `rohditor_mask::refine_alpha`) inside the adjustment stage.
//!
//! The mask crate evaluates alpha one row at a time, but the guided filter needs a whole plane.
//! For a layer with active refinement this module evaluates the layer's alpha for the full frame
//! (at full opacity, so the opacity slider never recomputes it), refines it against the luminance
//! of the image as it enters the adjustment stage, and hands the plane back to the layer's
//! [`PreparedMask`], which reads it row by row from then on.
//!
//! The guide is the image *before* the global exposure and base rendering, so it does not move
//! with the sliders. Only a layer with range components is evaluated on the reference those
//! sliders do change; its plane is rebuilt on every render instead of being cached.
//!
//! # Cache
//!
//! Refining is far more expensive than the rest of the stage, so a [`RefinedMaskCache`] kept next
//! to the developed base keeps the planes between renders. A plane is keyed by what it depends
//! on: the frame size, the layer's components and its refinement. Moving any adjustment slider,
//! the layer's opacity or another layer re-uses it. The base image never changes under a cache
//! (a new base brings a new, empty one), so the image is not part of the key. After each
//! preparation the cache drops the planes the recipe no longer uses, so it holds at most one
//! plane per refined layer.

use std::cell::{OnceCell, RefCell};
use std::sync::{Arc, Mutex, PoisonError};

use rayon::prelude::*;
use rohditor_color::rec2020_encoded_luminance;
use rohditor_edit::{EdgeRefinement, EditRecipe, MaskComponent, MaskLayer};
use rohditor_image::{LinearRgbImage, allocate_zeroed_f32};
use rohditor_mask::{PreparedMask, REFINE_SCRATCH_PLANES, refine_alpha};

use super::ReferenceChain;
use super::range_reference::ReferenceRows;
use crate::{CancellationToken, PipelineError};

/// What a refined plane depends on.
#[derive(Debug, Clone, PartialEq)]
struct RefineKey {
    width: usize,
    height: usize,
    components: Vec<MaskComponent>,
    refine: EdgeRefinement,
}

/// One refined plane and what it was made from.
type CachedPlane = (RefineKey, Arc<[f32]>);

/// Refined mask planes of one developed base, shared by its clones.
#[derive(Debug, Clone, Default)]
pub(crate) struct RefinedMaskCache(Arc<Mutex<Vec<CachedPlane>>>);

impl RefinedMaskCache {
    fn get(&self, key: &RefineKey) -> Option<Arc<[f32]>> {
        let planes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        planes
            .iter()
            .find(|(cached, _)| cached == key)
            .map(|(_, plane)| Arc::clone(plane))
    }

    fn insert(&self, key: RefineKey, plane: Arc<[f32]>) {
        let mut planes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        planes.push((key, plane));
    }

    /// Drops every plane not listed in `used`.
    fn retain(&self, used: &[RefineKey]) {
        let mut planes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        planes.retain(|(key, _)| used.contains(key));
    }

    #[cfg(test)]
    pub(super) fn planes(&self) -> Vec<Arc<[f32]>> {
        let planes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        planes.iter().map(|(_, plane)| Arc::clone(plane)).collect()
    }

    /// Bytes of the cached planes.
    pub(crate) fn bytes(&self) -> usize {
        let planes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        planes
            .iter()
            .map(|(_, plane)| std::mem::size_of_val(&**plane))
            .sum()
    }

    /// Whether preparing `recipe` at `width` x `height` will need to compute any refined mask
    /// plane not already held in this cache. Layers with range components are never cached.
    pub(crate) fn needs_refinement(
        &self,
        recipe: &EditRecipe,
        width: usize,
        height: usize,
    ) -> bool {
        let planes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        recipe
            .local
            .layers
            .iter()
            .filter(|layer| layer.is_active() && layer.refine.is_active())
            .any(|layer| {
                if layer.components.iter().any(|component| {
                    matches!(
                        component.shape,
                        rohditor_edit::MaskShape::Luminance(_) | rohditor_edit::MaskShape::Color(_)
                    )
                }) {
                    return true;
                }
                let key = RefineKey {
                    width,
                    height,
                    components: layer.components.clone(),
                    refine: layer.refine,
                };
                !planes.iter().any(|(cached, _)| cached == &key)
            })
    }
}

/// The image and cache one preparation of the adjustment stage refines its layers against.
pub(crate) struct RefineSource<'a> {
    image: &'a LinearRgbImage<f32>,
    recipe: &'a EditRecipe,
    cache: &'a RefinedMaskCache,
    cancellation: &'a CancellationToken,
    /// Luminance of `image`, measured when the first layer needs it.
    guide: OnceCell<Vec<f32>>,
    /// Built when the first layer with range components needs it.
    chain: OnceCell<ReferenceChain>,
    /// Keys of the layers prepared so far, for [`Self::finish`].
    used: RefCell<Vec<RefineKey>>,
}

impl<'a> RefineSource<'a> {
    pub(crate) fn new(
        image: &'a LinearRgbImage<f32>,
        recipe: &'a EditRecipe,
        cache: &'a RefinedMaskCache,
        cancellation: &'a CancellationToken,
    ) -> Self {
        Self {
            image,
            recipe,
            cache,
            cancellation,
            guide: OnceCell::new(),
            chain: OnceCell::new(),
            used: RefCell::new(Vec::new()),
        }
    }

    pub(crate) fn matches_frame(&self, width: usize, height: usize) -> bool {
        self.image.width() == width && self.image.height() == height
    }

    /// `mask` (prepared from `layer`) reading the layer's refined alpha, from the cache when it
    /// is there.
    pub(crate) fn refine(
        &self,
        layer: &MaskLayer,
        mask: PreparedMask,
    ) -> Result<PreparedMask, PipelineError> {
        let key = (!mask.reference_needs().any()).then(|| RefineKey {
            width: self.image.width(),
            height: self.image.height(),
            components: layer.components.clone(),
            refine: layer.refine,
        });
        if let Some(plane) = key.as_ref().and_then(|key| self.cache.get(key)) {
            self.used.borrow_mut().extend(key);
            return Ok(mask.with_refined(plane));
        }
        let plane: Arc<[f32]> = self.compute(layer, &mask)?.into();
        if let Some(key) = key {
            self.cache.insert(key.clone(), Arc::clone(&plane));
            self.used.borrow_mut().push(key);
        }
        Ok(mask.with_refined(plane))
    }

    /// Drops the cached planes this preparation did not use.
    pub(crate) fn finish(&self) {
        self.cache.retain(&self.used.borrow());
    }

    fn compute(&self, layer: &MaskLayer, mask: &PreparedMask) -> Result<Vec<f32>, PipelineError> {
        let (width, height) = (self.image.width(), self.image.height());
        // The image holds three times this many samples, so the product cannot overflow.
        let elements = width * height;
        let alpha = self.evaluate(&mask.clone().with_opacity(1.0), elements)?;
        self.cancellation.checkpoint()?;
        let guide = match self.guide.get() {
            Some(guide) => guide,
            None => {
                let guide = self.measure_guide(elements)?;
                self.guide.get_or_init(|| guide)
            }
        };
        self.cancellation.checkpoint()?;
        Ok(refine_alpha(
            &alpha,
            guide,
            rohditor_mask::MaskFrame { width, height },
            &layer.refine,
        ))
    }

    /// The layer's alpha at full opacity over the whole frame.
    fn evaluate(&self, mask: &PreparedMask, elements: usize) -> Result<Vec<f32>, PipelineError> {
        let (width, row_samples) = (self.image.width(), self.image.width() * 3);
        let needs = mask.reference_needs();
        let chain = needs
            .any()
            .then(|| self.chain.get_or_init(|| ReferenceChain::new(self.recipe)));
        let mut alpha = allocate_zeroed_f32(elements)?;
        alpha
            .par_chunks_exact_mut(width)
            .zip(self.image.data().par_chunks(self.image.row_stride()))
            .enumerate()
            .try_for_each_init(
                ReferenceRows::default,
                |reference, (y, (out, row))| -> Result<(), PipelineError> {
                    self.cancellation.checkpoint()?;
                    if let Some(chain) = chain {
                        reference.measure(needs, &row[..row_samples], |pixel| chain.apply(pixel));
                    }
                    mask.evaluate_row(y, 0..width, reference.row(), out);
                    // NaN would spread through the filter's windows.
                    out.iter_mut()
                        .filter(|a| !a.is_finite())
                        .for_each(|a| *a = 0.0);
                    Ok(())
                },
            )?;
        Ok(alpha)
    }

    fn measure_guide(&self, elements: usize) -> Result<Vec<f32>, PipelineError> {
        let (width, row_samples) = (self.image.width(), self.image.width() * 3);
        let mut guide = allocate_zeroed_f32(elements)?;
        guide
            .par_chunks_exact_mut(width)
            .zip(self.image.data().par_chunks(self.image.row_stride()))
            .for_each(|(out, row)| {
                for (out, pixel) in out.iter_mut().zip(row[..row_samples].as_chunks::<3>().0) {
                    let luminance = rec2020_encoded_luminance(*pixel);
                    *out = if luminance.is_nan() { 0.0 } else { luminance };
                }
            });
        Ok(guide)
    }
}

/// Bytes that refining `recipe`'s layers needs at once on a `width` x `height` frame, on top of
/// the image. Zero without an active refinement.
pub(crate) fn refine_peak_bytes(recipe: &EditRecipe, width: usize, height: usize) -> usize {
    let refined = recipe
        .local
        .layers
        .iter()
        .any(|layer| layer.is_active() && layer.refine.is_active());
    if refined {
        refine_layer_peak_bytes(width, height)
    } else {
        0
    }
}

/// Bytes that refining one layer needs at once on a `width` x `height` frame, on top of the
/// image: the guide, the evaluated alpha, the filter's planes and the plane that stays.
pub(crate) fn refine_layer_peak_bytes(width: usize, height: usize) -> usize {
    let plane = width
        .saturating_mul(height)
        .saturating_mul(size_of::<f32>());
    // Planes kept from earlier layers are counted by `LocalStage::bytes`; this is one layer's
    // transient peak.
    plane.saturating_mul(2 + REFINE_SCRATCH_PLANES)
}
