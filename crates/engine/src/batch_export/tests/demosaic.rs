//! Photos whose edits name different demosaics, in one batch.

use rohditor_core::DemosaicWarning;
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::DemosaicMethod;
use rohditor_sidecar::{PhotoId, load_recipe, save_recipe};

use super::*;
use crate::coordinator::test_support::detailed_frame;

/// Export `photos` with `default` as the app's demosaic, and return the pixels and the warning of
/// each.
fn export(
    directory: &TestDirectory,
    photos: &[PathBuf],
    default: DemosaicAlgorithm,
    ignore_recipe_demosaic: bool,
) -> Vec<(Vec<u8>, Option<DemosaicWarning>)> {
    let (_, preview) = ramp_with_a_bright_preview();
    let decoder = Arc::new(FakeDecoder {
        photo: Some((detailed_frame(), preview)),
        ..FakeDecoder::default()
    });
    let summary = BatchRunner::new(
        decoder,
        CpuPipeline::default(),
        ExportSettings::default(),
        RecipeSource::Sidecar,
        RenderOptions {
            demosaic: default,
            ..RenderOptions::default()
        },
        ignore_recipe_demosaic,
        ExportBackend::Cpu,
        None,
        None,
        None,
        ExportCredits::default(),
        LutStore::default(),
    )
    .run(
        photos.iter().map(PhotoId::original).collect(),
        (0..photos.len())
            .map(|index| {
                let output = directory.output(&format!("{index}.png"));
                Ok(PlannedExport::Write(output))
            })
            .collect(),
        &AtomicBool::new(false),
        &mut |_| {},
    );
    (summary.files.iter())
        .map(|file| match &file.outcome {
            FileOutcome::Exported {
                destination,
                demosaic_warning,
                ..
            } => {
                let pixels = image::open(destination).unwrap().to_rgb8().into_raw();
                fs::remove_file(destination).unwrap();
                (pixels, demosaic_warning.clone())
            }
            other => panic!("not exported: {other:?}"),
        })
        .collect()
}

/// A photo with a saved edit that names `method`.
fn photo(directory: &TestDirectory, name: &str, method: Option<DemosaicMethod>) -> PathBuf {
    let photo = directory.photo(name);
    let recipe = EditRecipe {
        demosaic: method,
        ..EditRecipe::default()
    };
    save_recipe(&PhotoId::original(&photo), &recipe).unwrap();
    photo
}

#[test]
fn each_photo_is_exported_with_the_method_its_edit_names() {
    let directory = TestDirectory::new();
    let photos = [
        photo(&directory, "own.arw", Some(DemosaicMethod::MalvarHeCutler)),
        photo(&directory, "default.arw", None),
    ];
    let (rcd, amaze, mhc) = (
        DemosaicAlgorithm::Rcd,
        DemosaicAlgorithm::Amaze,
        DemosaicAlgorithm::MalvarHeCutler,
    );
    let exported = export(&directory, &photos, rcd, false);
    assert_ne!(exported[0], exported[1], "one app setting, two methods");

    // Another app setting changes only the photo that follows it.
    let changed = export(&directory, &photos, amaze, false);
    assert_eq!(changed[0], exported[0]);
    assert_ne!(changed[1], exported[1]);

    // Asked to, the batch develops both with its own demosaic.
    let forced = export(&directory, &photos, mhc, true);
    assert_eq!(forced[0], exported[0]);
    assert_eq!(forced[1], exported[0]);
    let forced = export(&directory, &photos, rcd, true);
    assert_eq!(forced[0], exported[1]);
}

#[test]
fn neural_without_a_model_is_exported_with_the_fallback_and_a_warning() {
    let directory = TestDirectory::new();
    let photos = [
        photo(&directory, "neural.arw", Some(DemosaicMethod::Neural)),
        photo(&directory, "amaze.arw", Some(DemosaicMethod::Amaze)),
    ];
    let exported = export(&directory, &photos, DemosaicAlgorithm::Rcd, false);
    assert_eq!(exported[0].0, exported[1].0);
    assert_eq!(exported[0].1, Some(DemosaicWarning::NeuralUnavailable));
    assert_eq!(exported[1].1, None);
    // The edit keeps the choice for when there is a model.
    let saved = load_recipe(&PhotoId::original(&photos[0]))
        .unwrap()
        .unwrap();
    assert_eq!(saved.demosaic, Some(DemosaicMethod::Neural));
}
