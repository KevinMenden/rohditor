use rohditor_edit::{GeometryAdjustments, NormalizedCropRect};
use rohditor_image::{Homography, Orientation, OrientationMap, WholePixelMap, resample};
use rohditor_raw::RawFileInfo;

use crate::{PipelineError, RawCropPolicy, raw_crop_dimensions};

/// Integer crop edges in the fully oriented developed canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedCropRect {
    pub left: usize,
    pub top: usize,
    pub right: usize,
    pub bottom: usize,
}

impl ResolvedCropRect {
    #[must_use]
    pub const fn width(self) -> usize {
        self.right - self.left
    }

    #[must_use]
    pub const fn height(self) -> usize {
        self.bottom - self.top
    }
}

/// CPU-reference mapping from a cropped output pixel to the developed frame it shows. Crop
/// edges are resolved once here and composed with the orientation into one homography
/// ([`Self::to_developed`]), the single geometry seam that CPU and GPU paths sample through.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputGeometry {
    orientation: OrientationMap,
    crop: ResolvedCropRect,
    to_developed: Homography,
    /// `to_developed` in integers while it maps pixel centres to pixel centres (orientation
    /// and crop always do): the per-pixel fast path, a plain gather.
    whole_pixels: Option<WholePixelMap>,
}

impl OutputGeometry {
    /// Resolve an optional normalized crop after EXIF/user orientation.
    pub fn new(
        source_width: usize,
        source_height: usize,
        orientation: Orientation,
        crop: Option<NormalizedCropRect>,
    ) -> Result<Self, PipelineError> {
        let orientation = OrientationMap::new(source_width, source_height, orientation)?;
        let (width, height) = orientation.output_dimensions();
        let crop = match crop {
            None => ResolvedCropRect {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            },
            Some(crop) => {
                validate_normalized_crop(crop)?;
                let resolved = ResolvedCropRect {
                    left: resolve_edge(crop.left, width),
                    top: resolve_edge(crop.top, height),
                    right: resolve_edge(crop.right, width),
                    bottom: resolve_edge(crop.bottom, height),
                };
                if resolved.left >= resolved.right || resolved.top >= resolved.bottom {
                    return Err(PipelineError::InvalidRecipe {
                        field: "geometry.crop",
                        reason: format!(
                            "resolves below one pixel on the oriented {width}x{height} canvas"
                        ),
                    });
                }
                resolved
            }
        };
        let to_developed = Homography::translation(crop.left as f64, crop.top as f64)
            .followed_by(Homography::of_orientation(orientation));
        Ok(Self {
            orientation,
            crop,
            to_developed,
            whole_pixels: to_developed.as_whole_pixel_map(),
        })
    }

    /// The geometry of a photo at its full size.
    ///
    /// The developed frame is not the RAW's full sensor size: masked borders are cut off, which
    /// changes the aspect and with it every long-edge length.
    pub fn of_photo(
        info: &RawFileInfo,
        policy: RawCropPolicy,
        adjustments: &GeometryAdjustments,
    ) -> Result<Self, PipelineError> {
        let developed = raw_crop_dimensions(info, policy)?;
        Self::adjusted(developed, info.orientation, adjustments)
    }

    /// The geometry of a developed frame with the user's adjustments, which may override the
    /// orientation of the source.
    pub fn adjusted(
        (width, height): (usize, usize),
        source_orientation: Orientation,
        adjustments: &GeometryAdjustments,
    ) -> Result<Self, PipelineError> {
        let orientation = adjustments
            .orientation_override
            .unwrap_or(source_orientation);
        Self::new(width, height, orientation, adjustments.crop)
    }

    #[must_use]
    pub const fn full_dimensions(self) -> (usize, usize) {
        self.orientation.output_dimensions()
    }

    #[must_use]
    pub const fn crop(self) -> ResolvedCropRect {
        self.crop
    }

    #[must_use]
    pub const fn output_dimensions(self) -> (usize, usize) {
        (self.crop.width(), self.crop.height())
    }

    /// The map from an output pixel centre to the developed-frame point it shows, both in
    /// pixel-centre coordinates. Orientation and crop make it an exact integer map today.
    #[must_use]
    pub const fn to_developed(self) -> Homography {
        self.to_developed
    }

    /// The developed-frame point (pixel-centre coordinates) that output pixel
    /// `(output_x, output_y)` shows.
    #[inline(always)]
    #[must_use]
    pub fn developed_point(self, output_x: usize, output_y: usize) -> (f64, f64) {
        self.to_developed.apply((output_x as f64, output_y as f64))
    }

