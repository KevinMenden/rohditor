//! Color checks: the camera matrix, the As Shot white balance and its
//! Temperature/Tint round trip, and how close the default rendering comes to
//! the camera's own JPEG.

use rohditor_core::{
    CameraCalibration, CameraLook, CancellationToken, CpuPipeline, CpuPreviewWorkspace,
    OutputPolicy, PreviewOptions, RenderOptions, ResolvedCameraColor, WhiteBalanceCoordinates,
    camera_gains_from_as_shot_coordinates, coordinates_from_camera_gains_relative_to_as_shot,
    resolve_camera_color,
};
use rohditor_edit::{
    CameraProfileSelection, EditRecipe, TEMPERATURE_RANGE, TINT_RANGE, WhiteBalance,
};
use rohditor_image::DisplayRgbImage;
use rohditor_look::{Proxy, compare_proxies};
use rohditor_raw::{CameraMatrixOrigin, RawFileInfo, RawFrame};

use super::report::Check;

/// White balanced neutral input must stay neutral within this relative spread.
const MAX_NEUTRAL_SPREAD: f32 = 0.01;
/// Largest relative gain error of the As Shot round trip.
const MAX_GAIN_ERROR: f32 = 1.0e-3;
/// Largest Temperature (Kelvin) and Tint error of an edited round trip.
const MAX_TEMPERATURE_ERROR: f32 = 5.0;
const MAX_TINT_ERROR: f32 = 0.01;
/// Mean sRGB color distance (0..1) to the camera JPEG. The Sony corpus spans
/// 0.03 to 0.13 with the fitted Matched rendering, depending on the scene.
const WARN_CAMERA_ERROR: f32 = 0.2;
const FAIL_CAMERA_ERROR: f32 = 0.3;
/// Largest mean offset of the render's red or blue difference from the JPEG's.
/// Sony and well-decoded Canon files stay below 0.12; the magenta casts of
/// broken Canon decodes start at 0.25.
const WARN_CAST: f32 = 0.15;
const FAIL_CAST: f32 = 0.2;
/// Below this chroma spread the camera JPEG is treated as monochrome. A
/// monochrome picture style measures 0, a frosty, nearly neutral scene 0.004.
const MONOCHROME_SPREAD: f32 = 0.001;
/// Long edge of the render compared with the camera JPEG.
const CAMERA_MATCH_LONG_EDGE: usize = 768;

/// Resolve the automatic camera color with the As Shot white balance.
pub(super) fn resolve(info: &RawFileInfo) -> Result<ResolvedCameraColor, Check> {
    resolve_camera_color(
        &CameraCalibration::from_raw_info(info),
        &CameraProfileSelection::Automatic,
        WhiteBalance::AsShot,
    )
    .map_err(|error| Check::fail("color matrix", error.to_string()))
}

/// The matrix origin, and that white balanced neutral stays neutral.
pub(super) fn matrix(info: &RawFileInfo, resolved: &ResolvedCameraColor) -> Check {
    let origin = info
        .color_matrices
        .first()
        .map_or(CameraMatrixOrigin::LegacyDecoderFallback, |matrix| {
            matrix.origin
        });
    let neutral = resolved.camera_to_linear_rec2020.transform([1.0, 1.0, 1.0]);
    let largest = neutral.iter().copied().fold(f32::MIN, f32::max);
    let smallest = neutral.iter().copied().fold(f32::MAX, f32::min);
    let spread = (largest - smallest) / largest;
    let detail = format!(
        "{} ({origin:?}), neutral spread {spread:.5}",
        resolved.provenance
    );
    if !spread.is_finite() || spread > MAX_NEUTRAL_SPREAD {
        Check::fail("color matrix", format!("{detail}: white is not neutral"))
    } else if origin == CameraMatrixOrigin::LegacyDecoderFallback {
        Check::warn(
            "color matrix",
            format!("{detail}: only the decoder's legacy fallback matrix"),
        )
    } else {
        Check::pass("color matrix", detail)
    }
}

