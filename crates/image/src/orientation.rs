use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ImageError;

/// Orientation represented independently of any decoder library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Normal,
    HorizontalFlip,
    Rotate180,
    VerticalFlip,
    Transpose,
    Rotate90,
    Transverse,
    Rotate270,
    Unknown,
}

impl fmt::Display for Orientation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Normal => "normal",
            Self::HorizontalFlip => "horizontal flip",
            Self::Rotate180 => "rotate 180 degrees",
            Self::VerticalFlip => "vertical flip",
            Self::Transpose => "transpose",
            Self::Rotate90 => "rotate 90 degrees",
            Self::Transverse => "transverse",
            Self::Rotate270 => "rotate 270 degrees",
            Self::Unknown => "unknown",
        };
        formatter.write_str(name)
    }
}

impl Orientation {
    /// The orientation as a map from output axes to source axes: swap the axes first, then
    /// mirror source x and/or source y. Used by the continuous (normalized) mappings; the
    /// integer table in [`OrientationMap::source_coordinate_in_bounds`] is tested against it.
    pub(crate) const fn axes(self) -> (bool, bool, bool) {
        match self {
            Self::Normal | Self::Unknown => (false, false, false),
            Self::HorizontalFlip => (false, true, false),
            Self::Rotate180 => (false, true, true),
            Self::VerticalFlip => (false, false, true),
            Self::Transpose => (true, false, false),
            Self::Rotate90 => (true, false, true),
            Self::Transverse => (true, true, true),
            Self::Rotate270 => (true, true, false),
        }
    }

    /// Inverse of [`Self::axes`]. Never returns `Unknown`.
    const fn from_axes(axes: (bool, bool, bool)) -> Self {
        match axes {
            (false, false, false) => Self::Normal,
            (false, true, false) => Self::HorizontalFlip,
            (false, true, true) => Self::Rotate180,
            (false, false, true) => Self::VerticalFlip,
            (true, false, false) => Self::Transpose,
            (true, false, true) => Self::Rotate90,
            (true, true, true) => Self::Transverse,
            (true, true, false) => Self::Rotate270,
        }
    }

    /// Whether the orientation exchanges width and height.
    #[must_use]
    pub const fn swaps_axes(self) -> bool {
        self.axes().0
    }

    /// Whether the orientation shows a mirror image: it reverses the sense of turning, so that
    /// a clockwise turn of the source looks counterclockwise.
    #[must_use]
    pub const fn mirrors(self) -> bool {
        let (swap, flip_x, flip_y) = self.axes();
        swap ^ flip_x ^ flip_y
    }

    /// The orientation that shows the source as `self` does and then applies `next` to what is
    /// shown. `Unknown` acts as `Normal`, and the result is never `Unknown`.
    #[must_use]
    pub const fn then(self, next: Self) -> Self {
        // Output → `next` → intermediate → `self` → source. The swaps add up, and a mirror of
        // `next` lands on the source axis that `self` routes its axis to.
        let (swap, flip_x, flip_y) = self.axes();
        let (next_swap, next_x, next_y) = next.axes();
        let (routed_x, routed_y) = if swap {
            (next_y, next_x)
        } else {
            (next_x, next_y)
        };
        Self::from_axes((swap ^ next_swap, flip_x ^ routed_x, flip_y ^ routed_y))
    }

    /// The orientation that undoes `self`: `self.then(self.inverse())` is `Normal`.
    #[must_use]
    pub const fn inverse(self) -> Self {
        match self {
            Self::Rotate90 => Self::Rotate270,
            Self::Rotate270 => Self::Rotate90,
            Self::Unknown => Self::Normal,
            // Mirrors, half turns and the diagonal flips undo themselves.
            other => other,
        }
    }

    /// `self`, then a quarter turn clockwise.
    #[must_use]
    pub const fn rotated_clockwise(self) -> Self {
        self.then(Self::Rotate90)
    }

    /// `self`, then a quarter turn counterclockwise.
    #[must_use]
    pub const fn rotated_counterclockwise(self) -> Self {
        self.then(Self::Rotate270)
    }

    /// `self`, then mirrored left to right.
    #[must_use]
    pub const fn flipped_horizontally(self) -> Self {
        self.then(Self::HorizontalFlip)
    }

    /// `self`, then mirrored top to bottom.
    #[must_use]
    pub const fn flipped_vertically(self) -> Self {
        self.then(Self::VerticalFlip)
    }

