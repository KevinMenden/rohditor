//! Where a point of the photo sits on the input axis of the tone curve and of the Light sliders.

use rohditor_color::{REC2020_LUMINANCE, linear_srgb_to_srgb};
use rohditor_edit::{
    ChannelCurves, ColorAdjustments, EditRecipe, LocalAdjustments, PresenceAdjustments, ToneCurve,
};
use rohditor_image::{LinearRgbImage, Orientation};

use super::patch::developed_patch;
use crate::cpu::apply_adjustments;

/// The tone a point of the photo has when it enters the tone curve: its luminance after the
/// exposure, base rendering and Light controls, on the sRGB-encoded axis the curve is drawn on.
///
/// `image` is the linear Rec.2020 image as it enters the adjustment stage (a preview base) and
/// `display_position` a position `0..1` over the image as shown. The mean of a small patch is
/// used, so sensor noise does not pick a speckle. Channel curves, colour adjustments and masks come
/// after the curve or touch only part of the frame, so they are left out, as is the curve itself.
///
/// `None` outside the image, and where the patch has no finite luminance.
#[must_use]
pub fn sample_curve_input(
    image: &LinearRgbImage<f32>,
    source_orientation: Orientation,
    recipe: &EditRecipe,
    display_position: (f64, f64),
) -> Option<f32> {
    let mut before_curve = recipe.clone();
    before_curve.light.tone_curve = ToneCurve::default();
    mean_luminance(image, source_orientation, before_curve, display_position)
        .map(linear_srgb_to_srgb)
}

/// The tone a point of the photo has when it enters the Light sliders (Contrast, Highlights,
/// Shadows, Whites and Blacks): its linear luminance after the exposure and base rendering, which
/// is the axis their regions are defined on (see `tone_slider_at` in `rohditor-edit`).
///
/// Otherwise as [`sample_curve_input`]; the Light sliders and the tone curve are left out, so
/// dragging one does not move the tone it is grabbed by.
#[must_use]
pub fn sample_light_input(
    image: &LinearRgbImage<f32>,
    source_orientation: Orientation,
    recipe: &EditRecipe,
    display_position: (f64, f64),
) -> Option<f32> {
    let mut before_light = recipe.clone();
    let light = &mut before_light.light;
    light.contrast = 0.0;
    light.highlights = 0.0;
    light.shadows = 0.0;
    light.whites = 0.0;
    light.blacks = 0.0;
    light.tone_curve = ToneCurve::default();
    mean_luminance(image, source_orientation, before_light, display_position)
}