/// As Shot gains to Temperature/Tint and back, unchanged and after an edit.
pub(super) fn white_balance(resolved: &ResolvedCameraColor) -> Check {
    let Some(as_shot) = resolved.as_shot_coordinates else {
        return Check::warn(
            "white balance",
            "the As Shot gains have no Temperature/Tint coordinates",
        );
    };
    let matrix = resolved.unbalanced_camera_to_xyz;
    let gains = resolved.white_balance_gains;
    let detail = format!(
        "As Shot {:.0} K, gains {:.3}/{:.3}/{:.3}",
        as_shot.temperature, gains.red, gains.green, gains.blue
    );

    let restored = match camera_gains_from_as_shot_coordinates(matrix, gains, as_shot) {
        Ok(restored) => restored,
        Err(error) => return Check::fail("white balance", format!("{detail}: {error}")),
    };
    let gain_error = [
        (restored.red, gains.red),
        (restored.green, gains.green),
        (restored.blue, gains.blue),
    ]
    .iter()
    .map(|(restored, original)| (restored - original).abs() / original)
    .fold(0.0, f32::max);
    if gain_error > MAX_GAIN_ERROR {
        return Check::fail(
            "white balance",
            format!("{detail}: As Shot round trip changes the gains by {gain_error:.5}"),
        );
    }

    // A typical edit: 1000 K warmer and a little toward magenta.
    let edited = WhiteBalanceCoordinates {
        temperature: (as_shot.temperature + 1_000.0)
            .clamp(TEMPERATURE_RANGE.minimum, TEMPERATURE_RANGE.maximum),
        tint: (as_shot.tint + 0.1).clamp(TINT_RANGE.minimum, TINT_RANGE.maximum),
    };
    let round_trip =
        camera_gains_from_as_shot_coordinates(matrix, gains, edited).and_then(|edited_gains| {
            coordinates_from_camera_gains_relative_to_as_shot(matrix, gains, edited_gains)
        });
    match round_trip {
        Ok(back)
            if (back.temperature - edited.temperature).abs() <= MAX_TEMPERATURE_ERROR
                && (back.tint - edited.tint).abs() <= MAX_TINT_ERROR =>
        {
            Check::pass("white balance", detail)
        }
        Ok(back) => Check::fail(
            "white balance",
            format!(
                "{detail}: {:.0} K / {:.3} came back as {:.0} K / {:.3}",
                edited.temperature, edited.tint, back.temperature, back.tint
            ),
        ),
        Err(error) => Check::fail("white balance", format!("{detail}: edit failed: {error}")),
    }
}

/// Render `recipe` small and compare it with the upright camera JPEG. This is
/// where a wrong CFA phase, orientation or crop shows up as a large error.
pub(super) fn camera_match(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    look: Option<&CameraLook>,
    camera: &DisplayRgbImage<u8>,
) -> Check {
    let options = PreviewOptions {
        render: RenderOptions::default(),
        max_long_edge: CAMERA_MATCH_LONG_EDGE,
    };
    let cancellation = CancellationToken::new();
    let rendered = pipeline
        .prepare_preview_base(frame, recipe, options, &cancellation)
        .and_then(|base| {
            pipeline.render_preview_from_base(
                &base,
                recipe,
                OutputPolicy::ClipToSrgb,
                &mut CpuPreviewWorkspace::default(),
                &cancellation,
            )
        });
    let rendered = match rendered {
        Ok(rendered) => rendered,
        Err(error) => return Check::fail("camera match", error.to_string()),
    };
    let (proxy, camera_proxy) = match Proxy::pair(&rendered.image, camera) {
        Ok(pair) => pair,
        Err(error) => return Check::fail("camera match", error.to_string()),
    };
    let Some(difference) = compare_proxies(&proxy, &camera_proxy) else {
        return Check::fail("camera match", "the render and the JPEG share no framing");
    };
    let chroma = ChromaComparison::between(proxy.pixels(), camera_proxy.pixels());
    let detail = format!(
        "{} rendering, mean color error {:.3}, luminance RMS {:.3}, cast {:+.3}/{:+.3} \
         (red/blue minus green), chroma correlation {:.2} (red and blue swapped {:.2})",
        if look.is_some() {
            "fitted Matched"
        } else {
            "fallback Matched"
        },
        difference.mean_color_error,
        difference.luminance_rms,
        chroma.cast[0],
        chroma.cast[1],
        chroma.same,
        chroma.swapped,
    );
    if chroma.camera_spread < MONOCHROME_SPREAD {
        Check::warn(
            "camera match",
            format!(
                "{detail}: the camera JPEG is monochrome (chroma spread {:.4}), compare the \
                 colors by eye",
                chroma.camera_spread
            ),
        )
    } else if chroma.swapped > chroma.same {
        Check::fail(
            "camera match",
            format!("{detail}: red and blue look swapped (CFA phase or pattern)"),
        )
    } else if chroma.largest_cast() > FAIL_CAST {
        Check::fail(
            "camera match",
            format!("{detail}: color cast (white balance, matrix or black level)"),
        )
    } else if difference.mean_color_error > FAIL_CAMERA_ERROR {
        Check::fail(
            "camera match",
            format!("{detail}: far from the camera JPEG"),
        )
    } else if chroma.largest_cast() > WARN_CAST || difference.mean_color_error > WARN_CAMERA_ERROR {
        Check::warn("camera match", format!("{detail}: compare the images"))
    } else {
        Check::pass("camera match", detail)
    }
}

/// How the render's color differences (red minus green, blue minus green)
/// follow the camera JPEG's. A red/blue swap from a wrong CFA phase can keep
/// the mean color error low in a muted scene, but it always makes the render's
/// red difference follow the JPEG's blue difference instead of its red one. A
/// wrong white balance or matrix shows as a cast: the same differences offset
/// over the whole frame.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ChromaComparison {
    /// Mean correlation of red with red and blue with blue.
    same: f32,
    /// Mean correlation of red with blue and blue with red.
    swapped: f32,
    /// Mean red and blue difference of the render minus the JPEG's.
    cast: [f32; 2],
    /// Larger standard deviation of the JPEG's two differences; near zero for
    /// a monochrome picture style, which has no color to compare.
    camera_spread: f32,
}

