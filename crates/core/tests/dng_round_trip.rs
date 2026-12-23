//! A RAW saved as a DNG develops to the image its original develops to.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use rohditor_core::{CpuPipeline, ExportError, RenderOptions, write_dng_file};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{EditRecipe, LensProfileSelection};
use rohditor_image::Orientation;
use rohditor_raw::{
    CaptureMetadata, CfaPattern, EmbeddedPreviewInfo, LevelPattern, PhotometricInterpretation,
    RawDecoder, RawFileInfo, RawFrame, RawlerDecoder, SUPPORTED_EXTENSIONS,
};

/// The mean and largest difference between two develops of the same photo, in 8-bit codes.
fn develop_difference(
    original: &RawFrame,
    saved: &RawFrame,
    recipe: &EditRecipe,
) -> Result<(f64, u8), Box<dyn Error>> {
    let pipeline = CpuPipeline::default();
    let options = RenderOptions {
        demosaic: DemosaicAlgorithm::MalvarHeCutler,
        ..RenderOptions::default()
    };
    let original = pipeline.render(original, recipe, options)?.image;
    let saved = pipeline.render(saved, recipe, options)?.image;
    assert_eq!(
        (original.width(), original.height()),
        (saved.width(), saved.height())
    );
    let (mut sum, mut largest) = (0_u64, 0);
    for (left, right) in original.data().iter().zip(saved.data()) {
        let difference = left.abs_diff(*right);
        sum += u64::from(difference);
        largest = largest.max(difference);
    }
    Ok((sum as f64 / original.data().len() as f64, largest))
}

#[test]
#[ignore = "requires RAW files in testdata/private"]
fn private_raws_saved_as_dng_develop_like_their_originals() -> Result<(), Box<dyn Error>> {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/private");
    let directory = tempfile::tempdir()?;
    let decoder = RawlerDecoder::default();
    let mut paths = fs::read_dir(corpus)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    paths.retain(|path| {
        path.extension().is_some_and(|extension| {
            let extension = extension.to_string_lossy().to_lowercase();
            SUPPORTED_EXTENSIONS.contains(&extension.as_str())
        })
    });
    paths.sort();
    assert!(!paths.is_empty(), "no RAW files to test");

    for path in paths {
        let mut session = decoder.open(&path)?;
        let preview = session.embedded_preview()?;
        let original = session.decode()?;
        let destination = directory.path().join("saved.dng");
        let bytes = write_dng_file(&destination, &original, preview.as_ref(), true)?;
        let saved = decoder.decode(&destination)?;

        assert_eq!(saved.info.orientation, original.info.orientation);
        assert_eq!(saved.info.crop_area, original.info.crop_area);
        // Lens and camera profiles are matched by these names.
        assert_eq!(saved.info.clean_make, original.info.clean_make);
        assert_eq!(saved.info.clean_model, original.info.clean_model);
        assert_eq!(saved.info.capture, original.info.capture);
        let size = |preview: &EmbeddedPreviewInfo| (preview.width, preview.height);
        assert_eq!(
            saved.info.embedded_preview.as_ref().map(size),
            original.info.embedded_preview.as_ref().map(size)
        );

        let mut recipe = EditRecipe::default();
        let (mean, largest) = develop_difference(&original, &saved, &recipe)?;
        println!(
            "{}: {:.1} MB, mean {mean:.4}, largest {largest}",
            path.display(),
            bytes as f64 / 1e6
        );
        // Rounding only: most in the shadows of cameras whose colors have their own white levels.
        assert!(mean < 0.1 && largest <= 4, "the develop changed");

        if original.info.embedded_lens_correction.is_some() {
            recipe.optics.profile = LensProfileSelection::Embedded;
            let (mean, largest) = develop_difference(&original, &saved, &recipe)?;
            println!("  with lens corrections: mean {mean:.4}, largest {largest}");
            // The opcodes' polynomials follow the camera's curves to 0.3 pixels on average, and to
            // 1.5 in the corners of a 61 MP file.
            assert!(mean < 1.0, "the lens correction changed");
        }
    }
    Ok(())
}

#[test]
fn a_failed_or_refused_dng_leaves_the_destination_alone() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let destination = directory.path().join("photo.dng");
    fs::write(&destination, b"another photo")?;
    let mut frame = small_frame();

    let error = write_dng_file(&destination, &frame, None, false).expect_err("must not replace");
    assert!(matches!(error, ExportError::AlreadyExists { .. }));
    frame.info.white_levels = vec![0.0];
    let error = write_dng_file(&destination, &frame, None, true).expect_err("invalid levels");
    assert!(matches!(error, ExportError::DngEncoding { .. }));

    assert_eq!(fs::read(&destination)?, b"another photo");
    assert_eq!(fs::read_dir(directory.path())?.count(), 1);
    Ok(())
}

fn small_frame() -> RawFrame {
    RawFrame {
        info: RawFileInfo {
            format: "synthetic".to_owned(),
            make: "Rohditor".to_owned(),
            model: "Fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "Fixture".to_owned(),
            source_size_bytes: 0,
            source_identity: None,
            width: 8,
            height: 6,
            components_per_pixel: 1,
            source_bits_per_sample: Some(14),
            decoded_bits_per_sample: 16,
            compression: None,
            active_area: None,
            crop_area: None,
            photometric_interpretation: PhotometricInterpretation::Cfa {
                pattern: CfaPattern {
                    name: "RGGB".to_owned(),
                    width: 2,
                    height: 2,
                },
            },
            black_levels: LevelPattern {
                values: vec![0.0],
                repeat_width: 1,
                repeat_height: 1,
                components_per_pixel: 1,
            },
            white_levels: vec![16_383.0],
            as_shot_white_balance: [None; 4],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: Vec::new(),
            orientation: Orientation::Normal,
            capture: CaptureMetadata::default(),
            embedded_preview: None,
            embedded_lens_correction: None,
            baseline_exposure: None,
        },
        row_stride: 8,
        mosaic: Arc::from(vec![1_000; 48]),
    }
}