    /// The developed pixel nearest to the point output pixel `(output_x, output_y)` shows.
    /// For per-pixel data that is not interpolated, such as mask coverage.
    #[inline(always)]
    #[must_use]
    pub fn developed_pixel(self, output_x: usize, output_y: usize) -> (usize, usize) {
        if let Some(map) = self.whole_pixels {
            // The crop lies inside the oriented canvas, so in-range output stays in the frame.
            let (x, y) = map.apply(output_x, output_y);
            return (x as usize, y as usize);
        }
        let (width, height) = self.developed_dimensions();
        resample::nearest_pixel(self.developed_point(output_x, output_y), width, height)
    }

    /// Sample an interleaved RGB developed-frame buffer (`row_stride` floats per row) for
    /// output pixel `(output_x, output_y)`: Catmull-Rom in linear light, and the pixel itself
    /// wherever the map lands on a pixel centre, which orientation and crop always do.
    #[inline(always)]
    #[must_use]
    pub fn sample_rgb(
        self,
        data: &[f32],
        row_stride: usize,
        output_x: usize,
        output_y: usize,
    ) -> [f32; 3] {
        if self.whole_pixels.is_some() {
            let (x, y) = self.developed_pixel(output_x, output_y);
            let start = y * row_stride + x * 3;
            return [data[start], data[start + 1], data[start + 2]];
        }
        let (width, height) = self.developed_dimensions();
        resample::sample_rgb(
            data,
            row_stride,
            width,
            height,
            self.developed_point(output_x, output_y),
        )
    }

    /// The cropped output coordinate of an in-bounds developed-frame pixel, or `None` when the
    /// crop leaves it out. Inverse of [`Self::source_coordinate_in_bounds`].
    #[must_use]
    pub fn output_coordinate(self, source_x: usize, source_y: usize) -> Option<(usize, usize)> {
        let (full_width, full_height) = self.full_dimensions();
        // The inverse orientation maps the developed frame (its output) to the oriented canvas
        // (its source).
        let inverse = OrientationMap::new(
            full_width,
            full_height,
            self.orientation.orientation().inverse(),
        )
        .expect("the oriented canvas is not empty");
        let (x, y) = inverse.source_coordinate_in_bounds(source_x, source_y);
        let crop = self.crop;
        (x >= crop.left && x < crop.right && y >= crop.top && y < crop.bottom)
            .then(|| (x - crop.left, y - crop.top))
    }

    /// Size of the developed frame: the image as it enters the adjustment stage, before
    /// orientation and crop. Mask layers live in this frame.
    #[must_use]
    pub const fn developed_dimensions(self) -> (usize, usize) {
        self.orientation.source_dimensions()
    }

    /// Length of the developed frame's long edge in pixels: one long-edge unit (the unit of
    /// mask radii) is this many output pixels, since orientation and crop do not scale.
    #[must_use]
    pub fn developed_long_edge(self) -> f64 {
        let (width, height) = self.developed_dimensions();
        width.max(height) as f64
    }

    /// Normalized position over the displayed (oriented, cropped) image, `0..1` on both axes,
    /// to the normalized position over the developed frame. Continuous, and extends linearly
    /// outside the image so a pointer dragged past an edge still maps to a mask point.
    ///
    /// Goes through [`Self::to_developed`], so it agrees with the renderers at every pixel.
    #[must_use]
    pub fn display_to_developed(self, point: (f64, f64)) -> (f64, f64) {
        let (width, height) = self.output_dimensions();
        let output = to_pixel_centres(point, width, height);
        let developed = self.to_developed.apply(output);
        let (width, height) = self.developed_dimensions();
        to_normalized(developed, width, height)
    }

    /// Inverse of [`Self::display_to_developed`].
    #[must_use]
    pub fn developed_to_display(self, point: (f64, f64)) -> (f64, f64) {
        let (width, height) = self.developed_dimensions();
        let developed = to_pixel_centres(point, width, height);
        let output = self
            .to_developed
            .inverse()
            .expect("orientation and crop are invertible")
            .apply(developed);
        let (width, height) = self.output_dimensions();
        to_normalized(output, width, height)
    }
}

/// Normalized `0..1` image coordinates to pixel-centre coordinates.
fn to_pixel_centres(point: (f64, f64), width: usize, height: usize) -> (f64, f64) {
    (point.0 * width as f64 - 0.5, point.1 * height as f64 - 0.5)
}

/// Inverse of [`to_pixel_centres`].
fn to_normalized(point: (f64, f64), width: usize, height: usize) -> (f64, f64) {
    (
        (point.0 + 0.5) / width as f64,
        (point.1 + 0.5) / height as f64,
    )
}

