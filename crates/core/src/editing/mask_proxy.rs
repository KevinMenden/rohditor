//! The small image a segmentation model sees, and the way its answer becomes a raster mask.
//!
//! Both directions live in this one module so they cannot drift apart:
//!
//! * [`render_mask_proxy`] turns the developed frame (a preview base) into an upright, neutral,
//!   sRGB picture of at most `long_edge` pixels. The model needs an upright photo (for sky,
//!   "up" matters), and the proxy never depends on the recipe's edits, crop or orientation
//!   override, so the same photo always gives the same proxy and a cached mask stays valid.
//! * [`MaskProxy::raster_mask`] maps the model's per-proxy-pixel answer back into the
//!   *developed frame* orientation, which is where a [`RasterMask`] lives, as an exact pixel
//!   permutation: nothing is resampled.
//! * [`MaskProxy::prompt_point`] maps a point of the developed frame (a click of object
//!   selection) onto the proxy, the other way.

use std::sync::Arc;

use rohditor_edit::{AiMaskKind, EditRecipe, RasterMask};
use rohditor_image::{DisplayRgbImage, LinearRgbImage, Orientation, OrientationMap};
use rohditor_neural::MaskMap;

use crate::cpu::apply_adjustments;
use crate::resample::{AreaReductionPlan, resize_area_borrowed_cancellable};
use crate::{CancellationToken, OutputPolicy, PipelineError, render_display_srgb8};

/// Alpha values from here on count as selected when judging whether a mask found anything.
const SELECTED_ALPHA: u8 = 128;
/// A mask that selects less than this share (per mille) of the frame found nothing: "no subject".
const EMPTY_SHARE_PER_MILLE: usize = 1;

/// A neutral, upright render of the developed frame for a segmentation model.
#[derive(Debug, Clone)]
pub struct MaskProxy {
    /// sRGB, as the models were trained on, with the source orientation applied.
    ///
    /// Shared, so a segmentation request can hold it without copying the pixels.
    pub image: Arc<DisplayRgbImage<u8>>,
    /// The orientation that was applied to turn the developed frame into `image`.
    orientation: Orientation,
    /// Size of the developed frame this proxy was reduced to, before orientation. A raster mask
    /// made from this proxy has this size.
    developed: (usize, usize),
}

/// Renders the proxy of `base`, the linear image as it enters the adjustment stage.
///
/// The frame is reduced by area to at most `long_edge` pixels on its long edge (never enlarged),
/// given neutral adjustments (the default recipe), converted to sRGB and rotated by
/// `source_orientation` only. The base already carries the recipe's white balance and raw
/// settings; everything after that stage is ignored.
///
/// # Errors
/// [`PipelineError::Cancelled`] when `cancellation` fires, or an allocation or dimension error.
pub fn render_mask_proxy(
    base: &LinearRgbImage<f32>,
    source_orientation: Orientation,
    long_edge: usize,
    cancellation: &CancellationToken,
) -> Result<MaskProxy, PipelineError> {
    let mut reduced = reduce_base(base, long_edge, cancellation)?;
    cancellation.checkpoint()?;
    apply_adjustments(&mut reduced, &EditRecipe::default())?;
    cancellation.checkpoint()?;
    let image = render_display_srgb8(&reduced, source_orientation, OutputPolicy::ClipToSrgb)?;
    Ok(MaskProxy {
        image: Arc::new(image),
        orientation: source_orientation,
        developed: (reduced.width(), reduced.height()),
    })
}

/// `base` reduced by area to at most `long_edge` pixels on its long edge, never enlarged.
pub(super) fn reduce_base(
    base: &LinearRgbImage<f32>,
    long_edge: usize,
    cancellation: &CancellationToken,
) -> Result<LinearRgbImage<f32>, PipelineError> {
    let (width, height) = proxy_size((base.width(), base.height()), long_edge);
    let plan = AreaReductionPlan::new(base.width(), base.height(), width, height)?;
    resize_area_borrowed_cancellable(base, &plan, cancellation)
}