    /// A point `(0..1, 0..1)` over the oriented output to the same point over the source. Pixel
    /// centres map exactly like the integer table of [`OrientationMap`], and points outside the
    /// image extend linearly.
    #[must_use]
    pub fn source_point(self, output: (f64, f64)) -> (f64, f64) {
        let (swap, flip_x, flip_y) = self.axes();
        let (a, b) = if swap { (output.1, output.0) } else { output };
        (
            if flip_x { 1.0 - a } else { a },
            if flip_y { 1.0 - b } else { b },
        )
    }

    /// Inverse of [`Self::source_point`].
    #[must_use]
    pub fn output_point(self, source: (f64, f64)) -> (f64, f64) {
        let (swap, flip_x, flip_y) = self.axes();
        let a = if flip_x { 1.0 - source.0 } else { source.0 };
        let b = if flip_y { 1.0 - source.1 } else { source.1 };
        if swap { (b, a) } else { (a, b) }
    }
}

/// Coordinate mapping for physically applying one RAW orientation.
///
/// Keeping this mapping with the image vocabulary prevents loading previews, CPU
/// output, and future GPU implementations from growing independent EXIF
/// orientation tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrientationMap {
    source_width: usize,
    source_height: usize,
    output_width: usize,
    output_height: usize,
    orientation: Orientation,
}

impl OrientationMap {
    /// Construct the output-to-source mapping for non-empty dimensions.
    ///
    /// # Errors
    ///
    /// Returns [`ImageError::InvalidDimensions`] when either source
    /// dimension is zero.
    pub fn new(
        source_width: usize,
        source_height: usize,
        orientation: Orientation,
    ) -> Result<Self, ImageError> {
        if source_width == 0 || source_height == 0 {
            return Err(ImageError::InvalidDimensions {
                width: source_width,
                height: source_height,
                row_stride: 0,
                reason: "orientation requires non-zero source dimensions".to_owned(),
            });
        }
        let (output_width, output_height) = if orientation.swaps_axes() {
            (source_height, source_width)
        } else {
            (source_width, source_height)
        };
        Ok(Self {
            source_width,
            source_height,
            output_width,
            output_height,
            orientation,
        })
    }

    #[must_use]
    pub const fn output_dimensions(self) -> (usize, usize) {
        (self.output_width, self.output_height)
    }

    #[must_use]
    pub const fn source_dimensions(self) -> (usize, usize) {
        (self.source_width, self.source_height)
    }

    #[must_use]
    pub const fn orientation(self) -> Orientation {
        self.orientation
    }

    /// Continuous counterpart of [`Self::source_coordinate_in_bounds`] in normalized
    /// coordinates; see [`Orientation::source_point`].
    #[must_use]
    pub fn source_point(self, output: (f64, f64)) -> (f64, f64) {
        self.orientation.source_point(output)
    }

    /// Inverse of [`Self::source_point`].
    #[must_use]
    pub fn output_point(self, source: (f64, f64)) -> (f64, f64) {
        self.orientation.output_point(source)
    }

    /// Return the source coordinate for an in-range output coordinate.
    #[must_use]
    pub const fn source_coordinate(
        self,
        output_x: usize,
        output_y: usize,
    ) -> Option<(usize, usize)> {
        if output_x >= self.output_width || output_y >= self.output_height {
            return None;
        }
        Some(self.source_coordinate_in_bounds(output_x, output_y))
    }

    /// The source coordinate for an output coordinate the caller has already checked to be
    /// inside the output (`output_x < output_width` and `output_y < output_height`), the
    /// unchecked core of [`Self::source_coordinate`] for per-pixel loops.
    ///
    /// # Panics
    ///
    /// Out-of-range input is not detected: the flipped orientations subtract from the source
    /// size and panic in debug builds (wrap in release builds), and the others return a
    /// coordinate outside the source.
    #[must_use]
    pub const fn source_coordinate_in_bounds(
        self,
        output_x: usize,
        output_y: usize,
    ) -> (usize, usize) {
        match self.orientation {
            Orientation::Normal | Orientation::Unknown => (output_x, output_y),
            Orientation::HorizontalFlip => (self.source_width - 1 - output_x, output_y),
            Orientation::Rotate180 => (
                self.source_width - 1 - output_x,
                self.source_height - 1 - output_y,
            ),
            Orientation::VerticalFlip => (output_x, self.source_height - 1 - output_y),
            Orientation::Transpose => (output_y, output_x),
            Orientation::Rotate90 => (output_y, self.source_height - 1 - output_x),
            Orientation::Transverse => (
                self.source_width - 1 - output_y,
                self.source_height - 1 - output_x,
            ),
            Orientation::Rotate270 => (self.source_width - 1 - output_y, output_x),
        }
    }
}