fn validate_normalized_crop(crop: NormalizedCropRect) -> Result<(), PipelineError> {
    let valid_edges = [crop.left, crop.top, crop.right, crop.bottom]
        .into_iter()
        .all(|edge| edge.is_finite() && (0.0..=1.0).contains(&edge));
    if valid_edges && crop.left < crop.right && crop.top < crop.bottom {
        Ok(())
    } else {
        Err(PipelineError::InvalidRecipe {
            field: "geometry.crop",
            reason: "must use finite ordered edges within 0.0..=1.0".to_owned(),
        })
    }
}

fn resolve_edge(normalized: f64, dimension: usize) -> usize {
    // Recipe validation has already guaranteed finite normalized input. The
    // explicit clamp keeps this boundary safe for direct core callers too.
    (normalized.mul_add(dimension as f64, 0.0).round()).clamp(0.0, dimension as f64) as usize
}

#[cfg(test)]
mod tests {
    use rohditor_edit::{GeometryAdjustments, NormalizedCropRect};
    use rohditor_image::{Orientation, OrientationMap};

    use super::{OutputGeometry, ResolvedCropRect};

    #[test]
    fn adjusted_geometry_follows_the_orientation_override_and_the_crop() {
        let dimensions = |adjustments: &GeometryAdjustments| {
            OutputGeometry::adjusted((600, 400), Orientation::Normal, adjustments)
                .expect("geometry")
                .output_dimensions()
        };
        let mut adjustments = GeometryAdjustments::default();
        assert_eq!(dimensions(&adjustments), (600, 400));
        adjustments.orientation_override = Some(Orientation::Rotate90);
        assert_eq!(dimensions(&adjustments), (400, 600));
        adjustments.crop = Some(NormalizedCropRect {
            left: 0.0,
            top: 0.0,
            right: 0.5,
            bottom: 1.0,
        });
        assert_eq!(dimensions(&adjustments), (200, 600));
    }

    #[test]
    fn crop_resolves_edges_in_oriented_canvas_before_mapping_to_source() {
        let geometry = OutputGeometry::new(
            3,
            5,
            Orientation::Rotate90,
            Some(NormalizedCropRect {
                left: 0.2,
                top: 0.0,
                right: 0.8,
                bottom: 1.0,
            }),
        )
        .expect("valid crop");
        assert_eq!(geometry.full_dimensions(), (5, 3));
        assert_eq!(
            geometry.crop(),
            ResolvedCropRect {
                left: 1,
                top: 0,
                right: 4,
                bottom: 3,
            }
        );
        assert_eq!(geometry.output_dimensions(), (3, 3));
        assert_eq!(geometry.developed_pixel(0, 0), (0, 3));
    }

    const ORIENTATIONS: [Orientation; 9] = [
        Orientation::Normal,
        Orientation::HorizontalFlip,
        Orientation::Rotate180,
        Orientation::VerticalFlip,
        Orientation::Transpose,
        Orientation::Rotate90,
        Orientation::Transverse,
        Orientation::Rotate270,
        Orientation::Unknown,
    ];

    /// A developed frame that is neither square nor symmetric under any orientation, with an
    /// off-centre crop, so a wrong axis, flip or crop offset cannot go unnoticed.
    fn cropped_geometry(orientation: Orientation) -> OutputGeometry {
        OutputGeometry::new(
            11,
            7,
            orientation,
            Some(NormalizedCropRect {
                left: 0.2,
                top: 0.1,
                right: 0.9,
                bottom: 0.7,
            }),
        )
        .expect("valid crop")
    }

    #[test]
    fn sampling_through_the_homography_is_bit_identical_to_the_integer_gather() {
        // Values with every kind of bit pattern a developed frame can hold, so any
        // interpolation (even weights of exactly 0 and 1) would show: tiny, negative, huge.
        let data: Vec<f32> = (0..11 * 7 * 3)
            .map(|i| (i as f32 * 0.37).sin() * 10.0_f32.powi(i % 9 - 4))
            .collect();
        for orientation in ORIENTATIONS {
            let geometry = cropped_geometry(orientation);
            let map = OrientationMap::new(11, 7, orientation).expect("valid map");
            let crop = geometry.crop();
            let (width, height) = geometry.output_dimensions();
            for y in 0..height {
                for x in 0..width {
                    let (sx, sy) = map.source_coordinate_in_bounds(crop.left + x, crop.top + y);
                    let start = sy * 33 + sx * 3;
                    let gathered = [data[start], data[start + 1], data[start + 2]];
                    let sampled = geometry.sample_rgb(&data, 33, x, y);
                    assert_eq!(
                        sampled.map(f32::to_bits),
                        gathered.map(f32::to_bits),
                        "{orientation} at ({x}, {y})"
                    );
                    assert_eq!(geometry.developed_pixel(x, y), (sx, sy));
                }
            }
        }
    }