/// The size `frame` is reduced to for a proxy with `long_edge` on its long side: the same aspect
/// ratio, at least one pixel per side, and never larger than the frame.
fn proxy_size((width, height): (usize, usize), long_edge: usize) -> (usize, usize) {
    let long = width.max(height);
    if long <= long_edge.max(1) {
        return (width, height);
    }
    let scale = long_edge.max(1) as f64 / long as f64;
    let reduced = |side: usize| ((side as f64 * scale).round() as usize).clamp(1, side);
    (reduced(width), reduced(height))
}

impl MaskProxy {
    /// Maps a model's answer for [`Self::image`] to a raster mask over the developed frame,
    /// marked as made by `kind`.
    ///
    /// Values are quantized to `round(value * 255)` and clamped to `0..=255`.
    ///
    /// # Errors
    /// [`PipelineError::InvalidDimensions`] when `map` is not the size of the proxy.
    pub fn raster_mask(
        &self,
        map: &MaskMap,
        kind: AiMaskKind,
    ) -> Result<RasterMask, PipelineError> {
        let (width, height) = (self.image.width(), self.image.height());
        if (map.width(), map.height()) != (width, height) {
            return Err(PipelineError::InvalidDimensions {
                width: map.width(),
                height: map.height(),
                row_stride: 0,
                reason: format!("the mask must have the size of its {width}x{height} proxy"),
            });
        }
        let orientation =
            OrientationMap::new(self.developed.0, self.developed.1, self.orientation)?;
        let mut alpha = vec![0_u8; self.developed.0 * self.developed.1];
        // Scatter each proxy pixel to the developed pixel it was rotated from: a permutation.
        for (index, &value) in map.data().iter().enumerate() {
            let (source_x, source_y) =
                orientation.source_coordinate_in_bounds(index % width, index / width);
            alpha[source_y * self.developed.0 + source_x] = quantize(value);
        }
        Ok(
            RasterMask::new(self.developed.0 as u32, self.developed.1 as u32, alpha)?
                .with_source(kind),
        )
    }
}

impl MaskProxy {
    /// The point of [`Self::image`] that shows `developed`, a point `0..1` over the developed
    /// frame (as a [`MaskPoint`](rohditor_edit::MaskPoint) stores it), also `0..1` over the
    /// proxy. Points of an interactive segmentation model are given this way.
    #[must_use]
    pub fn prompt_point(&self, developed: (f64, f64)) -> (f64, f64) {
        self.orientation.output_point(developed)
    }
}

