//! A frame written as a DNG and decoded again is the frame it was.

use std::error::Error;
use std::fs::File;
use std::io::{BufWriter, Cursor};
use std::path::Path;
use std::sync::Arc;

use rohditor_image::{BayerPattern, CameraColorMatrix, CameraMatrixOrigin, Orientation};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, DngWriteError, EmbeddedCorrectionSource, EmbeddedLensCorrection,
    EncodedPreview, EncodedPreviewFormat, ImageRect, LevelPattern, PhotometricInterpretation,
    RadialCurve, RadialFrame, RationalValue, RawDecoder, RawFileInfo, RawFrame, RawlerDecoder,
    write_dng,
};

/// Neither side is a multiple of the DNG's tile size, and the areas start on odd photosites, so
/// that the CFA and black level patterns of the DNG differ from the sensor's.
const WIDTH: usize = 300;
const HEIGHT: usize = 270;
const ACTIVE: ImageRect = ImageRect {
    x: 5,
    y: 3,
    width: 290,
    height: 264,
};
const CROP: ImageRect = ImageRect {
    x: 8,
    y: 10,
    width: 280,
    height: 250,
};

fn info() -> RawFileInfo {
    let fraction = |numerator, denominator| {
        Some(RationalValue {
            numerator,
            denominator,
        })
    };
    let matrix = |illuminant: &str, values: [f32; 9]| CameraColorMatrix {
        illuminant: illuminant.to_owned(),
        values: values.to_vec(),
        origin: CameraMatrixOrigin::DecoderDatabase,
    };
    RawFileInfo {
        format: "synthetic".to_owned(),
        make: "ROHDITOR".to_owned(),
        model: "Fixture 1".to_owned(),
        clean_make: "Rohditor".to_owned(),
        clean_model: "Fixture 1".to_owned(),
        source_size_bytes: 0,
        source_identity: None,
        width: WIDTH,
        height: HEIGHT,
        components_per_pixel: 1,
        source_bits_per_sample: Some(14),
        decoded_bits_per_sample: 16,
        compression: None,
        active_area: Some(ACTIVE),
        crop_area: Some(CROP),
        photometric_interpretation: PhotometricInterpretation::Cfa {
            pattern: CfaPattern {
                name: "GBRG".to_owned(),
                width: 2,
                height: 2,
            },
        },
        black_levels: LevelPattern {
            values: vec![512.0, 511.25, 513.5, 510.0],
            repeat_width: 2,
            repeat_height: 2,
            components_per_pixel: 1,
        },
        white_levels: vec![15_360.0],
        as_shot_white_balance: [Some(2_340.0), Some(1_024.0), Some(1_717.0), None],
        xyz_to_camera: [[0.0; 3]; 4],
        color_matrices: vec![
            matrix("A", [0.8, -0.2, 0.05, -0.3, 1.1, 0.2, -0.04, 0.15, 0.62]),
            matrix(
                "D65",
                [
                    0.7374, -0.2389, -0.0551, -0.5435, 1.3162, 0.2519, -0.1006, 0.1795, 0.6552,
                ],
            ),
        ],
        orientation: Orientation::Rotate270,
        capture: CaptureMetadata {
            iso: Some(102_400),
            exposure_time: fraction(1, 60),
            aperture: fraction(28, 10),
            focal_length: fraction(35, 1),
            focus_distance: fraction(7, 2),
            captured_at: Some("2026:12:23 09:30:00".to_owned()),
            lens_make: Some("Rohditor".to_owned()),
            lens_model: Some("35mm F2.8".to_owned()),
        },
        embedded_preview: None,
        embedded_lens_correction: None,
        baseline_exposure: Some(1.75),
    }
}

/// Samples over the whole 16-bit range, with a run of clipped ones above the white level, which
/// the decoder would take for the white level if it measured this file.
fn frame(info: RawFileInfo) -> RawFrame {
    let mut state = 1_u32;
    let mut mosaic = (0..WIDTH * HEIGHT)
        .map(|index| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            match index % 7 {
                0 => (state >> 16) as u16,
                1 => 16_300,
                _ => 2_000 + (state >> 22) as u16,
            }
        })
        .collect::<Vec<_>>();
    // Neighbors of one color exactly 32768 apart are a special case of lossless JPEG.
    mosaic[4 * WIDTH + 20] = 100;
    mosaic[4 * WIDTH + 22] = 100 + 32_768;
    RawFrame {
        info,
        row_stride: WIDTH,
        mosaic: Arc::from(mosaic),
    }
}

fn round_trip(
    frame: &RawFrame,
    preview: Option<&EncodedPreview>,
) -> Result<(RawFrame, Option<EncodedPreview>), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("frame.dng");
    write_dng(BufWriter::new(File::create(&path)?), frame, preview)?;
    decode(&path)
}

fn decode(path: &Path) -> Result<(RawFrame, Option<EncodedPreview>), Box<dyn Error>> {
    let mut session = RawlerDecoder::default().open(path)?;
    let preview = session.embedded_preview()?;
    Ok((session.decode()?, preview))
}

fn close(left: f32, right: f32) -> bool {
    (left - right).abs() <= 2e-6 * left.abs().max(1.0)
}