/// Physically apply `orientation` to `samples`, a tightly packed `width` x `height` RGB8 image.
/// Returns the packed upright samples with their width and height.
///
/// # Errors
///
/// [`ImageError::InvalidDimensions`] when a dimension is zero or `samples` has another length than
/// they need, and [`ImageError::Allocation`] when there is no memory for the output.
pub fn orient_rgb8(
    samples: &[u8],
    width: usize,
    height: usize,
    orientation: Orientation,
) -> Result<(Vec<u8>, usize, usize), ImageError> {
    let map = OrientationMap::new(width, height, orientation)?;
    let count = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(3));
    if count != Some(samples.len()) {
        return Err(ImageError::InvalidDimensions {
            width,
            height,
            row_stride: width.saturating_mul(3),
            reason: format!("{} samples are not a packed RGB8 image", samples.len()),
        });
    }
    let mut output = Vec::new();
    output
        .try_reserve_exact(samples.len())
        .map_err(|_| ImageError::Allocation {
            elements: samples.len(),
        })?;
    let (output_width, output_height) = map.output_dimensions();
    for y in 0..output_height {
        for x in 0..output_width {
            let (source_x, source_y) = map.source_coordinate_in_bounds(x, y);
            let start = (source_y * width + source_x) * 3;
            output.extend_from_slice(&samples[start..start + 3]);
        }
    }
    Ok((output, output_width, output_height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_images_and_out_of_range_coordinates() {
        assert!(OrientationMap::new(0, 2, Orientation::Normal).is_err());
        let map = OrientationMap::new(2, 3, Orientation::Rotate90).expect("valid map");
        assert_eq!(map.output_dimensions(), (3, 2));
        assert_eq!(map.source_coordinate(0, 0), Some((0, 2)));
        assert_eq!(map.source_coordinate(3, 0), None);
        assert_eq!(map.source_coordinate(0, 2), None);
    }

    const ALL: [Orientation; 9] = [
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

    #[test]
    fn continuous_mapping_matches_the_integer_table_at_pixel_centres() {
        // 7x5 is asymmetric, so a wrong swap or flip cannot cancel out.
        for orientation in ALL {
            let map = OrientationMap::new(7, 5, orientation).expect("valid map");
            let (output_width, output_height) = map.output_dimensions();
            for output_y in 0..output_height {
                for output_x in 0..output_width {
                    let (x, y) = map.source_coordinate_in_bounds(output_x, output_y);
                    let centre = (
                        (output_x as f64 + 0.5) / output_width as f64,
                        (output_y as f64 + 0.5) / output_height as f64,
                    );
                    let source = map.source_point(centre);
                    assert!(
                        (source.0 - (x as f64 + 0.5) / 7.0).abs() < 1e-12
                            && (source.1 - (y as f64 + 0.5) / 5.0).abs() < 1e-12,
                        "{orientation} at ({output_x}, {output_y}): got {source:?}, want pixel ({x}, {y})"
                    );
                }
            }
        }
    }

    #[test]
    fn output_point_inverts_source_point_including_outside_the_frame() {
        for orientation in ALL {
            let map = OrientationMap::new(7, 5, orientation).expect("valid map");
            for point in [(0.25, 0.8), (-0.4, 1.7), (1.3, -0.2)] {
                let back = map.output_point(map.source_point(point));
                assert!(
                    (back.0 - point.0).abs() < 1e-12 && (back.1 - point.1).abs() < 1e-12,
                    "{orientation}: {point:?} came back as {back:?}"
                );
            }
        }
    }

    const KNOWN: [Orientation; 8] = [
        Orientation::Normal,
        Orientation::HorizontalFlip,
        Orientation::Rotate180,
        Orientation::VerticalFlip,
        Orientation::Transpose,
        Orientation::Rotate90,
        Orientation::Transverse,
        Orientation::Rotate270,
    ];

    #[test]
    fn then_matches_applying_both_integer_tables_in_turn() {
        // Over a 7x5 source, so that a wrong swap or mirror cannot cancel out.
        for first in ALL {
            for next in KNOWN {
                let first_map = OrientationMap::new(7, 5, first).expect("valid map");
                let (width, height) = first_map.output_dimensions();
                let next_map = OrientationMap::new(width, height, next).expect("valid map");
                let composed = first.then(next);
                let composed_map = OrientationMap::new(7, 5, composed).expect("valid map");
                assert_eq!(
                    composed_map.output_dimensions(),
                    next_map.output_dimensions()
                );
                let (width, height) = composed_map.output_dimensions();
                for y in 0..height {
                    for x in 0..width {
                        let (mx, my) = next_map.source_coordinate_in_bounds(x, y);
                        assert_eq!(
                            composed_map.source_coordinate_in_bounds(x, y),
                            first_map.source_coordinate_in_bounds(mx, my),
                            "{first} then {next} = {composed}, at ({x}, {y})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn user_actions_are_quarter_turns_and_mirrors_of_what_is_shown() {
        // A quarter turn clockwise brings the left edge to the top.
        let map =
            OrientationMap::new(7, 5, Orientation::Normal.rotated_clockwise()).expect("valid map");
        assert_eq!(map.source_coordinate(0, 0), Some((0, 4)));
        assert_eq!(
            Orientation::Normal.rotated_counterclockwise(),
            Orientation::Rotate270
        );
        assert_eq!(
            Orientation::Normal.flipped_horizontally(),
            Orientation::HorizontalFlip
        );
        assert_eq!(
            Orientation::Normal.flipped_vertically(),
            Orientation::VerticalFlip
        );
        for orientation in KNOWN {
            let turned = (0..4).fold(orientation, |turned, _| turned.rotated_clockwise());
            assert_eq!(turned, orientation);
            assert_eq!(
                orientation.rotated_clockwise().rotated_counterclockwise(),
                orientation
            );
            assert_eq!(
                orientation.flipped_horizontally().flipped_horizontally(),
                orientation
            );
            assert_eq!(
                orientation.flipped_vertically().flipped_vertically(),
                orientation
            );
            assert_eq!(orientation.then(orientation.inverse()), Orientation::Normal);
            assert_eq!(orientation.inverse().then(orientation), Orientation::Normal);
        }
        assert_eq!(
            Orientation::Unknown.rotated_clockwise(),
            Orientation::Rotate90
        );
    }

    #[test]
    fn orienting_rgb8_moves_whole_pixels_for_every_orientation() {
        // 2x3, with the channels of pixel `n` being 10n, 10n + 1 and 10n + 2:
        //   0 1
        //   2 3
        //   4 5
        let source: Vec<u8> = (0..6_u8)
            .flat_map(|n| [10 * n, 10 * n + 1, 10 * n + 2])
            .collect();
        let expected: [(Orientation, (usize, usize), [u8; 6]); 8] = [
            (Orientation::Normal, (2, 3), [0, 1, 2, 3, 4, 5]),
            (Orientation::HorizontalFlip, (2, 3), [1, 0, 3, 2, 5, 4]),
            (Orientation::Rotate180, (2, 3), [5, 4, 3, 2, 1, 0]),
            (Orientation::VerticalFlip, (2, 3), [4, 5, 2, 3, 0, 1]),
            (Orientation::Transpose, (3, 2), [0, 2, 4, 1, 3, 5]),
            (Orientation::Rotate90, (3, 2), [4, 2, 0, 5, 3, 1]),
            (Orientation::Transverse, (3, 2), [5, 3, 1, 4, 2, 0]),
            (Orientation::Rotate270, (3, 2), [1, 3, 5, 0, 2, 4]),
        ];
        for (orientation, dimensions, pixels) in expected {
            let (output, width, height) =
                orient_rgb8(&source, 2, 3, orientation).expect("valid image");
            assert_eq!((width, height), dimensions, "{orientation}");
            let whole: Vec<u8> = pixels
                .iter()
                .flat_map(|n| [10 * n, 10 * n + 1, 10 * n + 2])
                .collect();
            assert_eq!(output, whole, "{orientation}");
        }
    }

    #[test]
    fn orienting_rgb8_rejects_a_buffer_that_does_not_fit_its_dimensions() {
        for (samples, width, height) in [(17, 2, 3), (19, 2, 3), (0, 0, 3), (0, usize::MAX, 2)] {
            let result = orient_rgb8(&vec![0; samples], width, height, Orientation::Rotate90);
            assert!(matches!(result, Err(ImageError::InvalidDimensions { .. })));
        }
    }
}