fn quantize(value: f32) -> u8 {
    // `as` maps NaN to 0.
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Whether the model found (almost) nothing: fewer than 0.1% of the pixels are selected, at
/// half alpha or more. The UI reports "no subject found" instead of adding an empty layer.
#[must_use]
pub fn is_effectively_empty(mask: &RasterMask) -> bool {
    let selected = mask
        .alpha
        .iter()
        .filter(|&&alpha| alpha >= SELECTED_ALPHA)
        .count();
    selected * 1000 < mask.alpha.len() * EMPTY_SHARE_PER_MILLE
}

#[cfg(test)]
mod tests {
    use rohditor_image::LinearRgbSpace;

    use super::*;

    const ORIENTATIONS: [Orientation; 8] = [
        Orientation::Normal,
        Orientation::HorizontalFlip,
        Orientation::Rotate180,
        Orientation::VerticalFlip,
        Orientation::Transpose,
        Orientation::Rotate90,
        Orientation::Transverse,
        Orientation::Rotate270,
    ];

    fn black_image(width: usize, height: usize) -> LinearRgbImage<f32> {
        LinearRgbImage::new(
            width,
            height,
            width * 3,
            LinearRgbSpace::Rec2020D65,
            vec![0.0; width * height * 3],
        )
        .expect("test image")
    }

    fn render(
        image: &LinearRgbImage<f32>,
        orientation: Orientation,
        long_edge: usize,
    ) -> MaskProxy {
        render_mask_proxy(image, orientation, long_edge, &CancellationToken::new()).expect("proxy")
    }

    /// A proxy for a developed frame of `developed`, without rendering anything.
    fn proxy_of(developed: (usize, usize), orientation: Orientation) -> MaskProxy {
        let (width, height) = OrientationMap::new(developed.0, developed.1, orientation)
            .expect("map")
            .output_dimensions();
        let image = DisplayRgbImage::new(
            width,
            height,
            width * 3,
            rohditor_image::DisplayColorSpace::SRGB,
            vec![0; width * height * 3],
        )
        .expect("image");
        MaskProxy {
            image: Arc::new(image),
            orientation,
            developed,
        }
    }

    fn map_of(width: usize, height: usize, data: Vec<f32>) -> MaskMap {
        MaskMap::new(width, height, data).expect("map")
    }

    #[test]
    fn a_prompt_point_lands_on_the_proxy_pixel_its_raster_comes_back_to() {
        // An 6x4 developed frame stored sideways. A click on developed pixel (4, 1) must select
        // the proxy pixel whose mask value lands on developed pixel (4, 1) again.
        let proxy = proxy_of((6, 4), Orientation::Rotate90);
        let (width, height) = (proxy.image.width(), proxy.image.height());
        let developed = ((4.0 + 0.5) / 6.0, (1.0 + 0.5) / 4.0);
        let (x, y) = proxy.prompt_point(developed);
        let (column, row) = ((x * width as f64) as usize, (y * height as f64) as usize);
        let mut data = vec![0.0; width * height];
        data[row * width + column] = 1.0;
        let raster = proxy
            .raster_mask(&map_of(width, height, data), AiMaskKind::Object)
            .expect("raster");
        let selected: Vec<_> = (raster.alpha.iter().enumerate())
            .filter(|(_, alpha)| **alpha == 255)
            .map(|(index, _)| (index % 6, index / 6))
            .collect();
        assert_eq!(selected, [(4, 1)]);
    }

    #[test]
    fn the_proxy_is_upright_and_keeps_one_bright_pixel_where_the_orientation_says() {
        // 6x4 developed frame, one bright pixel at (4, 1).
        let mut image = black_image(6, 4);
        let stride = image.row_stride();
        let start = stride + 4 * 3;
        let mut data = image.data().to_vec();
        data[start..start + 3].fill(1.0);
        image = LinearRgbImage::new(6, 4, stride, LinearRgbSpace::Rec2020D65, data).expect("image");

        for orientation in ORIENTATIONS {
            let proxy = render(&image, orientation, 1024);
            let map = OrientationMap::new(6, 4, orientation).expect("map");
            let (width, height) = map.output_dimensions();
            assert_eq!((proxy.image.width(), proxy.image.height()), (width, height));
            let bright: Vec<(usize, usize)> = (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .filter(|&(x, y)| proxy.image.data()[y * proxy.image.row_stride() + x * 3] > 128)
                .collect();
            assert_eq!(bright.len(), 1, "{orientation:?}");
            assert_eq!(
                map.source_coordinate_in_bounds(bright[0].0, bright[0].1),
                (4, 1)
            );
        }
        // Spelled out for one: a 90 degree rotation turns 6x4 into 4x6.
        let rotated = render(&image, Orientation::Rotate90, 1024);
        assert_eq!((rotated.image.width(), rotated.image.height()), (4, 6));
    }

    #[test]
    fn the_proxy_is_reduced_to_the_long_edge_and_never_enlarged() {
        assert_eq!(proxy_size((3000, 2000), 1024), (1024, 683));
        assert_eq!(proxy_size((2000, 3000), 1024), (683, 1024));
        assert_eq!(proxy_size((300, 200), 1024), (300, 200));
        assert_eq!(proxy_size((1024, 700), 1024), (1024, 700));
        // A sliver keeps at least one pixel.
        assert_eq!(proxy_size((5000, 2), 1024), (1024, 1));

        let reduced = render(&black_image(30, 20), Orientation::Normal, 10);
        assert_eq!((reduced.image.width(), reduced.image.height()), (10, 7));
        let kept = render(&black_image(30, 20), Orientation::Normal, 1024);
        assert_eq!((kept.image.width(), kept.image.height()), (30, 20));
    }

    #[test]
    fn a_cancelled_render_stops() {
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let result = render_mask_proxy(&black_image(8, 8), Orientation::Normal, 4, &cancellation);
        assert!(matches!(result, Err(PipelineError::Cancelled)));
    }

    #[test]
    fn a_map_returns_to_the_developed_frame_orientation() {
        // A 3x2 developed frame shown rotated by 90 degrees is a 2x3 proxy. Its right column,
        // read top to bottom, is the developed top row, read left to right.
        let proxy = proxy_of((3, 2), Orientation::Rotate90);
        let map = map_of(2, 3, vec![0.0, 0.2, 0.4, 0.6, 0.8, 1.0]);
        let raster = proxy
            .raster_mask(&map, AiMaskKind::Subject)
            .expect("raster");
        assert_eq!((raster.width, raster.height), (3, 2));
        assert_eq!(&*raster.alpha, &[51, 153, 255, 0, 102, 204]);
        assert_eq!(raster.source, Some(AiMaskKind::Subject));
    }

    #[test]
    fn orienting_the_raster_again_reproduces_the_map_for_every_orientation() {
        for orientation in ORIENTATIONS {
            let proxy = proxy_of((3, 2), orientation);
            let (width, height) = (proxy.image.width(), proxy.image.height());
            // Distinct values, all exact in 8 bits.
            let values: Vec<f32> = (0..width * height)
                .map(|i| i as f32 * 40.0 / 255.0)
                .collect();
            let raster = proxy
                .raster_mask(&map_of(width, height, values), AiMaskKind::Sky)
                .expect("raster");
            assert_eq!((raster.width, raster.height), (3, 2));

            let map = OrientationMap::new(3, 2, orientation).expect("map");
            for y in 0..height {
                for x in 0..width {
                    let (source_x, source_y) = map.source_coordinate_in_bounds(x, y);
                    assert_eq!(
                        raster.alpha[source_y * 3 + source_x] as usize,
                        (y * width + x) * 40,
                        "{orientation:?} at ({x}, {y})"
                    );
                }
            }
        }
    }

    #[test]
    fn a_rendered_proxy_maps_back_to_a_valid_raster_within_the_limit() {
        let proxy = render(&black_image(1500, 1000), Orientation::Rotate270, 1024);
        assert_eq!((proxy.image.width(), proxy.image.height()), (683, 1024));
        let map = map_of(683, 1024, vec![0.5; 683 * 1024]);
        let raster = proxy.raster_mask(&map, AiMaskKind::Sky).expect("raster");
        // The raster is in developed (sensor) orientation: wide again.
        assert_eq!((raster.width, raster.height), (1024, 683));
        assert!(raster.alpha.iter().all(|&alpha| alpha == 128));
    }

    #[test]
    fn a_map_of_the_wrong_size_is_refused() {
        let proxy = proxy_of((3, 2), Orientation::Normal);
        let result = proxy.raster_mask(&map_of(2, 3, vec![0.0; 6]), AiMaskKind::Sky);
        assert!(matches!(
            result,
            Err(PipelineError::InvalidDimensions { .. })
        ));
    }

    #[test]
    fn values_are_quantized_to_eight_bits() {
        assert_eq!(quantize(0.0), 0);
        assert_eq!(quantize(1.0), 255);
        assert_eq!(quantize(0.5), 128);
        assert_eq!(quantize(-0.3), 0);
        assert_eq!(quantize(7.0), 255);
        assert_eq!(quantize(f32::NAN), 0);
    }

    #[test]
    fn a_mask_with_almost_nothing_selected_is_empty() {
        let mask_with = |selected: usize| {
            let mut alpha = vec![127_u8; 2000];
            alpha[..selected].fill(128);
            RasterMask::new(50, 40, alpha).expect("mask")
        };
        // 0.1% of 2000 pixels is 2: one selected pixel is empty, two are not.
        assert!(is_effectively_empty(&mask_with(0)));
        assert!(is_effectively_empty(&mask_with(1)));
        assert!(!is_effectively_empty(&mask_with(2)));
        // Pixels just below the threshold do not count.
        let faint = RasterMask::new(50, 40, vec![127; 2000]).expect("mask");
        assert!(is_effectively_empty(&faint));
    }
}