#[test]
fn samples_levels_areas_and_metadata_survive() -> Result<(), Box<dyn Error>> {
    let source = frame(info());
    let (read, preview) = round_trip(&source, None)?;

    assert!(preview.is_none());
    assert!(read.mosaic == source.mosaic, "the samples changed");
    let (own, info) = (&source.info, &read.info);
    assert_eq!((info.width, info.height), (own.width, own.height));
    assert_eq!(info.active_area, own.active_area);
    assert_eq!(info.crop_area, own.crop_area);
    assert_eq!(info.black_levels, own.black_levels);
    assert_eq!(info.white_levels, own.white_levels);
    assert_eq!(
        info.photometric_interpretation,
        own.photometric_interpretation
    );
    assert_eq!(info.orientation, own.orientation);
    assert_eq!(info.capture, own.capture);
    assert_eq!(info.baseline_exposure, own.baseline_exposure);
    assert_eq!((&info.make, &info.model), (&own.make, &own.model));

    assert_eq!(info.color_matrices.len(), 2);
    for (read, own) in info.color_matrices.iter().zip(&own.color_matrices) {
        assert_eq!(read.illuminant, own.illuminant);
        assert_eq!(read.values, own.values);
    }
    let [Some(red), Some(green), Some(blue), _] = info.as_shot_white_balance else {
        panic!("the white balance is missing");
    };
    assert!(close(red / green, 2_340.0 / 1_024.0));
    assert!(close(blue / green, 1_717.0 / 1_024.0));
    Ok(())
}

#[test]
fn colors_with_their_own_white_levels_are_stretched_to_the_highest() -> Result<(), Box<dyn Error>> {
    let mut info = info();
    info.white_levels = vec![13_060.0, 13_300.0, 13_050.0];
    let source = frame(info);
    let (read, _) = round_trip(&source, None)?;

    assert_eq!(read.info.white_levels, [13_300.0]);
    let normalized =
        |sample: u16, black: f32, white: f32| (f32::from(sample) - black) / (white - black);
    for (index, (own, read)) in source.mosaic.iter().zip(read.mosaic.iter()).enumerate() {
        let (x, y) = (index % WIDTH, index / WIDTH);
        let black = source.info.black_levels.values[y % 2 * 2 + x % 2];
        let color = BayerPattern::Gbrg.color_at(x, y).channel_index();
        let own = normalized(*own, black, source.info.white_levels[color]);
        let read = normalized(*read, black, 13_300.0);
        // Half a code of the 12,790 between black and white; the very top of 16 bits saturates.
        assert!(
            (own - read).abs() < 4.1e-5 || read > 5.0,
            "({x}, {y}): {own} became {read}"
        );
    }
    Ok(())
}

#[test]
fn the_preview_and_the_lens_corrections_are_embedded() -> Result<(), Box<dyn Error>> {
    let mut info = info();
    info.embedded_lens_correction = Some(EmbeddedLensCorrection {
        source: EmbeddedCorrectionSource::Dng,
        frame: RadialFrame::ActiveArea {
            center_x: 0.5,
            center_y: 0.5,
        },
        distortion: Some(RadialCurve {
            knots: vec![[0.0, 1.0], [1.0, 1.0]],
        }),
        chromatic_aberration: None,
        vignetting: Some(RadialCurve {
            knots: (0..=64)
                .map(|index| index as f32 / 64.0)
                .map(|radius| [radius, 1.0 + 0.5 * radius * radius])
                .collect(),
        }),
    });
    let mut jpeg = Vec::new();
    image::RgbImage::from_pixel(64, 48, image::Rgb([200, 90, 30]))
        .write_to(&mut Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)?;
    let preview = EncodedPreview {
        width: 64,
        height: 48,
        color_type: "Rgb8".to_owned(),
        format: EncodedPreviewFormat::Jpeg,
        bytes: Arc::from(jpeg),
        is_original_encoding: true,
    };
    let (read, read_preview) = round_trip(&frame(info), Some(&preview))?;

    let read_preview = read_preview.ok_or("the preview is missing")?;
    assert_eq!((read_preview.width, read_preview.height), (64, 48));
    let pixel = image::load_from_memory(&read_preview.bytes)?.to_rgb8()[(20, 20)];
    assert!(pixel[0].abs_diff(200) < 6 && pixel[1].abs_diff(90) < 6 && pixel[2].abs_diff(30) < 6);

    let lens = read
        .info
        .embedded_lens_correction
        .ok_or("the lens corrections are missing")?;
    let gain = lens.vignetting.ok_or("the vignetting is missing")?;
    assert!(
        gain.knots
            .iter()
            .all(|[radius, gain]| { (gain - (1.0 + 0.5 * radius * radius)).abs() < 1e-3 })
    );
    Ok(())
}

#[test]
fn frames_a_dng_cannot_hold_are_refused() {
    let write = |frame: &RawFrame| write_dng(Cursor::new(Vec::new()), frame, None);

    let mut linear = info();
    linear.photometric_interpretation = PhotometricInterpretation::LinearRaw;
    assert!(matches!(
        write(&frame(linear)),
        Err(DngWriteError::NotBayer { .. })
    ));

    let mut outside = info();
    outside.crop_area = Some(ImageRect { x: 20, ..CROP });
    assert!(matches!(
        write(&frame(outside)),
        Err(DngWriteError::InvalidFrame { .. })
    ));

    let mut dark = info();
    dark.white_levels = vec![512.0];
    assert!(matches!(
        write(&frame(dark)),
        Err(DngWriteError::InvalidFrame { .. })
    ));

    let mut short = frame(info());
    short.mosaic = Arc::from(&short.mosaic[1..]);
    assert!(matches!(
        write(&short),
        Err(DngWriteError::InvalidFrame { .. })
    ));
}
