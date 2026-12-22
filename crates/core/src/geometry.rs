use rohditor_edit::{
    CROP_TOLERANCE_PIXELS, GeometryAdjustments, Keystone, NormalizedCropRect, TransformedCanvas,
};
use rohditor_image::{Homography, Orientation, OrientationMap, WholePixelMap, resample};
#[cfg(feature = "raw")]
use rohditor_raw::RawFileInfo;

use crate::PipelineError;
#[cfg(feature = "raw")]
use crate::{RawCropPolicy, raw_crop_dimensions};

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
/// edges are resolved once here and composed with the straighten turn, the keystone warp and the
/// orientation into one homography ([`Self::to_developed`]), the single geometry seam that CPU and GPU paths
/// sample through.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputGeometry {
    orientation: OrientationMap,
    crop: ResolvedCropRect,
    to_developed: Homography,
    /// `to_developed` in integers while it maps pixel centres to pixel centres (orientation
    /// and crop always do, a straighten turn does not): the per-pixel fast path, a plain
    /// gather.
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
        Self::straightened(source_width, source_height, orientation, 0.0, crop)
    }

    /// As [`Self::new`], with the oriented photo turned by `straighten_degrees` (clockwise on
    /// screen) around the centre of its canvas.
    pub fn straightened(
        source_width: usize,
        source_height: usize,
        orientation: Orientation,
        straighten_degrees: f64,
        crop: Option<NormalizedCropRect>,
    ) -> Result<Self, PipelineError> {
        Self::transformed(
            (source_width, source_height),
            orientation,
            Keystone::NEUTRAL,
            straighten_degrees,
            crop,
        )
    }

    /// As [`Self::new`], with the oriented photo warped by `keystone` and then turned by
    /// `straighten_degrees` (clockwise on screen) around the centre of its canvas, in which the
    /// crop is drawn. The crop must lie inside the transformed photo, to within
    /// [`CROP_TOLERANCE_PIXELS`]; without one, the whole canvas shows. Any angle and amount is
    /// accepted here; the recipe limits them.
    pub fn transformed(
        (source_width, source_height): (usize, usize),
        orientation: Orientation,
        keystone: Keystone,
        straighten_degrees: f64,
        crop: Option<NormalizedCropRect>,
    ) -> Result<Self, PipelineError> {
        if !straighten_degrees.is_finite() {
            return Err(PipelineError::InvalidRecipe {
                field: "geometry.straighten_degrees",
                reason: "must be finite".to_owned(),
            });
        }
        let (nx, ny) = keystone.normal();
        if !nx.is_finite() || !ny.is_finite() || nx.abs() + ny.abs() >= 1.0 {
            return Err(PipelineError::InvalidRecipe {
                field: "geometry.keystone",
                reason: "must be finite and within -1.0..=1.0".to_owned(),
            });
        }
        let transformed = straighten_degrees != 0.0 || !keystone.is_neutral();
        let orientation = OrientationMap::new(source_width, source_height, orientation)?;
        let (width, height) = orientation.output_dimensions();
        let cropped = crop;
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
        // Without a crop the whole canvas shows, corners and all, as the crop tool draws over.
        let canvas = TransformedCanvas::new((width, height), keystone, straighten_degrees);
        if transformed
            && cropped.is_some()
            && !canvas.contains(crop_of_canvas(crop, width, height), CROP_TOLERANCE_PIXELS)
        {
            return Err(PipelineError::InvalidRecipe {
                field: "geometry.crop",
                reason: "has a corner outside the straightened or keystoned photo".to_owned(),
            });
        }
        // Output pixel → canvas pixel → the point the turn shows there → the oriented pixel the
        // keystone warp shows there → developed.
        let mut to_developed = Homography::translation(crop.left as f64, crop.top as f64);
        let centre = ((width as f64 - 1.0) * 0.5, (height as f64 - 1.0) * 0.5);
        if straighten_degrees != 0.0 {
            to_developed =
                to_developed.followed_by(Homography::rotation_about(centre, -straighten_degrees));
        }
        if !keystone.is_neutral() {
            let unit = width.max(height) as f64 * 0.5;
            to_developed = to_developed.followed_by(unwarp(centre, unit, (nx, ny)));
        }
        let to_developed = to_developed.followed_by(Homography::of_orientation(orientation));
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
    #[cfg(feature = "raw")]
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
        Self::transformed(
            (width, height),
            orientation,
            adjustments.keystone,
            adjustments.straighten_degrees,
            adjustments.crop,
        )
    }

    /// Whether every output pixel shows a whole developed pixel: true for orientation and crop,
    /// false once the photo is straightened or keystoned.
    #[must_use]
    pub const fn is_whole_pixel(self) -> bool {
        self.whole_pixels.is_some()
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
    /// pixel-centre coordinates. Orientation and crop make it an exact integer map, which a
    /// straighten turn makes fractional.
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
    /// crop leaves it out. Inverse of [`Self::developed_pixel`]; with a straighten turn, the
    /// output pixel nearest to where the pixel's centre lands.
    #[must_use]
    pub fn output_coordinate(self, source_x: usize, source_y: usize) -> Option<(usize, usize)> {
        if self.whole_pixels.is_none() {
            let (x, y) = self
                .to_developed
                .inverse()
                .expect("a turn and a keystone warp are invertible")
                .apply((source_x as f64, source_y as f64));
            let (x, y) = (x.round(), y.round());
            let (width, height) = self.output_dimensions();
            return (x >= 0.0 && y >= 0.0 && x < width as f64 && y < height as f64)
                .then_some((x as usize, y as usize));
        }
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
    /// mask radii) is this many output pixels, since orientation, straightening and crop do not
    /// scale.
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
            .expect("orientation, keystone, turn and crop are invertible")
            .apply(developed);
        let (width, height) = self.output_dimensions();
        to_normalized(output, width, height)
    }
}

