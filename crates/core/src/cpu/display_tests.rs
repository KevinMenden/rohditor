//! Tests for orientation-aware display conversion and deterministic quantization.

use rohditor_image::{
    DisplayColorSpace, LinearRgbImage, LinearRgbSpace, Orientation, OrientationMap,
};

use super::display::{DisplayOutput, render_display, render_display_srgb8};
use crate::{CancellationToken, DitherMode, OutputGeometry, OutputPolicy, PipelineError};

#[test]
fn rotate_ninety_maps_pixels_and_swaps_dimensions() {
    let values = [0.0, 0.1, 0.2, 0.3, 0.4, 0.5];
    let data = values.into_iter().flat_map(|value| [value; 3]).collect();
    let image =
        LinearRgbImage::new(2, 3, 6, LinearRgbSpace::Rec2020D65, data).expect("valid image");
    let normal = render_display_srgb8(&image, Orientation::Normal, OutputPolicy::ClipToSrgb)
        .expect("normal output");
    let rotated = render_display_srgb8(&image, Orientation::Rotate90, OutputPolicy::ClipToSrgb)
        .expect("rotated output");
    assert_eq!((rotated.width(), rotated.height()), (3, 2));
    assert_eq!(rotated.pixel(0, 0), normal.pixel(0, 2));
    assert_eq!(rotated.pixel(2, 0), normal.pixel(0, 0));
    assert_eq!(rotated.pixel(0, 1), normal.pixel(1, 2));
}

#[test]
fn a_patch_that_clips_in_srgb_survives_a_display_p3_export() {
    use rohditor_color::{
        LINEAR_DISPLAY_P3_TO_XYZ_D65, XYZ_D65_TO_LINEAR_REC2020, linear_srgb_to_srgb,
    };
    // A saturated green inside Display P3 but outside sRGB.
    let p3_linear = [0.05, 0.8, 0.12];
    let working = LINEAR_DISPLAY_P3_TO_XYZ_D65
        .then(XYZ_D65_TO_LINEAR_REC2020)
        .transform(p3_linear);
    let image = LinearRgbImage::new(2, 1, 6, LinearRgbSpace::Rec2020D65, [working; 2].concat())
        .expect("valid wide-gamut fixture");
    let geometry =
        OutputGeometry::new(2, 1, Orientation::Normal, None).expect("valid output geometry");
    let token = CancellationToken::new();
    let render = |color_space| {
        render_display::<u16>(
            &image,
            &DisplayOutput {
                geometry,
                color_space,
                output_policy: OutputPolicy::ClipToSrgb,
                dithering: DitherMode::None,
            },
            &token,
        )
        .expect("16-bit output")
    };

    let (srgb, srgb_diagnostics) = render(DisplayColorSpace::SRGB);
    assert_eq!(srgb_diagnostics.clipped_fallback_pixels, 2);
    assert_eq!(srgb.data()[0], 0, "sRGB has to clip the red channel");

    let (p3, p3_diagnostics) = render(DisplayColorSpace::DISPLAY_P3);
    assert_eq!(p3.color_space(), DisplayColorSpace::DISPLAY_P3);
    assert_eq!(p3_diagnostics.in_gamut_pixels, 2);
    for (&code, linear) in p3.data()[..3].iter().zip(p3_linear) {
        let expected = (linear_srgb_to_srgb(linear) * 65_535.0).round();
        assert!(
            (f32::from(code) - expected).abs() <= 1.0,
            "{code} != {expected}"
        );
    }
}

