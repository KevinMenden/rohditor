//! Images and spots shared by the tests.

use rohditor_edit::{MaskPoint, RetouchMode, RetouchSpot};
use rohditor_image::{LinearRgbImage, LinearRgbSpace};

/// A packed `width` x `height` working-space image with `pixel(x, y)` everywhere.
pub(crate) fn image_from(
    width: usize,
    height: usize,
    pixel: impl Fn(usize, usize) -> [f32; 3],
) -> LinearRgbImage<f32> {
    let mut data = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            data.extend(pixel(x, y));
        }
    }
    LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::Rec2020D65, data).unwrap()
}

/// A circle at `center` with a hard edge, full opacity and no source offset yet.
pub(crate) fn spot(mode: RetouchMode, center: (f32, f32), radius: f32) -> RetouchSpot {
    RetouchSpot {
        mode,
        points: vec![MaskPoint {
            x: center.0,
            y: center.1,
        }],
        radius,
        feather: 0.0,
        opacity: 1.0,
        source_offset: MaskPoint { x: 0.0, y: 0.0 },
    }
}