impl ChromaComparison {
    fn between(render: &[[f32; 3]], camera: &[[f32; 3]]) -> Self {
        let red =
            |pixels: &[[f32; 3]]| -> Vec<f32> { pixels.iter().map(|p| p[0] - p[1]).collect() };
        let blue =
            |pixels: &[[f32; 3]]| -> Vec<f32> { pixels.iter().map(|p| p[2] - p[1]).collect() };
        let (render_red, render_blue) = (red(render), blue(render));
        let (camera_red, camera_blue) = (red(camera), blue(camera));
        Self {
            same: 0.5
                * (correlation(&render_red, &camera_red) + correlation(&render_blue, &camera_blue)),
            swapped: 0.5
                * (correlation(&render_red, &camera_blue) + correlation(&render_blue, &camera_red)),
            cast: [
                mean(&render_red) - mean(&camera_red),
                mean(&render_blue) - mean(&camera_blue),
            ],
            camera_spread: deviation(&camera_red).max(deviation(&camera_blue)),
        }
    }

    fn largest_cast(self) -> f32 {
        self.cast[0].abs().max(self.cast[1].abs())
    }
}

fn mean(values: &[f32]) -> f32 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f32>() / values.len() as f32
    }
}

fn deviation(values: &[f32]) -> f32 {
    let center = mean(values);
    mean(
        &values
            .iter()
            .map(|value| (value - center).powi(2))
            .collect::<Vec<_>>(),
    )
    .sqrt()
}

/// Pearson correlation; 0 when either side does not vary.
fn correlation(a: &[f32], b: &[f32]) -> f32 {
    let count = a.len().min(b.len()) as f32;
    if count == 0.0 {
        return 0.0;
    }
    let mean_a = a.iter().sum::<f32>() / count;
    let mean_b = b.iter().sum::<f32>() / count;
    let (mut covariance, mut variance_a, mut variance_b) = (0.0_f32, 0.0_f32, 0.0_f32);
    for (x, y) in a.iter().zip(b) {
        let (dx, dy) = (x - mean_a, y - mean_b);
        covariance += dx * dy;
        variance_a += dx * dx;
        variance_b += dy * dy;
    }
    let denominator = (variance_a * variance_b).sqrt();
    if denominator > f32::EPSILON {
        covariance / denominator
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels() -> Vec<[f32; 3]> {
        vec![
            [0.8, 0.4, 0.2],
            [0.2, 0.5, 0.7],
            [0.5, 0.5, 0.5],
            [0.9, 0.6, 0.1],
            [0.1, 0.3, 0.6],
        ]
    }

    #[test]
    fn matching_colors_correlate_with_themselves() {
        let camera = pixels();
        // Brighter and slightly desaturated, as a different rendering would be.
        let render: Vec<[f32; 3]> = camera
            .iter()
            .map(|p| p.map(|value| 0.1 + 0.8 * value))
            .collect();

        let chroma = ChromaComparison::between(&render, &camera);
        assert!(chroma.same > 0.99, "{chroma:?}");
        assert!(chroma.swapped < chroma.same, "{chroma:?}");
    }

    #[test]
    fn swapped_red_and_blue_correlate_crosswise() {
        let camera = pixels();
        let render: Vec<[f32; 3]> = camera.iter().map(|p| [p[2], p[1], p[0]]).collect();

        let chroma = ChromaComparison::between(&render, &camera);
        assert!(chroma.swapped > chroma.same, "{chroma:?}");
    }

    #[test]
    fn a_tint_shows_as_a_cast() {
        let camera = pixels();
        let render: Vec<[f32; 3]> = camera
            .iter()
            .map(|p| [p[0] + 0.1, p[1] - 0.1, p[2]])
            .collect();

        let chroma = ChromaComparison::between(&render, &camera);
        assert!((chroma.cast[0] - 0.2).abs() < 1.0e-6, "{chroma:?}");
        assert!((chroma.cast[1] - 0.1).abs() < 1.0e-6, "{chroma:?}");
        assert!((chroma.largest_cast() - 0.2).abs() < 1.0e-6);
    }

    #[test]
    fn a_gray_camera_jpeg_has_no_spread() {
        let camera: Vec<[f32; 3]> = pixels().iter().map(|p| [p[1]; 3]).collect();

        assert_eq!(
            ChromaComparison::between(&pixels(), &camera).camera_spread,
            0.0
        );
    }

    #[test]
    fn flat_input_has_no_correlation() {
        assert_eq!(correlation(&[0.5; 4], &[0.1, 0.2, 0.3, 0.4]), 0.0);
    }
}