#[test]
fn output_policy_dispatch_preserves_clip_and_reports_chroma_compression() {
    let image = LinearRgbImage::new(
        2,
        1,
        6,
        LinearRgbSpace::Rec2020D65,
        vec![1.0, 0.0, 0.0, 0.18, 0.18, 0.18],
    )
    .expect("valid wide-gamut fixture");
    let geometry =
        OutputGeometry::new(2, 1, Orientation::Normal, None).expect("valid output geometry");
    let token = CancellationToken::new();
    let (clipped, clip_diagnostics) = render_display::<u8>(
        &image,
        &DisplayOutput::srgb(geometry, OutputPolicy::ClipToSrgb),
        &token,
    )
    .expect("clip output");
    let compressed_output = DisplayOutput::srgb(geometry, OutputPolicy::ChromaCompressToSrgb);
    let (compressed, compression_diagnostics) =
        render_display::<u8>(&image, &compressed_output, &token).expect("compressed output");
    let (_, compression_16_diagnostics) = render_display::<u16>(&image, &compressed_output, &token)
        .expect("16-bit compressed output");

    assert_eq!(clipped.pixel(0, 0), Some([255, 0, 0].as_slice()));
    assert_ne!(compressed.pixel(0, 0), clipped.pixel(0, 0));
    assert_eq!(clipped.pixel(1, 0), compressed.pixel(1, 0));
    assert_eq!(clip_diagnostics.clipped_fallback_pixels, 1);
    assert_eq!(clip_diagnostics.in_gamut_pixels, 1);
    assert_eq!(compression_diagnostics.compressed_pixels, 1);
    assert_eq!(compression_diagnostics.in_gamut_pixels, 1);
    assert_eq!(compression_16_diagnostics, compression_diagnostics);
}

#[test]
fn chroma_compression_is_deterministic_across_rayon_thread_counts() {
    let width = 31;
    let height = 7;
    let data = (0..width * height)
        .flat_map(|index| {
            let phase = (index % 17) as f32 / 16.0;
            [1.4 * phase, 0.8 - phase, 1.2 * (1.0 - phase)]
        })
        .collect();
    let image = LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::Rec2020D65, data)
        .expect("valid asymmetric gamut fixture");
    let geometry = OutputGeometry::new(width, height, Orientation::Normal, None)
        .expect("valid output geometry");
    let output = DisplayOutput {
        geometry,
        color_space: DisplayColorSpace::SRGB,
        output_policy: OutputPolicy::ChromaCompressToSrgb,
        dithering: DitherMode::Ordered8x8,
    };
    let token = CancellationToken::new();
    let render = |threads| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .expect("test thread pool")
            .install(|| {
                render_display::<u8>(&image, &output, &token)
                    .expect("deterministic compressed output")
            })
    };
    let one = render(1);
    let four = render(4);
    assert_eq!(one.0.data(), four.0.data());
    assert_eq!(one.1, four.1);
    assert_eq!(one.1.total_pixels(), (width * height) as u64);
}

#[test]
fn sixteen_bit_output_is_quantized_directly_from_float() {
    let width = 1_024;
    let data = (0..width)
        .flat_map(|index| {
            let value = index as f32 / (width - 1) as f32;
            [value; 3]
        })
        .collect();
    let image = LinearRgbImage::new(width, 1, width * 3, LinearRgbSpace::Rec2020D65, data)
        .expect("valid gradient");
    let eight = render_display_srgb8(&image, Orientation::Normal, OutputPolicy::ClipToSrgb)
        .expect("8-bit output");
    let geometry =
        OutputGeometry::new(width, 1, Orientation::Normal, None).expect("valid output geometry");
    let (sixteen, _) = render_display::<u16>(
        &image,
        &DisplayOutput::srgb(geometry, OutputPolicy::ClipToSrgb),
        &CancellationToken::new(),
    )
    .expect("16-bit output");

    assert!(
        sixteen
            .data()
            .iter()
            .zip(eight.data())
            .any(|(wide, narrow)| *wide != u16::from(*narrow) * 257)
    );
    let distinct = sixteen
        .data()
        .iter()
        .step_by(3)
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    assert!(distinct.len() > 256);
}