/// The mean linear luminance, clamped to `0..=1`, of a small patch of `image` at
/// `display_position` after `recipe` is applied with everything after the Light controls (and
/// masks) removed. `recipe` must already be reduced to the stage the caller wants to read.
fn mean_luminance(
    image: &LinearRgbImage<f32>,
    source_orientation: Orientation,
    mut recipe: EditRecipe,
    display_position: (f64, f64),
) -> Option<f32> {
    let (columns, rows) = developed_patch(
        (image.width(), image.height()),
        source_orientation,
        &recipe.geometry,
        display_position,
    )?;
    let (width, height) = (columns.clone().count(), rows.clone().count());
    let mut pixels = Vec::with_capacity(width * height * 3);
    for row in rows {
        for column in columns.clone() {
            pixels.extend_from_slice(image.pixel(column, row)?);
        }
    }
    let mut patch = LinearRgbImage::new(width, height, width * 3, image.space(), pixels).ok()?;
    recipe.light.channel_curves = ChannelCurves::default();
    recipe.color = ColorAdjustments::default();
    recipe.presence = PresenceAdjustments::default();
    recipe.local = LocalAdjustments::default();
    apply_adjustments(&mut patch, &recipe).ok()?;

    let mut total = 0.0;
    let mut count = 0u32;
    for pixel in patch.data().as_chunks::<3>().0 {
        let luminance: f32 = pixel
            .iter()
            .zip(REC2020_LUMINANCE)
            .map(|(v, w)| v * w)
            .sum();
        if luminance.is_finite() {
            total += luminance;
            count += 1;
        }
    }
    // Average in linear light; callers encode the mean if they need to.
    (count > 0).then(|| (total / count as f32).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use rohditor_edit::{GeometryAdjustments, NormalizedCropRect, RenderingProfileSelection};
    use rohditor_image::LinearRgbSpace;

    use super::*;

    const WIDTH: usize = 40;
    const HEIGHT: usize = 20;

    /// Dark grey on the left half, light grey on the right, with a wider row stride than the
    /// width.
    fn image() -> LinearRgbImage<f32> {
        let stride = WIDTH * 3 + 6;
        let mut data = vec![0.0; stride * HEIGHT];
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let grey = if x < WIDTH / 2 { 0.05 } else { 0.5 };
                data[y * stride + x * 3..y * stride + x * 3 + 3].fill(grey);
            }
        }
        LinearRgbImage::new(WIDTH, HEIGHT, stride, LinearRgbSpace::Rec2020D65, data)
            .expect("valid test image")
    }

    fn neutral() -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
        recipe
    }

    fn sample(recipe: &EditRecipe, x: f64) -> Option<f32> {
        sample_curve_input(&image(), Orientation::Normal, recipe, (x, 0.5))
    }

    #[test]
    fn the_tone_is_the_encoded_luminance_where_the_point_is() {
        let dark = sample(&neutral(), 0.2).expect("inside");
        let light = sample(&neutral(), 0.8).expect("inside");
        assert!((dark - linear_srgb_to_srgb(0.05)).abs() < 1.0e-4, "{dark}");
        assert!((light - linear_srgb_to_srgb(0.5)).abs() < 1.0e-4, "{light}");
        assert_eq!(sample(&neutral(), 1.2), None);
    }

    #[test]
    fn the_tone_includes_exposure_but_not_the_curve_or_colour() {
        let mut recipe = neutral();
        recipe.light.exposure_ev = 1.0;
        let brighter = sample(&recipe, 0.2).expect("inside");
        assert!(
            (brighter - linear_srgb_to_srgb(0.1)).abs() < 1.0e-4,
            "{brighter}"
        );

        // What is being dragged must not move the point it is grabbed by.
        recipe.light.tone_curve = ToneCurve::through(&[[0.4, 0.7]]);
        recipe.color.saturation = 0.0;
        assert_eq!(sample(&recipe, 0.2), Some(brighter));
    }

    #[test]
    fn the_tone_is_read_where_the_point_is_after_orientation_and_crop() {
        let dark = linear_srgb_to_srgb(0.05);
        let light = linear_srgb_to_srgb(0.5);

        // Turned half a revolution, the displayed left is the stored right: the light half.
        let mut turned = neutral();
        turned.geometry.orientation_override = Some(Orientation::Rotate180);
        let at = |recipe: &EditRecipe, x| {
            sample_curve_input(&image(), Orientation::Normal, recipe, (x, 0.5))
        };
        assert!((at(&turned, 0.2).expect("inside") - light).abs() < 1.0e-4);
        assert!((at(&turned, 0.8).expect("inside") - dark).abs() < 1.0e-4);

        // A source stored rotated is read through its orientation too.
        let stored = sample_curve_input(&image(), Orientation::Rotate180, &neutral(), (0.2, 0.5));
        assert!((stored.expect("inside") - light).abs() < 1.0e-4);

        // Cropped to the left (dark) half, even the displayed right edge stays in the dark half;
        // cropped to the right (light) half, the displayed left side is light.
        let mut cropped = neutral();
        cropped.geometry = GeometryAdjustments {
            crop: Some(NormalizedCropRect {
                left: 0.0,
                top: 0.0,
                right: 0.5,
                bottom: 1.0,
            }),
            ..GeometryAdjustments::default()
        };
        assert!((at(&cropped, 0.8).expect("inside") - dark).abs() < 1.0e-4);
        cropped.geometry.crop = Some(NormalizedCropRect {
            left: 0.5,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        });
        assert!((at(&cropped, 0.2).expect("inside") - light).abs() < 1.0e-4);
    }

    fn sample_light(recipe: &EditRecipe, x: f64) -> Option<f32> {
        sample_light_input(&image(), Orientation::Normal, recipe, (x, 0.5))
    }

    #[test]
    fn the_light_tone_is_the_linear_luminance_where_the_point_is() {
        let dark = sample_light(&neutral(), 0.2).expect("inside");
        let light = sample_light(&neutral(), 0.8).expect("inside");
        assert!((dark - 0.05).abs() < 1.0e-4, "{dark}");
        assert!((light - 0.5).abs() < 1.0e-4, "{light}");
        assert_eq!(sample_light(&neutral(), 1.2), None);
    }

    #[test]
    fn the_light_tone_includes_exposure_but_not_the_light_controls_or_curve() {
        let mut recipe = neutral();
        recipe.light.exposure_ev = 1.0;
        let brighter = sample_light(&recipe, 0.2).expect("inside");
        assert!((brighter - 0.1).abs() < 1.0e-4, "{brighter}");

        // What is being dragged must not move the point it is grabbed by.
        recipe.light.shadows = 1.0;
        recipe.light.contrast = 0.5;
        recipe.light.highlights = -1.0;
        recipe.light.whites = 1.0;
        recipe.light.blacks = -1.0;
        recipe.light.tone_curve = ToneCurve::through(&[[0.4, 0.7]]);
        assert_eq!(sample_light(&recipe, 0.2), Some(brighter));
    }
}