/// The inverse keystone warp over pixel-centre coordinates of a canvas with this `centre`:
/// points relative to it in units of `unit` pixels are taken to `q / (1 - n·q)`.
fn unwarp(centre: (f64, f64), unit: f64, (nx, ny): (f64, f64)) -> Homography {
    Homography::translation(-centre.0, -centre.1)
        .followed_by(Homography::from_rows([
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [-nx / unit, -ny / unit, 1.0],
        ]))
        .followed_by(Homography::translation(centre.0, centre.1))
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

/// The resolved crop as normalized edges of the oriented canvas.
fn crop_of_canvas(crop: ResolvedCropRect, width: usize, height: usize) -> NormalizedCropRect {
    let (width, height) = (width as f64, height as f64);
    NormalizedCropRect {
        left: crop.left as f64 / width,
        top: crop.top as f64 / height,
        right: crop.right as f64 / width,
        bottom: crop.bottom as f64 / height,
    }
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
    use rohditor_edit::{GeometryAdjustments, Keystone, NormalizedCropRect, TransformedCanvas};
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
                    let (sx, sy) = geometry.developed_pixel(x, y);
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

    /// A 7×5 checker of distinct values, so that every pixel can be told apart.
    fn checker() -> Vec<f32> {
        (0..7 * 5 * 3)
            .map(|i| ((i / 3) % 2) as f32 + (i as f32) * 0.01)
            .collect()
    }

    #[test]
    fn straightening_by_a_quarter_turn_matches_the_quarter_turn_orientation() {
        // Turned by 90° in its 7×5 canvas, the photo is 5 wide and 7 tall: columns 1..6 of
        // the canvas show all of its width and rows 1..6 of its height. The orientation shows
        // the same pixels with those rows cropped.
        let straightened = OutputGeometry::straightened(
            7,
            5,
            Orientation::Normal,
            90.0,
            Some(NormalizedCropRect {
                left: 1.0 / 7.0,
                top: 0.0,
                right: 6.0 / 7.0,
                bottom: 1.0,
            }),
        )
        .expect("valid geometry");
        let oriented = OutputGeometry::new(
            7,
            5,
            Orientation::Rotate90,
            Some(NormalizedCropRect {
                left: 0.0,
                top: 1.0 / 7.0,
                right: 1.0,
                bottom: 6.0 / 7.0,
            }),
        )
        .expect("valid geometry");
        assert_eq!(straightened.output_dimensions(), (5, 5));
        assert_eq!(oriented.output_dimensions(), (5, 5));
        let data = checker();
        for y in 0..5 {
            for x in 0..5 {
                assert_eq!(
                    straightened.sample_rgb(&data, 21, x, y).map(f32::to_bits),
                    oriented.sample_rgb(&data, 21, x, y).map(f32::to_bits),
                    "({x}, {y})"
                );
                assert_eq!(
                    straightened.developed_pixel(x, y),
                    oriented.developed_pixel(x, y)
                );
            }
        }
        // The same the other way round.
        let back = OutputGeometry::straightened(
            7,
            5,
            Orientation::Normal,
            -90.0,
            Some(NormalizedCropRect {
                left: 1.0 / 7.0,
                top: 0.0,
                right: 6.0 / 7.0,
                bottom: 1.0,
            }),
        )
        .expect("valid geometry");
        let oriented = OutputGeometry::new(
            7,
            5,
            Orientation::Rotate270,
            Some(NormalizedCropRect {
                left: 0.0,
                top: 1.0 / 7.0,
                right: 1.0,
                bottom: 6.0 / 7.0,
            }),
        )
        .expect("valid geometry");
        assert_eq!(back.developed_pixel(0, 0), oriented.developed_pixel(0, 0));
        assert_eq!(back.developed_pixel(4, 1), oriented.developed_pixel(4, 1));
    }

    #[test]
    fn a_small_turn_samples_the_hand_computed_point() {
        // 7×5 canvas, turned by 20° with the largest crop that fits. An output pixel shows the
        // canvas point it lies on turned back by 20° around the canvas centre (3, 2).
        let crop =
            rohditor_edit::TransformedCanvas::straightened((7, 5), 20.0).largest_crop(7.0 / 5.0);
        let geometry = OutputGeometry::straightened(7, 5, Orientation::Normal, 20.0, Some(crop))
            .expect("the largest crop fits");
        let resolved = geometry.crop();
        // The crop of a 7×5 canvas turned by 20° keeps about 5×3 pixels (edges rounded).
        assert_eq!(
            (resolved.left, resolved.top, resolved.right, resolved.bottom),
            (1, 1, 6, 4)
        );
        let (sin, cos) = 20.0_f64.to_radians().sin_cos();
        for (x, y) in [(0, 0), (4, 0), (2, 1), (0, 2), (4, 2)] {
            let (px, py) = (x as f64 + 1.0 - 3.0, y as f64 + 1.0 - 2.0);
            let expected = (3.0 + cos * px + sin * py, 2.0 - sin * px + cos * py);
            let point = geometry.developed_point(x, y);
            assert!(
                (point.0 - expected.0).abs() < 1e-12 && (point.1 - expected.1).abs() < 1e-12,
                "({x}, {y}): {point:?} != {expected:?}"
            );
        }
        // The centre pixel stays where it is.
        let data = checker();
        assert_eq!(geometry.sample_rgb(&data, 21, 2, 1), {
            let start = 2 * 21 + 3 * 3;
            [data[start], data[start + 1], data[start + 2]]
        });
        // And every inner output pixel maps back to itself through the nearest developed pixel
        // (at the border, rounding may land just outside the crop).
        let (width, height) = geometry.output_dimensions();
        for y in 1..height - 1 {
            for x in 1..width - 1 {
                let (sx, sy) = geometry.developed_pixel(x, y);
                let (bx, by) = geometry.output_coordinate(sx, sy).expect("inside");
                assert!(bx.abs_diff(x) <= 1 && by.abs_diff(y) <= 1, "({x}, {y})");
            }
        }
    }

    #[test]
    fn a_crop_with_a_corner_outside_the_turned_photo_is_rejected() {
        let crop = NormalizedCropRect {
            left: 0.05,
            top: 0.05,
            right: 0.95,
            bottom: 0.95,
        };
        assert!(
            OutputGeometry::straightened(60, 40, Orientation::Normal, 10.0, Some(crop)).is_err()
        );
        assert!(OutputGeometry::straightened(60, 40, Orientation::Normal, 0.0, Some(crop)).is_ok());
        let fitted = rohditor_edit::TransformedCanvas::straightened((60, 40), 10.0).fit(crop);
        assert!(
            OutputGeometry::straightened(60, 40, Orientation::Normal, 10.0, Some(fitted)).is_ok()
        );
        // Without a crop the whole canvas shows, as the crop tool draws over it.
        assert!(OutputGeometry::straightened(60, 40, Orientation::Normal, 10.0, None).is_ok());
    }

    #[test]
    fn a_keystone_warp_samples_the_point_it_unwarps_to() {
        // 60×40 canvas, warped and then turned by 4°, with the largest crop that fits. An
        // output pixel shows its canvas point turned back around the centre (29.5, 19.5), then
        // unwarped in units of half the long edge (30 pixels).
        let keystone = Keystone {
            vertical: 0.5,
            horizontal: -0.3,
        };
        let crop = TransformedCanvas::new((60, 40), keystone, 4.0).largest_crop(1.5);
        let geometry =
            OutputGeometry::transformed((60, 40), Orientation::Normal, keystone, 4.0, Some(crop))
                .expect("the largest crop fits");
        assert!(!geometry.is_whole_pixel());
        let resolved = geometry.crop();
        let (sin, cos) = 4.0_f64.to_radians().sin_cos();
        for (x, y) in [
            (0, 0),
            (10, 3),
            (resolved.width() - 1, resolved.height() - 1),
        ] {
            let (dx, dy) = (
                (resolved.left + x) as f64 - 29.5,
                (resolved.top + y) as f64 - 19.5,
            );
            let (tx, ty) = (cos * dx + sin * dy, -sin * dx + cos * dy);
            let (px, py) = keystone.unwarp((tx / 30.0, ty / 30.0));
            let expected = (29.5 + px * 30.0, 19.5 + py * 30.0);
            let point = geometry.developed_point(x, y);
            assert!(
                (point.0 - expected.0).abs() < 1e-9 && (point.1 - expected.1).abs() < 1e-9,
                "({x}, {y}): {point:?} != {expected:?}"
            );
            // Every output pixel of the crop shows a point inside the photo.
            assert!((0.0..=59.0).contains(&point.0) && (0.0..=39.0).contains(&point.1));
        }
        // The display round trip holds through the warp.
        let back = geometry.developed_to_display(geometry.display_to_developed((0.3, 0.8)));
        assert!((back.0 - 0.3).abs() < 1e-12 && (back.1 - 0.8).abs() < 1e-12);
        // A crop with a corner where the warp leaves the canvas empty is rejected.
        let full = Some(NormalizedCropRect::FULL_FRAME);
        let warped =
            OutputGeometry::transformed((60, 40), Orientation::Normal, keystone, 0.0, full);
        assert!(warped.is_err());
        let limit = Keystone {
            vertical: 1.5,
            horizontal: 1.0,
        };
        assert!(
            OutputGeometry::transformed((60, 40), Orientation::Normal, limit, 0.0, None).is_err()
        );
    }
}