#[test]
fn sixteen_bit_output_stops_when_cancelled() {
    let image = LinearRgbImage::new(3, 2, 9, LinearRgbSpace::Rec2020D65, vec![0.25; 18])
        .expect("valid image");
    let geometry =
        OutputGeometry::new(3, 2, Orientation::Normal, None).expect("valid output geometry");
    let token = CancellationToken::new();
    token.cancel();
    let result = render_display::<u16>(
        &image,
        &DisplayOutput::srgb(geometry, OutputPolicy::ClipToSrgb),
        &token,
    );
    assert!(matches!(result, Err(PipelineError::Cancelled)));
}

#[test]
fn ordered_dithering_is_optional_and_deterministic() {
    let width = 64;
    let height = 64;
    let data = (0..width * height)
        .flat_map(|index| {
            let encoded = ((index % 31) as f32 + 0.5) / 255.0;
            let linear = crate::srgb_to_linear_srgb(encoded);
            [linear; 3]
        })
        .collect();
    let image = LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::Rec2020D65, data)
        .expect("valid dither fixture");
    let geometry = OutputGeometry::new(width, height, Orientation::Normal, None)
        .expect("valid output geometry");
    let token = CancellationToken::new();
    let (without, _) = render_display::<u8>(
        &image,
        &DisplayOutput::srgb(geometry, OutputPolicy::ClipToSrgb),
        &token,
    )
    .expect("undithered output");
    let dithered = DisplayOutput {
        geometry,
        color_space: DisplayColorSpace::SRGB,
        output_policy: OutputPolicy::ClipToSrgb,
        dithering: DitherMode::Ordered8x8,
    };
    let (with, _) = render_display::<u8>(&image, &dithered, &token).expect("dithered output");
    let (repeated, _) =
        render_display::<u8>(&image, &dithered, &token).expect("repeated dithered output");

    assert_ne!(with.data(), without.data());
    assert_eq!(with.data(), repeated.data());
    assert!(
        with.data()
            .iter()
            .zip(without.data())
            .all(|(dithered, plain)| dithered.abs_diff(*plain) <= 1)
    );
}

#[test]
fn every_exif_orientation_has_the_expected_coordinate_map() {
    type OrientationCase = (Orientation, (usize, usize), &'static [(usize, usize)]);
    let cases: [OrientationCase; 8] = [
        (
            Orientation::Normal,
            (2, 3),
            &[(0, 0), (1, 0), (0, 1), (1, 1), (0, 2), (1, 2)],
        ),
        (
            Orientation::HorizontalFlip,
            (2, 3),
            &[(1, 0), (0, 0), (1, 1), (0, 1), (1, 2), (0, 2)],
        ),
        (
            Orientation::Rotate180,
            (2, 3),
            &[(1, 2), (0, 2), (1, 1), (0, 1), (1, 0), (0, 0)],
        ),
        (
            Orientation::VerticalFlip,
            (2, 3),
            &[(0, 2), (1, 2), (0, 1), (1, 1), (0, 0), (1, 0)],
        ),
        (
            Orientation::Transpose,
            (3, 2),
            &[(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2)],
        ),
        (
            Orientation::Rotate90,
            (3, 2),
            &[(0, 2), (0, 1), (0, 0), (1, 2), (1, 1), (1, 0)],
        ),
        (
            Orientation::Transverse,
            (3, 2),
            &[(1, 2), (1, 1), (1, 0), (0, 2), (0, 1), (0, 0)],
        ),
        (
            Orientation::Rotate270,
            (3, 2),
            &[(1, 0), (1, 1), (1, 2), (0, 0), (0, 1), (0, 2)],
        ),
    ];

    for (orientation, dimensions, expected) in cases {
        let map = OrientationMap::new(2, 3, orientation).expect("valid orientation map");
        assert_eq!(map.output_dimensions(), dimensions);
        let actual = (0..dimensions.1)
            .flat_map(|y| {
                (0..dimensions.0)
                    .map(move |x| map.source_coordinate(x, y).expect("in-range coordinate"))
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected, "{orientation:?}");
    }
}