    #[test]
    fn display_to_developed_agrees_with_the_pixel_mapping_for_every_orientation() {
        for orientation in ORIENTATIONS {
            let geometry = cropped_geometry(orientation);
            let (width, height) = geometry.output_dimensions();
            let (developed_width, developed_height) = geometry.developed_dimensions();
            for y in 0..height {
                for x in 0..width {
                    let (source_x, source_y) = geometry.developed_pixel(x, y);
                    let developed = geometry.display_to_developed((
                        (x as f64 + 0.5) / width as f64,
                        (y as f64 + 0.5) / height as f64,
                    ));
                    // The centre of the source pixel in normalized developed coordinates.
                    let expected = (
                        (source_x as f64 + 0.5) / developed_width as f64,
                        (source_y as f64 + 0.5) / developed_height as f64,
                    );
                    assert!(
                        (developed.0 - expected.0).abs() < 1e-12
                            && (developed.1 - expected.1).abs() < 1e-12,
                        "{orientation} at ({x}, {y}): got {developed:?}, want {expected:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn display_and_developed_round_trip_including_outside_the_image() {
        for orientation in ORIENTATIONS {
            let geometry = cropped_geometry(orientation);
            for point in [(0.0, 0.0), (0.3, 0.9), (1.0, 1.0), (-0.5, 1.4), (1.8, -0.7)] {
                let back = geometry.developed_to_display(geometry.display_to_developed(point));
                assert!(
                    (back.0 - point.0).abs() < 1e-12 && (back.1 - point.1).abs() < 1e-12,
                    "{orientation}: {point:?} came back as {back:?}"
                );
            }
        }
    }

    #[test]
    fn the_displayed_corners_map_to_the_crop_corners_of_the_developed_frame() {
        // Rotate90 on a 3x5 source: the oriented canvas is 5x3 and the crop keeps columns
        // 1..4. Display (0, 0) is the top-left corner of oriented pixel (1, 0), which is source
        // pixel (0, 3) (see `crop_resolves_edges_in_oriented_canvas_before_mapping_to_source`);
        // that corner is the source pixel's bottom-left one, at x = 0, y = 4/5.
        let geometry = OutputGeometry::new(
            3,
            5,
            Orientation::Rotate90,
            Some(NormalizedCropRect {
                left: 0.2,
                top: 0.0,
                right: 0.8,
                bottom: 1.0,
            }),
        )
        .expect("valid crop");
        let corner = geometry.display_to_developed((0.0, 0.0));
        assert!((corner.0 - 0.0).abs() < 1e-12 && (corner.1 - 4.0 / 5.0).abs() < 1e-12);
        let opposite = geometry.display_to_developed((1.0, 1.0));
        assert!((opposite.0 - 1.0).abs() < 1e-12 && (opposite.1 - 1.0 / 5.0).abs() < 1e-12);
    }

    #[test]
    fn the_long_edge_is_the_developed_frames_regardless_of_orientation() {
        for orientation in ORIENTATIONS {
            let geometry = cropped_geometry(orientation);
            assert_eq!(geometry.developed_dimensions(), (11, 7));
            assert!((geometry.developed_long_edge() - 11.0).abs() < f64::EPSILON);
        }
    }

    #[test]
    fn output_coordinate_inverts_the_source_mapping_for_every_orientation() {
        for orientation in ORIENTATIONS {
            let geometry = cropped_geometry(orientation);
            let (width, height) = geometry.output_dimensions();
            let mut inside = 0;
            for y in 0..height {
                for x in 0..width {
                    let (sx, sy) = geometry.source_coordinate_in_bounds(x, y);
                    assert_eq!(
                        geometry.output_coordinate(sx, sy),
                        Some((x, y)),
                        "{orientation:?}"
                    );
                }
            }
            let (developed_width, developed_height) = geometry.developed_dimensions();
            for sy in 0..developed_height {
                for sx in 0..developed_width {
                    inside += usize::from(geometry.output_coordinate(sx, sy).is_some());
                }
            }
            assert_eq!(inside, width * height, "{orientation:?}");
        }
    }

    #[test]
    fn tiny_crop_that_rounds_to_no_pixel_is_rejected() {
        let error = OutputGeometry::new(
            3,
            3,
            Orientation::Normal,
            Some(NormalizedCropRect {
                left: 0.01,
                top: 0.01,
                right: 0.02,
                bottom: 0.02,
            }),
        );
        assert!(error.is_err());
    }

    #[test]
    fn direct_geometry_call_rejects_invalid_normalized_edges() {
        let error = OutputGeometry::new(
            3,
            3,
            Orientation::Normal,
            Some(NormalizedCropRect {
                left: f64::NAN,
                top: 0.0,
                right: 1.0,
                bottom: 1.0,
            }),
        );
        assert!(error.is_err());
    }
}
